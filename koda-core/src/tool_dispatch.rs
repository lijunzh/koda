//! Tool execution dispatch — in parallel, and one at a time.
//!
//! Routes tool calls from the inference loop to execution, handling
//! approval flow, parallelization, and result recording.
//!
//! ## Dispatch flow
//!
//! ```text
//! Model emits tool calls
//!   → Some run alone, in their place: a question for the user, an edit, an
//!     MCP call that may change something (`runs_alone`)
//!   → Of the calls between two of those, the ones that need no approval run in
//!     parallel, commands included; then the others, one at a time
//!   → A stop cuts off each running call by itself (`until_stopped`)
//!   → Record results in DB + inject into conversation
//! ```
//!
//! ## Related modules
//!
//! - [`crate::tools`] — tool definitions and `ToolRegistry::execute()`
//! - [`crate::trust`] — approval mode and effect classification
//! - `sub_agent_dispatch.rs` — `InvokeAgent` handling (needs provider access)
//! - `approval_flow.rs` — interactive approval UI flow
//!
//! ## Design
//!
//! - **A `Tool` trait behind a catalog**: each built-in tool is a type that
//!   holds its definition, effect and execution, and `ToolRegistry::execute()`
//!   looks it up by name. MCP tools and unknown names fall through to their own
//!   handling. `InvokeAgent` is handled here, before the registry.

use crate::approval_flow::{CommandInbox, handle_ask_user, request_approval};
use crate::engine::event::ToolOutcome;
use crate::engine::{ApprovalDecision, EngineEvent};
use crate::inference_helpers::finish_unless_cancelled;
use crate::preview;
use crate::providers::ToolCall;
use crate::sub_agent_dispatch;
use crate::tools::{self, calendar, folder_request, mail, messages, thread_messages};
use crate::trust::{self, ToolApproval, TrustMode};
use crate::turn_context::{ToolExecutionContext, TurnContext};
use koda_state::db::Role;
use koda_state::thread_store::ThreadStore;

use anyhow::Result;
use std::ops::ControlFlow;
use std::path::Path;
use std::time::Duration;

/// Record how a call ended: emit its result event and persist what the model
/// reads.
///
/// Takes `&TurnContext` (not `ToolExecutionContext`) because spawner
/// identity is irrelevant to recording — only the per-turn ambient
/// fields are read.
pub(crate) async fn record_tool_result(
    tc: &ToolCall,
    result: &str,
    outcome: impl Into<ToolOutcome>,
    full_output: Option<&str>,
    images: &[crate::providers::ImageData],
    ran: Ran,
    ctx: &TurnContext<'_>,
) -> Result<()> {
    let TurnContext {
        db,
        thread_id,
        sink,
        tools,
        ..
    } = *ctx;
    let max_result_chars = tools.caps.tool_result_chars;
    sink.emit(EngineEvent::ToolCallResult {
        id: tc.id.clone(),
        name: tc.function_name.clone(),
        output: result.to_string(),
        outcome: outcome.into(),
        exit_code: ran.exit_code,
        duration_ms: ran.duration_ms,
    });

    // If we have separate full output (Bash smart summary), use the dedicated
    // two-column insert so the model sees the summary while RecallContext can
    // search the full output.
    if let Some(full) = full_output {
        db.insert_tool_message_with_full(thread_id, result, &tc.id, full)
            .await?;
    } else {
        let stored = truncate_for_history(result, max_result_chars);
        let message_id = db
            .insert_message(
                thread_id,
                &Role::Tool,
                Some(&stored),
                None,
                Some(&tc.id),
                None,
            )
            .await?;
        store_message_images(db, thread_id, message_id, images).await?;
    }
    // (#1077 Phase B) `crate::progress::track_progress` was here. It
    // scraped tool outputs to maintain a parallel "engine sees what
    // the model just did" log that then re-injected into the system
    // prompt next turn. Removed alongside the system-prompt injection
    // it fed — the model owns its plan via `TodoWrite`, the
    // conversation history persists it, the engine surfaces
    // transitions via `EngineEvent::TodoUpdate`.
    Ok(())
}

/// Store the images a tool returned on its result's message, or those of a
/// message sent to a running turn on it, so every later call sends them, as a
/// prompt's images are (Read v2).
pub(crate) async fn store_message_images(
    db: &(impl koda_state::thread_store::ThreadStore + ?Sized),
    thread_id: &str,
    message_id: i64,
    images: &[crate::providers::ImageData],
) -> Result<()> {
    if images.is_empty() {
        return Ok(());
    }
    db.set_message_images(thread_id, message_id, &serde_json::to_string(images)?)
        .await
}

/// Truncate a tool result for storage in conversation history.
/// The `max_chars` limit is set by `OutputCaps::tool_result_chars`.
fn truncate_for_history(output: &str, max_chars: usize) -> String {
    if output.len() <= max_chars {
        return output.to_string();
    }
    // Find a safe char boundary
    let mut end = max_chars;
    while end > 0 && !output.is_char_boundary(end) {
        end -= 1;
    }
    #[expect(
        clippy::string_slice,
        reason = "`end` is decremented until `is_char_boundary` holds"
    )]
    let kept = &output[..end];
    format!(
        "{}\n\n[...truncated {} chars. Re-read the file if you need the full content.]",
        kept,
        output.len() - end
    )
}

/// Whether a call to `name` has its place among a reply's calls to itself: the
/// calls before it finish first, and those after it wait for it. A question for
/// the user has. So has an edit, and a call of an MCP tool that its server
/// doesn't mark read-only: a `cargo test` after it has to see the files as
/// changed, and a command before it as they were. As in Codex, where
/// `request_user_input`, `apply_patch` and such an MCP call take the reply's tool
/// lock exclusively, while commands and reads share it.
pub(crate) fn runs_alone(name: &str, catalog: &tools::ToolCatalog) -> bool {
    matches!(name, "AskUser" | "Write" | "Edit" | folder_request::NAME)
        || crate::mac_apps::app_of(name).is_some()
        || (crate::mcp::is_mcp_tool_name(name)
            && catalog.is_mutating_call(name, &serde_json::Value::Null))
}

/// Whether `tc` runs without asking in `mode`. Such calls run at the same time.
fn runs_unasked(
    tc: &ToolCall,
    mode: TrustMode,
    project_root: &Path,
    tools: &tools::ToolRegistry,
) -> bool {
    let args: serde_json::Value = serde_json::from_str(&tc.arguments).unwrap_or_default();
    trust::check_tool_with_registry(&tc.function_name, &args, mode, Some(project_root), tools)
        == ToolApproval::AutoApprove
}

/// What a sub-agent is told when it calls `InvokeAgent`, `SpawnAgent` or
/// `SendMessage`: sub-agents are flat, as in Codex.
const SUB_AGENT_CANT_DELEGATE: &str = "InvokeAgent is not available inside a sub-agent. \
     Sub-agents are autonomous workers and cannot spawn further sub-agents. Complete the \
     task directly with the tools you have, or report back what additional dispatch the \
     parent agent should perform.";

/// What a sub-agent is told when it calls `AskUser`.
const SUB_AGENT_CANT_ASK: &str = "AskUser is not available inside a sub-agent. Sub-agents \
     have no channel to the user; the parent agent gathers any required input before \
     delegating. Proceed with the information you already have or report what's missing.";

/// Whether `name` is a tool this module runs itself, not the registry,
/// whose entry for it is only a stub. Such a tool must never be run straight
/// from the registry, as the inference loop runs read-only tools early.
pub(crate) fn handled_by_dispatch(name: &str) -> bool {
    matches!(
        name,
        "InvokeAgent" | "SpawnAgent" | "SendMessage" | "AskUser" | folder_request::NAME
    ) || crate::mac_apps::app_of(name).is_some()
}

/// Whether a request offered the tool `name`.
pub(crate) fn is_offered(name: &str, offered: &[crate::providers::ToolDefinition]) -> bool {
    offered.iter().any(|tool| tool.name == name)
}

/// What the model reads for a call to a tool its request didn't offer, which
/// isn't run; `None` for a call that may go on. An agent's `allowed_tools` and
/// `disallowed_tools` decide what is offered, and a model can call a tool it
/// was never shown, so this is where they hold. Codex's thread allowlist also
/// keeps a tool from being run and not only from being offered ("unsupported
/// call"), and Claude Code answers "No such tool available" for any tool the
/// agent doesn't have. A sub-agent, which is never offered the tools below, is
/// told what to do instead.
pub(crate) fn refuse_unoffered(
    name: &str,
    offered: &[crate::providers::ToolDefinition],
    tools: &tools::ToolRegistry,
) -> Option<String> {
    if is_offered(name, offered) {
        return None;
    }
    let in_sub_agent = tools.asking_agent().is_some();
    Some(match name {
        "InvokeAgent" | "SpawnAgent" | "SendMessage" if in_sub_agent => {
            SUB_AGENT_CANT_DELEGATE.to_string()
        }
        "AskUser" if in_sub_agent => SUB_AGENT_CANT_ASK.to_string(),
        _ => tools.not_offered_message(name, offered),
    })
}

/// Whether an `InvokeAgent` or `SpawnAgent` call asks to run in the
/// background. Anything but a JSON `true` (or `"true"`) runs it blocking.
fn runs_in_background(arguments: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(arguments)
        .ok()
        .and_then(|args| match args.get("run_in_background")? {
            serde_json::Value::Bool(b) => Some(*b),
            serde_json::Value::String(s) => Some(s.eq_ignore_ascii_case("true")),
            _ => None,
        })
        .unwrap_or(false)
}

/// How a tool call ran, for the client: the command's exit code and how
/// long it took, as Codex's items carry `exitCode` and `durationMs`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Ran {
    /// The exit code of the command a `Bash` call ran.
    pub exit_code: Option<i32>,
    /// Milliseconds from the start of the run to its end, not counting a
    /// wait for approval, which comes before it. `None` for a call that
    /// never ran.
    pub duration_ms: Option<u64>,
}

/// What a tool call came to: its result, whether it succeeded, its full
/// output and its images.
type CallResult = (
    String,
    bool,
    Option<String>,
    Vec<crate::providers::ImageData>,
);

/// A call that ran to its end: its id, what it came to, and how it ran.
pub(crate) type Finished = (
    String,
    String,
    ToolOutcome,
    Option<String>,
    Vec<crate::providers::ImageData>,
    Ran,
);

/// An `InvokeAgent` call that runs blocking: the sub-agent's report.
async fn invoke_agent_blocking(tc: &ToolCall, tx: &ToolExecutionContext<'_>) -> CallResult {
    let tools = tx.turn.tools;
    // A sub-agent runs in its own trust, which the parent's mode caps.
    //
    // Runtime invariant: the sub-agent dispatch loop short-circuits
    // `InvokeAgent` with a refusal (#1022 B7 revised), so this
    // branch is only ever reached from top-level inference. There
    // is no actual recursion at runtime.
    //
    // *Type*-level cycle still exists, however: `execute_one_tool`
    // calls `execute_sub_agent`, which calls `execute_one_tool` for
    // each of the sub-agent's *non-InvokeAgent* tool calls. The
    // borrow checker can't prove the runtime short-circuit, so it
    // sees a mutually-recursive `async fn` cycle and rejects the
    // future as infinitely sized (E0733). `Box::pin` breaks the
    // *type* cycle by erasing the future to `Pin<Box<dyn Future>>`.
    // The heap allocation is negligible — we already pay for
    // workspace setup, DB thread, and a provider call.
    //
    // #1022 B10: bind the sender to `_` (drops immediately) rather
    // than `_dummy_tx` (lives until end of scope). With the sender
    // alive a sub-agent that hits `request_approval` would block
    // forever on `cmd_rx.recv()`. Dropping at construction makes
    // the channel closed from the receiver's perspective, which
    // `request_approval` already handles — it returns `None` and
    // the sub-agent dispatch loop maps that to a clean auto-reject
    // tool result the model can act on. Sub-agents have no path to
    // the user's prompt by design.
    // The parent's policy in the turn's mode, as a Codex child takes its
    // parent turn's sandbox: a thread built for Plan and now in Auto
    // hands on Auto's, not the read-only one it was built with.
    let policy = tools.policy_in(tx.turn.mode).into_owned();
    let read_cache = tools.file_read_cache();
    let fut = sub_agent_dispatch::execute_sub_agent(
        sub_agent_dispatch::Parent::of(tx),
        &tc.arguments,
        Some(read_cache),
        // Phase 5 PR-4 of #934: hand the parent's effective policy
        // to the child so `compose()` can stack restrictions.
        &policy,
        // #1108 P2a: pass the InvokeAgent tool_call_id so the
        // narrative trace rows are folded under the parent's
        // `InvokeAgent` tool result in the persisted transcript.
        Some(&tc.id),
        None,
    );
    match Box::pin(fut).await {
        Ok(output) => (output, true, None, Vec::new()),
        // **#1232 §4**: format with `{:#}` (anyhow's "alternate" Display)
        // so the entire context chain lands in the tool result string.
        // Pre-fix this used `{e}`, which only shows the topmost message
        // — a sub-agent dispatch failure caused by `reqwest::send()`
        // surfaced as `"Error invoking sub-agent: Failed to call LLM
        // API"` while the actually-useful `"connection refused" /
        // "timed out"` cause (added by `.context(...)` in the
        // provider) was silently dropped. The model has nothing to
        // act on. With `{e:#}` the chain renders as
        // `"Failed to call LLM API: error sending request: connection
        // refused"` and the model can self-correct (retry, switch
        // model, ask the user to check the network, ...).
        Err(e) => (
            format!("Error invoking sub-agent: {e:#}"),
            false,
            None,
            Vec::new(),
        ),
    }
}

/// A `SpawnAgent` call: forwarded as `InvokeAgent`, in the background or
/// blocking as its arguments ask.
async fn spawn_agent(tc: &ToolCall, tx: &ToolExecutionContext<'_>) -> CallResult {
    let tools = tx.turn.tools;
    // #1325 Phase 5a: SpawnAgent — codex v2 compatible peer-spawn.
    //
    // Same dispatch path as `InvokeAgent` but with a different
    // surface shape: `task_name` + `message` → `agent_name` + `prompt`.
    // Re-map the arguments before forwarding to `execute_sub_agent`
    // so the existing dispatch logic is reused without duplication.
    //
    // Box::pin is required for the same mutual-recursion reason as
    // `InvokeAgent` above — see that branch's comment.
    // Parse first — explicit error rather than silently becoming Null
    // and then getting a downstream "agent_name is required" error.
    let mut parsed: serde_json::Value = match serde_json::from_str(&tc.arguments) {
        Ok(v) => v,
        Err(e) => {
            return (
                format!("SpawnAgent: argument JSON is malformed: {e}"),
                false,
                None,
                Vec::new(),
            );
        }
    };
    if let Some(obj) = parsed.as_object_mut() {
        if let Some(task_name) = obj.remove("task_name") {
            obj.insert("agent_name".to_string(), task_name);
        }
        if let Some(message) = obj.remove("message") {
            obj.insert("prompt".to_string(), message);
        }
    }
    let remapped = serde_json::to_string(&parsed).unwrap_or_else(|_| tc.arguments.clone());
    let remapped_tc = crate::providers::ToolCall {
        function_name: "InvokeAgent".to_string(),
        arguments: remapped,
        id: tc.id.clone(),
        thought_signature: tc.thought_signature.clone(),
    };
    if runs_in_background(&remapped_tc.arguments) {
        return match sub_agent_dispatch::start_background(tx, &remapped_tc.arguments) {
            Ok(output) => (output, true, None, Vec::new()),
            Err(e) => (
                format!("Error spawning agent: {e:#}"),
                false,
                None,
                Vec::new(),
            ),
        };
    }
    let policy = tools.policy_in(tx.turn.mode).into_owned();
    let read_cache = tools.file_read_cache();
    let fut = sub_agent_dispatch::execute_sub_agent(
        sub_agent_dispatch::Parent::of(tx),
        &remapped_tc.arguments,
        Some(read_cache),
        &policy,
        Some(&remapped_tc.id),
        None,
    );
    match Box::pin(fut).await {
        Ok(output) => (output, true, None, Vec::new()),
        Err(e) => (
            format!("Error spawning agent: {e:#}"),
            false,
            None,
            Vec::new(),
        ),
    }
}

/// A call to any other tool, run through the registry. With the exit code of
/// the command it ran.
async fn run_registry_tool(
    tc: &ToolCall,
    tx: &ToolExecutionContext<'_>,
) -> (CallResult, Option<i32>) {
    let TurnContext {
        tools,
        sink,
        sub_agent_cache,
        mode,
        ..
    } = *tx.turn;
    let caller_spawner = tx.caller_spawner;
    // Invalidate sub-agent cache on file mutations.
    //
    // Args-aware classification (#1265 PR-9): for `Bash` this
    // means `cat foo.txt` no longer wastes a cache invalidation,
    // while `rm foo.txt` still does.
    let args: serde_json::Value = serde_json::from_str(&tc.arguments).unwrap_or_default();
    if tools.catalog().is_mutating_call(&tc.function_name, &args) {
        sub_agent_cache.invalidate();
    }
    // `Bash` streams its output; `WebSearch` and `WebFetch` report what
    // their model requests used; `TodoWrite` sends the plan, `ScheduleJob`
    // what it changed and a message where it went;
    // `Monitor`, like `Bash`, needs its call's id to be named in a
    // network question. A call run early, while the reply streams
    // (Anthropic's), always gets the sink.
    let streaming = if matches!(
        tc.function_name.as_str(),
        "Bash"
            | "Monitor"
            | "WebSearch"
            | "WebFetch"
            | "TodoWrite"
            | tools::jobs::NAME
            | thread_messages::START_THREAD
            | thread_messages::MESSAGE_THREAD
    ) {
        Some((sink, tc.id.as_str()))
    } else {
        None
    };
    // In the turn's mode: a thread a person answers may be in Plan
    // now though its tools were built for another.
    // What the person allowed beyond the mode: this call, if it asked,
    // and the notes vault, if they allowed it for the thread.
    let approval = crate::tools::CallApproval {
        confirmed: tx.confirmed,
        vault_granted: tools.notes_vault().is_some_and(|vault| {
            tx.turn
                .thread_allows
                .contains(&[trust::notes_vault_key(&vault)])
        }),
    };
    let r = tools
        .execute_in(
            &tc.function_name,
            &tc.arguments,
            streaming,
            caller_spawner,
            mode,
            approval,
        )
        .await;
    ((r.output, r.success, r.full_output, r.images), r.exit_code)
}

/// Execute a single tool call, returning (tool_call_id, result_output,
/// outcome, full output, images, how it ran).
#[tracing::instrument(skip_all, fields(tool = %tc.function_name))]
pub(crate) async fn execute_one_tool(tc: &ToolCall, tx: ToolExecutionContext<'_>) -> Finished {
    let started = std::time::Instant::now();
    let ran = |exit_code: Option<i32>| Ran {
        exit_code,
        duration_ms: Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
    };
    let mut exit_code = None;
    let tools = tx.turn.tools;
    // A sub-agent's loop: it can't start or message agents. Its tool list
    // leaves these out, so [`refuse_unoffered`] answers first; this is a
    // second guard.
    let in_sub_agent = tools.asking_agent().is_some();
    let (result, success, full_output, images) = if in_sub_agent
        && matches!(
            tc.function_name.as_str(),
            "InvokeAgent" | "SpawnAgent" | "SendMessage"
        ) {
        (SUB_AGENT_CANT_DELEGATE.to_string(), false, None, Vec::new())
    } else if tc.function_name == "SendMessage" {
        match sub_agent_dispatch::send_message(&tx, &tc.arguments) {
            Ok(output) => (output, true, None, Vec::new()),
            Err(e) => (format!("SendMessage: {e:#}"), false, None, Vec::new()),
        }
    } else if tc.function_name == "InvokeAgent" && runs_in_background(&tc.arguments) {
        match sub_agent_dispatch::start_background(&tx, &tc.arguments) {
            Ok(output) => (output, true, None, Vec::new()),
            Err(e) => (
                format!("Error invoking sub-agent: {e:#}"),
                false,
                None,
                Vec::new(),
            ),
        }
    } else if tc.function_name == "InvokeAgent" {
        invoke_agent_blocking(tc, &tx).await
    } else if tc.function_name == "SpawnAgent" {
        spawn_agent(tc, &tx).await
    } else {
        let (result, code) = run_registry_tool(tc, &tx).await;
        exit_code = code;
        result
    };
    let delegated = matches!(tc.function_name.as_str(), "InvokeAgent" | "SpawnAgent");
    let outcome = if delegated && sub_agent_dispatch::stopped_with_turn(&result) {
        ToolOutcome::Cancelled
    } else {
        success.into()
    };

    (
        tc.id.clone(),
        result,
        outcome,
        full_output,
        images,
        ran(exit_code),
    )
}

/// Pre-flight validate a tool call, then execute it.
///
/// Used by the parallel arm (#1022 B14). The sequential
/// arm keeps its own pre-execute validation step because it runs *before*
/// approval prompting — we don't want to bother the user with a
/// confirmation that's guaranteed to fail. The parallel arm only
/// reaches this point when every tool was already classified `AutoApprove`,
/// so validate-then-execute is the right order.
async fn validate_then_execute_one_tool(tc: &ToolCall, tx: ToolExecutionContext<'_>) -> Finished {
    let TurnContext {
        project_root,
        tools,
        ..
    } = *tx.turn;
    let parsed_args: serde_json::Value = serde_json::from_str(&tc.arguments).unwrap_or_default();

    let validation_error = tools::validate::validate_with_registry(
        tools,
        &tc.function_name,
        &parsed_args,
        project_root,
    )
    .await;

    if let Some(error) = validation_error {
        return (
            tc.id.clone(),
            format!("Validation error: {error}"),
            ToolOutcome::Error,
            None,
            Vec::new(),
            Ran::default(),
        );
    }

    execute_one_tool(tc, tx).await
}

/// Say that each of a batch's calls starts, before any runs, as Codex sends
/// each call's begin event as it starts: a client shows them running, and
/// what they do meanwhile (a sub-agent's progress) follows its own call's
/// start.
fn announce<'a>(tool_calls: impl Iterator<Item = &'a ToolCall>, ctx: &TurnContext<'_>) {
    for tc in tool_calls {
        ctx.sink.emit(EngineEvent::ToolCallStart {
            id: tc.id.clone(),
            name: tc.function_name.clone(),
            args: serde_json::from_str(&tc.arguments).unwrap_or_default(),
            is_sub_agent: false,
            // No edit is in a batch: it runs alone.
            preview: None,
        });
    }
}

/// Split a batch: run parallelizable tools concurrently, then execute
/// remaining tools sequentially.
///
/// This is the key optimization for mixed batches like
/// `[InvokeAgent, InvokeAgent, Bash]` with a command that asks to leave the
/// sandbox: the two sub-agents run in parallel, and then the command asks.
///
/// A batch of several calls holds none that [`runs_alone`]. An `AskUser` would
/// count as parallelizable, since it needs no approval, and only
/// [`execute_tools_sequential`] can ask it.
pub(crate) async fn execute_tools_split_batch(
    tool_calls: &[ToolCall],
    tx: ToolExecutionContext<'_>,
    cmd_rx: &mut CommandInbox<'_>,
) -> Result<()> {
    let ctx = tx.turn;
    // One call, as an edit always is, has nothing to run beside. Whether it asks
    // is worked out as it starts: for an edit that means looking where its path
    // leads, on the turn's own thread, and its drive may not answer.
    if tool_calls.len() == 1 {
        return execute_tools_sequential(tool_calls, tx, cmd_rx).await;
    }
    // Partition into parallelizable vs sequential
    let (parallel, sequential): (Vec<_>, Vec<_>) = tool_calls
        .iter()
        .partition(|tc| runs_unasked(tc, ctx.mode, ctx.project_root, ctx.tools));

    // Run parallelizable tools concurrently (if more than one)
    if parallel.len() > 1 {
        ctx.sink.emit(EngineEvent::Info {
            message: format!("Running {} tools in parallel...", parallel.len()),
        });

        announce(parallel.iter().copied(), ctx);
        let running = parallel.iter().map(|tc| {
            // #1022 B14: validate before executing. The sequential arm
            // does this *before* approval; here every tool is already
            // AutoApproved, so validate-then-execute is the right order.
            until_stopped(
                &tc.function_name,
                Box::pin(validate_then_execute_one_tool(tc, tx)),
                &ctx.cancel,
            )
        });
        let ended = futures_util::future::join_all(running).await;

        // Each ends in the order the model gave them.
        for (tc, ended) in parallel.iter().zip(ended) {
            record_ended(tc, ended, ctx).await?;
        }
    } else {
        // 0–1 parallelizable tools — just run sequentially
        for tc in &parallel {
            let calls = std::slice::from_ref(*tc);
            execute_tools_sequential(calls, tx, cmd_rx).await?;
        }
    }

    // Run non-parallelizable tools sequentially
    if !sequential.is_empty() {
        let seq_calls: Vec<ToolCall> = sequential.into_iter().cloned().collect();
        execute_tools_sequential(&seq_calls, tx, cmd_rx).await?;
    }

    Ok(())
}

/// What the model reads for a call the user stopped before it ran.
const STOPPED_TOOL_RESULT: &str = "The user stopped the turn before this ran.";

/// Answer the calls a stopped turn left open, saying why: a call left with no
/// result reads `aborted`, which a turn dropped mid-call or a host that
/// stopped leaves ([`crate::inference_helpers::ABORTED_TOOL_RESULT`]).
pub(crate) async fn record_stopped_calls(
    tool_calls: &[ToolCall],
    ctx: &TurnContext<'_>,
) -> Result<()> {
    for tc in tool_calls {
        ctx.db
            .insert_message(
                ctx.thread_id,
                &Role::Tool,
                Some(STOPPED_TOOL_RESULT),
                None,
                Some(&tc.id),
                None,
            )
            .await?;
    }
    Ok(())
}

/// End a call that started but ran nothing (it was refused, or its question
/// answered): the client hears how it ended, and the model reads `text` as
/// its result. All of it, however long, where
/// [`record_tool_result`] cuts it: it can be what the user said.
async fn record_unrun_call(
    tc: &ToolCall,
    text: &str,
    outcome: ToolOutcome,
    ctx: &TurnContext<'_>,
) -> Result<()> {
    ctx.sink.emit(EngineEvent::ToolCallResult {
        id: tc.id.clone(),
        name: tc.function_name.clone(),
        output: text.to_string(),
        outcome,
        exit_code: None,
        duration_ms: None,
    });
    ctx.db
        .insert_message(
            ctx.thread_id,
            &Role::Tool,
            Some(text),
            None,
            Some(&tc.id),
            None,
        )
        .await?;
    Ok(())
}

/// The turn stopped before `tool_calls[0]`, already started, ran: end it as
/// cancelled and answer the rest.
async fn record_stopped_after_start(tool_calls: &[ToolCall], ctx: &TurnContext<'_>) -> Result<()> {
    if let Some((started, rest)) = tool_calls.split_first() {
        record_unrun_call(started, STOPPED_TOOL_RESULT, ToolOutcome::Cancelled, ctx).await?;
        record_stopped_calls(rest, ctx).await?;
    }
    Ok(())
}

/// Why a call is not run: it was answered without running (`Skip`), or the
/// turn stopped while it waited (`Stopped`).
enum Exit {
    Skip,
    Stopped,
}

/// One call of a sequential run, with what is worked out once before it runs.
struct Call<'a, 'b> {
    tc: &'a ToolCall,
    args: serde_json::Value,
    /// What an edit will change.
    preview: Option<preview::DiffPreview>,
    vault: Option<std::path::PathBuf>,
    ctx: &'a TurnContext<'b>,
}

impl<'a, 'b> Call<'a, 'b> {
    /// Parse the call, work out its preview and tell the client it started.
    /// `None` if the turn is stopped before it has: a file on a drive that
    /// doesn't answer can keep the preview waiting.
    async fn start(tc: &'a ToolCall, ctx: &'a TurnContext<'b>) -> Option<Self> {
        let parsed_args: serde_json::Value =
            serde_json::from_str(&tc.arguments).unwrap_or_default();
        // What an edit will change, worked out once before it runs: the
        // client is told from the start, as Codex's `fileChange` item is,
        // and an approval or a block shows the same.
        let vault = ctx.tools.notes_vault();
        let shown = preview::compute_in(
            &tc.function_name,
            &parsed_args,
            ctx.project_root,
            vault.as_deref(),
        );
        let diff_preview = finish_unless_cancelled(shown, &ctx.cancel).await?;

        ctx.sink.emit(EngineEvent::ToolCallStart {
            id: tc.id.clone(),
            name: tc.function_name.clone(),
            args: parsed_args.clone(),
            is_sub_agent: false,
            preview: diff_preview.clone(),
        });
        Some(Self {
            tc,
            args: parsed_args,
            preview: diff_preview,
            vault,
            ctx,
        })
    }

    /// Tell the client the call is blocked, and answer it as declined.
    async fn record_blocked(&self, detail: String) -> Result<()> {
        self.ctx.sink.emit(EngineEvent::ActionBlocked {
            tool_call_id: self.tc.id.clone(),
            tool_name: self.tc.function_name.clone(),
            detail,
            preview: self.preview.clone(),
        });
        record_unrun_call(
            self.tc,
            crate::trust::PLAN_BLOCKED_MESSAGE,
            ToolOutcome::Declined,
            self.ctx,
        )
        .await
    }
}

/// Run tool calls one at a time (when confirmation is needed, or single call).
pub(crate) async fn execute_tools_sequential(
    tool_calls: &[ToolCall],
    tx: ToolExecutionContext<'_>,
    cmd_rx: &mut CommandInbox<'_>,
) -> Result<()> {
    let ctx = tx.turn;
    for (i, tc) in tool_calls.iter().enumerate() {
        // Each call is let through, and runs, in the mode it starts in: a
        // background agent's thread may have switched to a stricter one
        // while an earlier call ran or asked ([`crate::trust::FollowedMode`]).
        // A call already running when it switches finishes as it started,
        // as Claude Code's mode applies from the next action.
        let call_turn = ctx.now();
        let mode = call_turn.mode;
        let tx = ToolExecutionContext {
            turn: &call_turn,
            ..tx
        };
        // Check for interrupt before each tool
        if ctx.cancel.is_cancelled() {
            return record_stopped_calls(&tool_calls[i..], ctx).await;
        }

        let Some(call) = Call::start(tc, ctx).await else {
            return record_stopped_calls(&tool_calls[i..], ctx).await;
        };
        let asked = match admit_call(&call, mode, tx.caller_spawner, cmd_rx).await? {
            ControlFlow::Continue(asked) => asked,
            ControlFlow::Break(Exit::Skip) => continue,
            ControlFlow::Break(Exit::Stopped) => {
                return record_stopped_after_start(&tool_calls[i..], ctx).await;
            }
        };

        // A background agent's thread may have switched to a stricter mode
        // while the call waited for its answer: it runs in that mode, and
        // isn't run at all if that mode refuses it, whatever the answer.
        let answered_turn;
        let tx = match stricter_mode_after_wait(&call, asked, mode).await? {
            ControlFlow::Break(()) => continue,
            ControlFlow::Continue(Some(now)) => {
                answered_turn = TurnContext {
                    mode: now,
                    ..call_turn.clone()
                };
                ToolExecutionContext {
                    turn: &answered_turn,
                    ..tx
                }
            }
            ControlFlow::Continue(None) => tx,
        };
        let tx = if asked { tx.confirmed() } else { tx };
        // The stop may have come while the call was checked. An edit would be
        // made all the same: once it runs, it is left to finish.
        if ctx.cancel.is_cancelled() {
            return record_stopped_after_start(&tool_calls[i..], ctx).await;
        }
        let call = Box::pin(execute_one_tool(tc, tx));
        let ended = until_stopped(&tc.function_name, call, &ctx.cancel).await;
        record_ended(tc, ended, ctx).await?;
    }
    Ok(())
}

/// Let a call through before it runs: AskUser answered, the call validated,
/// and approved by the mode, the thread's allows or the person. Continues
/// with whether the call asked.
async fn admit_call(
    call: &Call<'_, '_>,
    mode: TrustMode,
    caller_spawner: Option<u32>,
    cmd_rx: &mut CommandInbox<'_>,
) -> Result<ControlFlow<Exit, bool>> {
    let admitted = admit(call, mode, caller_spawner, cmd_rx).await?;
    // It runs now: an earlier offer to allow it is done with.
    let ctx = call.ctx;
    if admitted.is_continue()
        && call.tc.function_name == "Bash"
        && let Some(command) = call.args["command"].as_str()
    {
        let reviews = ctx.tools.reviews();
        let outside = tools::shell::wants_outside_sandbox(&call.args);
        if reviews
            .runs(ctx.db, ctx.thread_id, command, ctx.project_root, outside)
            .await
        {
            ctx.sink.emit(EngineEvent::HeldBack {
                commands: reviews.held(),
            });
        }
    }
    Ok(admitted)
}

/// [`admit_call`]'s decision.
async fn admit(
    call: &Call<'_, '_>,
    mode: TrustMode,
    caller_spawner: Option<u32>,
    cmd_rx: &mut CommandInbox<'_>,
) -> Result<ControlFlow<Exit, bool>> {
    let Call {
        tc,
        args: parsed_args,
        vault,
        ctx,
        ..
    } = call;
    let TurnContext {
        project_root,
        tools,
        thread_allows,
        ..
    } = **ctx;
    if let ControlFlow::Break(exit) = answer_ask_user(call, cmd_rx).await? {
        return Ok(ControlFlow::Break(exit));
    }
    if let ControlFlow::Break(exit) = answer_folder_request(call, cmd_rx).await? {
        return Ok(ControlFlow::Break(exit));
    }
    if let ControlFlow::Break(exit) = read_mac_app(call, cmd_rx).await? {
        return Ok(ControlFlow::Break(exit));
    }
    if let ControlFlow::Break(exit) = validate_call(call).await? {
        return Ok(ControlFlow::Break(exit));
    }

    let mut approval = approval_in_mode(call, mode, caller_spawner);
    if tc.function_name == tools::jobs::NAME && approval == ToolApproval::NeedsConfirmation {
        approval = match check_job(call).await? {
            ControlFlow::Continue(approval) => approval,
            ControlFlow::Break(exit) => return Ok(ControlFlow::Break(exit)),
        };
    }
    if thread_messages::sends(&tc.function_name) && approval == ToolApproval::NeedsConfirmation {
        approval = match check_message(call).await? {
            ControlFlow::Continue(approval) => approval,
            ControlFlow::Break(exit) => return Ok(ControlFlow::Break(exit)),
        };
    }
    // A `kill` of Koda's own processes inside a longer command can't work
    // in the sandbox, approved or not: say how instead of asking.
    if mode != TrustMode::Plan
        && tc.function_name == "Bash"
        && let Some(hint) = tools::shell::own_kill_in_longer_command(
            parsed_args,
            project_root,
            &tools.bg_registry,
            caller_spawner,
        )
    {
        record_tool_result(tc, &hint, false, None, &[], Ran::default(), ctx).await?;
        return Ok(ControlFlow::Break(Exit::Skip));
    }

    // A yes "for this thread" covers the same command or file again.
    let effect = (approval == ToolApproval::NeedsConfirmation).then(|| {
        crate::trust::resolve_tool_effect_with_registry(&tc.function_name, parsed_args, tools)
    });
    let thread_keys = effect.and_then(|effect| {
        trust::thread_allow_keys(
            &tc.function_name,
            parsed_args,
            effect,
            project_root,
            vault.as_deref(),
        )
    });
    // A call that asked runs as approved once a yes covers it, which is
    // what lets an edit land in the notes vault.
    let asked = approval == ToolApproval::NeedsConfirmation;
    if effect.is_some_and(|effect| {
        thread_allows.covers(
            &tc.function_name,
            parsed_args,
            effect,
            project_root,
            vault.as_deref(),
        )
    }) {
        approval = ToolApproval::AutoApprove;
    }

    if tc.function_name == "Bash" {
        let command = parsed_args["command"].as_str().unwrap_or_default();
        if !tools::shell::wants_outside_sandbox(parsed_args) {
            thread_allows.ran_inside(command);
        } else if approval == ToolApproval::NeedsConfirmation
            && crate::sandbox::is_available()
            && someone_can_answer(ctx)
            && let Some(hint) = thread_allows.sent_back(command)
        {
            // Cut down to what has to leave the sandbox before the person
            // is asked about it.
            record_tool_result(tc, &hint, false, None, &[], Ran::default(), ctx).await?;
            return Ok(ControlFlow::Break(Exit::Skip));
        }
    }

    match approval {
        ToolApproval::AutoApprove => {
            // Execute without asking
        }
        ToolApproval::Blocked => {
            // Plan mode: emit ActionBlocked event, let the client render it
            let detail = tools::describe_action(&tc.function_name, parsed_args);
            call.record_blocked(detail).await?;
            return Ok(ControlFlow::Break(Exit::Skip));
        }
        ToolApproval::NeedsConfirmation => {
            let effect = effect.expect("computed for every NeedsConfirmation");
            // In Auto a second model may answer in the user's place.
            if tc.function_name == "Bash"
                && mode == TrustMode::Auto
                && crate::sandbox::is_available()
                && someone_can_answer(ctx)
            {
                use crate::auto_review::{NEEDS_THE_USER, Outcome, Request, review};
                let text = |key: &str| parsed_args[key].as_str().filter(|s| !s.trim().is_empty());
                let request = Request {
                    command: text("command").unwrap_or_default(),
                    folder: project_root,
                    question: text("question"),
                    reason: text("reason"),
                    outside: tools::shell::wants_outside_sandbox(parsed_args),
                    background: parsed_args["background"].as_bool().unwrap_or(false),
                };
                if tools.reviews().take_allowed(&request) {
                    return Ok(ControlFlow::Continue(true));
                }
                let note = |message: String| {
                    ctx.sink.emit_child(&tc.id, EngineEvent::Info { message });
                };
                let reviews = tools.reviews();
                match review(ctx.config, reviews, request, ctx.sink, &ctx.cancel).await {
                    Outcome::Allow(reason) => {
                        note(format!("Approved by the second model: {reason}"));
                        return Ok(ControlFlow::Continue(true));
                    }
                    Outcome::Block(reason) => {
                        note(format!("Held back by the second model: {reason}"));
                        return hold_back(call, Some(&reason)).await;
                    }
                    Outcome::Ask if ctx.cancel.is_cancelled() => {
                        return Ok(ControlFlow::Break(Exit::Stopped));
                    }
                    // Nobody is here to answer: the run goes on without it.
                    Outcome::Ask if reviews.unattended() => {
                        note(format!("Held back. {NEEDS_THE_USER}"));
                        return hold_back(call, None).await;
                    }
                    Outcome::Ask => {}
                }
            }
            if let ControlFlow::Break(exit) =
                confirm_call(call, effect, thread_keys, cmd_rx).await?
            {
                return Ok(ControlFlow::Break(exit));
            }
        }
    }
    Ok(ControlFlow::Continue(asked))
}

/// Whether the user asked for what a `ScheduleJob` call does to a job
/// ([`crate::auto_review::job_asked_for`]); otherwise they are asked. Breaks for
/// one that can't be done, before anyone is asked.
async fn check_job(call: &Call<'_, '_>) -> Result<ControlFlow<Exit, ToolApproval>> {
    let Call { tc, ctx, .. } = call;
    match describe_job(call).await {
        Ok((ask, job)) => {
            let asked = crate::auto_review::job_asked_for(
                ctx.config,
                ctx.tools.reviews(),
                &tc.id,
                ask.request.as_deref(),
                &job.text,
                ctx.sink,
                &ctx.cancel,
            );
            let asked = asked.await;
            if ctx.cancel.is_cancelled() {
                return Ok(ControlFlow::Break(Exit::Stopped));
            }
            // A thread in Plan gets nothing done in Auto by way of a job without
            // the user's own yes. That they asked for it still gives its runs
            // their words.
            let from_plan = job.in_auto && ctx.mode == TrustMode::Plan;
            Ok(ControlFlow::Continue(match asked && !from_plan {
                true => ToolApproval::AutoApprove,
                false => ToolApproval::NeedsConfirmation,
            }))
        }
        Err(why) => {
            record_tool_result(tc, &why, false, None, &[], Ran::default(), ctx).await?;
            Ok(ControlFlow::Break(Exit::Skip))
        }
    }
}

/// Whether a message to another thread goes without asking: to one of the same
/// project, when the user asked for it. To another project they are always
/// asked, whatever the mode and whatever they said, and nobody answers in their
/// place. What is let through waits in the outbox, which the call sends from.
/// Breaks for one that can't be sent, before anyone is asked.
async fn check_message(call: &Call<'_, '_>) -> Result<ControlFlow<Exit, ToolApproval>> {
    let Call { tc, ctx, .. } = call;
    let planned = thread_messages::plan(ctx.tools, &tc.function_name, &call.args, ctx.project_root);
    let (ask, message) = match planned.await {
        Ok(planned) => planned,
        Err(why) => {
            record_tool_result(tc, &why, false, None, &[], Ran::default(), ctx).await?;
            return Ok(ControlFlow::Break(Exit::Skip));
        }
    };
    // As for a job: a thread in Plan gets nothing done in Auto by way of
    // another without the user's own yes.
    let from_plan =
        ctx.mode == TrustMode::Plan && message.mode == koda_protocol::state::TrustMode::Auto;
    let asked_for = !message.to_other_project
        && !from_plan
        && crate::auto_review::message_asked_for(
            ctx.config,
            ctx.tools.reviews(),
            ask.request.as_deref(),
            &thread_messages::in_words(&message),
            ctx.sink,
            &ctx.cancel,
        )
        .await;
    if ctx.cancel.is_cancelled() {
        return Ok(ControlFlow::Break(Exit::Stopped));
    }
    ctx.tools.outbox().put(&tc.id, message);
    Ok(ControlFlow::Continue(match asked_for {
        true => ToolApproval::AutoApprove,
        false => ToolApproval::NeedsConfirmation,
    }))
}

/// A `ScheduleJob` call read, and what it would do, for the question about it:
/// only its keeper knows the job it means and says its schedule in words. Or why
/// it can't be done.
async fn describe_job(
    call: &Call<'_, '_>,
) -> Result<(tools::jobs::JobAsk, tools::jobs::Described), String> {
    let ask = tools::jobs::parse(&call.args)?;
    let ctx = call.ctx;
    let keeper = ctx.tools.job_keeper().ok_or(tools::jobs::NO_KEEPER)?;
    let job = keeper.describe(&ask, ctx.project_root).await?;
    Ok((ask, job))
}

/// AskUser: pause inference, show the question, wait for the answer.
/// Handled here (not in execute_one_tool) because it needs sink + cmd_rx.
/// Continues for any other tool.
async fn answer_ask_user(
    call: &Call<'_, '_>,
    cmd_rx: &mut CommandInbox<'_>,
) -> Result<ControlFlow<Exit>> {
    let Call {
        tc,
        args: parsed_args,
        ctx,
        ..
    } = call;
    if tc.function_name == "AskUser" && ctx.tools.asking_agent().is_some() {
        record_tool_result(
            tc,
            SUB_AGENT_CANT_ASK,
            false,
            None,
            &[],
            Ran::default(),
            ctx,
        )
        .await?;
        return Ok(ControlFlow::Break(Exit::Skip));
    }
    if tc.function_name == "AskUser" {
        let answer = handle_ask_user(ctx.sink, cmd_rx, &ctx.cancel, &tc.id, parsed_args).await;
        let result = match answer {
            Some(text) if !text.trim().is_empty() => {
                // An answer the model offered isn't the user's own words.
                let offered = |option: &serde_json::Value| {
                    let label = option["label"].as_str().or(option.as_str());
                    label.is_some_and(|label| text.contains(label.trim()))
                };
                let options = parsed_args["options"].as_array();
                let typed = !options.is_some_and(|options| options.iter().any(offered));
                // What they allowed before and hasn't run was before this.
                let reviews = ctx.tools.reviews();
                if reviews.prompted(ctx.db, ctx.thread_id).await {
                    ctx.sink.emit(EngineEvent::HeldBack {
                        commands: Vec::new(),
                    });
                }
                hear(ctx, typed, text.clone(), parsed_args.to_string()).await;
                text
            }
            Some(_) => tools::ask_user::NO_ANSWER.into(),
            None => return Ok(ControlFlow::Break(Exit::Stopped)),
        };
        // Whole, however long: it is what the user said.
        record_unrun_call(tc, &result, ToolOutcome::Success, ctx).await?;
        return Ok(ControlFlow::Break(Exit::Skip));
    }
    Ok(ControlFlow::Continue(()))
}

/// `RequestFolderAccess`: ask the person, and open what they say yes to. Nobody and
/// nothing answers in their place, in any mode. Continues for any other tool.
async fn answer_folder_request(
    call: &Call<'_, '_>,
    cmd_rx: &mut CommandInbox<'_>,
) -> Result<ControlFlow<Exit>> {
    let Call { tc, args, ctx, .. } = call;
    if tc.function_name != folder_request::NAME {
        return Ok(ControlFlow::Continue(()));
    }
    let skip = Ok(ControlFlow::Break(Exit::Skip));
    let source = ctx.tools.folder_access();
    let attended = ctx.tools.asking_agent().is_none()
        && ctx.sink.can_ask()
        && !ctx.tools.reviews().unattended();
    let Some(source) = source.filter(|_| attended) else {
        record_unrun_call(tc, folder_request::NOBODY, ToolOutcome::Declined, ctx).await?;
        return skip;
    };
    let closed = ctx.tools.closed_folders().await;
    let asked = closed
        .map_err(|e| format!("{e:#}"))
        .and_then(|closed| folder_request::parse(args, closed.as_ref(), ctx.project_root));
    let (asked, reason) = match asked {
        Ok(asked) => asked,
        Err(why) => {
            record_tool_result(tc, &why, false, None, &[], Ran::default(), ctx).await?;
            return skip;
        }
    };
    let request = folder_request::request(&asked, reason, ctx.config);
    let question = folder_request::in_words(&request);
    let decision = request_approval(
        ctx.sink,
        cmd_rx,
        &ctx.cancel,
        &tc.id,
        &tc.function_name,
        &question,
        None,
        Some(crate::approval_flow::About::Folders(request)),
        None,
        tools::ToolEffect::ReadOnly,
        true,
        None,
    );
    let once = match decision.await {
        Some(ApprovalDecision::Approve) => true,
        Some(ApprovalDecision::ApproveForSession) => false,
        Some(ApprovalDecision::Cancel) | None => return Ok(ControlFlow::Break(Exit::Stopped)),
        Some(ApprovalDecision::RejectAuto { .. }) => {
            record_unrun_call(tc, folder_request::NOBODY, ToolOutcome::Declined, ctx).await?;
            return skip;
        }
        Some(ApprovalDecision::RejectWithFeedback { feedback }) => {
            let no = format!("The user keeps it closed, and says: {feedback}");
            hear(ctx, true, format!("No. {feedback}"), question).await;
            record_unrun_call(tc, &no, ToolOutcome::Declined, ctx).await?;
            return skip;
        }
        // Any other answer isn't one to this question.
        Some(_) => {
            hear(ctx, true, "No, keep it closed.".into(), question).await;
            let no = "The user keeps it closed. Go on without it, and don't ask for it again.";
            record_unrun_call(tc, no, ToolOutcome::Declined, ctx).await?;
            return skip;
        }
    };
    tracing::info!(
        "the user opened to thread {}, once: {once}: {asked:?}",
        ctx.thread_id
    );
    // Opened here and not on the other thread, which a stopped turn doesn't wait for.
    let looked = asked.clone();
    let look = move || {
        let opening = |one| crate::closed_folders::Opening::of(one, once);
        looked.iter().map(opening).collect()
    };
    let openings = tokio::task::spawn_blocking(look).await?;
    source.opened().open(openings);
    let closed = ctx.tools.closed_folders().await;
    let told = match closed {
        Ok(closed) => {
            let told = move || folder_request::opened(&asked, once, closed.as_ref());
            tokio::task::spawn_blocking(told).await?
        }
        Err(e) => format!("{e:#}"),
    };
    record_unrun_call(tc, &told, ToolOutcome::Success, ctx).await?;
    skip
}

/// What a call wants of the Mac's own apps.
enum Wanted {
    Events(calendar::Ask),
    Emails(mail::Search),
    Whole(Vec<i64>, String),
    Conversations(messages::Ask),
}

impl Wanted {
    fn of(name: &str, args: &serde_json::Value) -> Result<Self, String> {
        match name {
            mail::SEARCH => mail::parse_search(args).map(Self::Emails),
            mail::READ => mail::parse_read(args).map(|(ids, why)| Self::Whole(ids, why)),
            messages::NAME => messages::parse(args).map(Self::Conversations),
            _ => calendar::parse(args).map(Self::Events),
        }
    }

    fn reason(&self) -> &str {
        match self {
            Self::Events(ask) => &ask.reason,
            Self::Emails(ask) => &ask.reason,
            Self::Whole(_, reason) => reason,
            Self::Conversations(ask) => &ask.reason,
        }
    }
}

/// `ReadCalendar`, `SearchMail`, `ReadMail` and `ReadMessages`: ask the person, if this thread
/// hasn't their yes, and read. Nobody and nothing answers in their place, in any
/// mode. Continues for any other tool.
async fn read_mac_app(
    call: &Call<'_, '_>,
    cmd_rx: &mut CommandInbox<'_>,
) -> Result<ControlFlow<Exit>> {
    let Call { tc, args, ctx, .. } = call;
    let Some(app) = crate::mac_apps::app_of(&tc.function_name) else {
        return Ok(ControlFlow::Continue(()));
    };
    let skip = Ok(ControlFlow::Break(Exit::Skip));
    let place = crate::mac_apps::place(ctx.config);
    let found = async {
        let wanted = Wanted::of(&tc.function_name, args)?;
        let off = match app {
            koda_protocol::mac_apps::MacApp::Calendar => calendar::OFF,
            koda_protocol::mac_apps::MacApp::Mail => mail::OFF,
            koda_protocol::mac_apps::MacApp::Messages => messages::OFF,
        };
        let apps = ctx.tools.mac_apps().ok_or(off)?;
        let readable = apps.readable(place).await?;
        let scope = readable.scope(app).ok_or(off)?.clone();
        Ok::<_, String>((wanted, apps, readable, scope))
    };
    let (wanted, apps, readable, scope) = match found.await {
        Ok(found) => found,
        Err(why) => {
            record_tool_result(tc, &why, false, None, &[], Ran::default(), ctx).await?;
            return skip;
        }
    };
    let attended = ctx.tools.asking_agent().is_none()
        && ctx.sink.can_ask()
        && !ctx.tools.reviews().unattended();
    if scope.ask {
        if !attended {
            record_unrun_call(tc, calendar::NOBODY, ToolOutcome::Declined, ctx).await?;
            return skip;
        }
        let every_thread =
            match ask_for_mac_app(call, &*apps, &scope, wanted.reason(), cmd_rx).await? {
                ControlFlow::Continue(every_thread) => every_thread,
                ControlFlow::Break(exit) => return Ok(ControlFlow::Break(exit)),
            };
        if let Some(every_thread) = every_thread {
            // The yes holds for this call all the same.
            if let Err(why) = apps.allow(app, place, every_thread).await {
                ctx.sink.emit(EngineEvent::Warn {
                    message: format!("Your answer wasn't kept, so Koda will ask again: {why}"),
                });
            }
        }
    }
    let started = std::time::Instant::now();
    let read = read_wanted(ctx, &*apps, &readable, wanted, attended);
    let Some(read) = finish_unless_cancelled(read, &ctx.cancel).await else {
        return Ok(ControlFlow::Break(Exit::Stopped));
    };
    let ran = Ran {
        exit_code: None,
        duration_ms: Some(started.elapsed().as_millis() as u64),
    };
    match read {
        Ok((told, reading)) => {
            ctx.sink.emit(EngineEvent::MacAppRead {
                id: tc.id.clone(),
                reading: Box::new(reading),
            });
            record_tool_result(tc, &told, true, None, &[], ran, ctx).await?;
        }
        Err(why) => record_tool_result(tc, &why, false, None, &[], ran, ctx).await?,
    }
    skip
}

/// The question whether this thread may read one of the Mac's own apps: on a yes, whether
/// it is for every thread, or `None` for one that is for this call alone.
async fn ask_for_mac_app(
    call: &Call<'_, '_>,
    apps: &dyn crate::mac_apps::MacApps,
    scope: &crate::mac_apps::MacAppScope,
    reason: &str,
    cmd_rx: &mut CommandInbox<'_>,
) -> Result<ControlFlow<Exit, Option<bool>>> {
    let Call { tc, ctx, .. } = call;
    let request = crate::mac_apps::request(scope, reason.to_string(), ctx.config);
    let question = crate::mac_apps::in_words(&request);
    let decision = request_approval(
        ctx.sink,
        cmd_rx,
        &ctx.cancel,
        &tc.id,
        &tc.function_name,
        &question,
        None,
        Some(crate::approval_flow::About::MacApps(request)),
        None,
        tools::ToolEffect::ReadOnly,
        true,
        None,
    );
    let no = match decision.await {
        // This one call.
        Some(ApprovalDecision::Approve) => return Ok(ControlFlow::Continue(None)),
        Some(ApprovalDecision::ApproveForSession) => return Ok(ControlFlow::Continue(Some(false))),
        Some(ApprovalDecision::ApproveAlways) => return Ok(ControlFlow::Continue(Some(true))),
        Some(ApprovalDecision::Cancel) | None => return Ok(ControlFlow::Break(Exit::Stopped)),
        Some(ApprovalDecision::RejectAuto { .. }) => calendar::NOBODY.to_string(),
        Some(ApprovalDecision::RejectAlways) => {
            hear(ctx, true, "No, in no thread.".into(), question).await;
            match apps.turn_off(scope.app).await {
                Ok(()) => calendar::TURNED_OFF.to_string(),
                Err(why) => {
                    ctx.sink.emit(EngineEvent::Warn {
                        message: format!(
                            "It couldn't be turned off, so Koda will ask again: {why}. You can \
                             turn it off under Settings > Mac apps"
                        ),
                    });
                    calendar::NO.to_string()
                }
            }
        }
        Some(ApprovalDecision::RejectWithFeedback { feedback }) => {
            hear(ctx, true, format!("No. {feedback}"), question).await;
            format!("The user said no, and says: {feedback}")
        }
        // Any other answer isn't one to this question.
        Some(_) => {
            hear(ctx, true, "No.".into(), question).await;
            calendar::NO.to_string()
        }
    };
    record_unrun_call(tc, &no, ToolOutcome::Declined, ctx).await?;
    Ok(ControlFlow::Break(Exit::Skip))
}

/// What the model reads of what was `wanted`, and what the user is told of it.
async fn read_wanted(
    ctx: &TurnContext<'_>,
    apps: &dyn crate::mac_apps::MacApps,
    readable: &crate::mac_apps::Readable,
    wanted: Wanted,
    attended: bool,
) -> Result<(String, koda_protocol::mac_apps::MacAppReading), String> {
    use koda_protocol::mac_apps::{MacApp, MacAppReading};
    let room = ctx.tools.caps.tool_result_chars;
    let reading = |app, names| MacAppReading {
        app,
        names,
        count: 0,
        found: None,
        unanswered: false,
        unread: false,
        with: None,
        search: None,
        from: None,
        to: None,
        model_provider: ctx.config.provider_type.to_string(),
        place: crate::mac_apps::place(ctx.config),
        host: crate::mac_apps::other_host(ctx.config),
    };
    match wanted {
        Wanted::Events(ask) => {
            let read = apps.events(readable, &ask.from, &ask.to, attended);
            let mut read = read.await?;
            read.events = calendar::matching(read.events, ask.search.as_deref());
            let (told, count) = calendar::told(&ask, &read, room);
            let reading = MacAppReading {
                count,
                search: ask.search,
                from: Some(ask.from),
                to: Some(ask.to),
                ..reading(MacApp::Calendar, read.names)
            };
            Ok((told, reading))
        }
        Wanted::Emails(ask) => {
            let ask = ask.sought;
            let read = apps.mail(readable, &ask).await?;
            let (told, _) = mail::told_found(&ask, &read, room);
            let reading = MacAppReading {
                found: Some(read.total),
                search: ask.search,
                unanswered: ask.unanswered,
                unread: ask.unread,
                from: Some(ask.from),
                to: Some(ask.to),
                ..reading(MacApp::Mail, read.names)
            };
            Ok((told, reading))
        }
        Wanted::Conversations(ask) => {
            let mut read = apps.messages(readable, &ask.from, &ask.to).await?;
            read.conversations = messages::matching(read.conversations, &ask);
            let (told, count) = messages::told(&ask, &read, room);
            let reading = MacAppReading {
                count,
                with: ask.with,
                unanswered: ask.unanswered,
                unread: ask.unread,
                from: Some(ask.from),
                to: Some(ask.to),
                ..reading(MacApp::Messages, Vec::new())
            };
            Ok((told, reading))
        }
        Wanted::Whole(ids, _) => {
            let (emails, names) = apps.mail_texts(readable, &ids).await?;
            let (told, count) = mail::told_whole(&ids, &emails, room);
            let reading = MacAppReading {
                count,
                ..reading(MacApp::Mail, names)
            };
            Ok((told, reading))
        }
    }
}

/// Pre-flight validation: catch errors before bothering the user
/// with an approval prompt that will inevitably fail. A stop ends it: it reads
/// the file to edit, which may not answer.
async fn validate_call(call: &Call<'_, '_>) -> Result<ControlFlow<Exit>> {
    let Call {
        tc,
        args: parsed_args,
        ctx,
        ..
    } = call;
    let checked = tools::validate::validate_with_registry(
        ctx.tools,
        &tc.function_name,
        parsed_args,
        ctx.project_root,
    );
    let Some(error) = finish_unless_cancelled(checked, &ctx.cancel).await else {
        return Ok(ControlFlow::Break(Exit::Stopped));
    };
    if let Some(error) = error {
        record_tool_result(
            tc,
            &format!("Validation error: {error}"),
            false,
            None,
            &[],
            Ran::default(),
            ctx,
        )
        .await?;
        return Ok(ControlFlow::Break(Exit::Skip));
    }
    Ok(ControlFlow::Continue(()))
}

/// Keep what the person said for the second model, after `before`.
async fn hear(ctx: &TurnContext<'_>, typed: bool, text: String, before: String) {
    use koda_state::thread_store::ThreadStore;
    let reviews = ctx.tools.reviews();
    let thread_id = reviews.thread_of(ctx.thread_id);
    let boundary = ctx.db.message_boundary(&thread_id).await;
    let said = crate::auto_review::Said {
        typed,
        scheduled: false,
        dictated: false,
        cut: false,
        follows: false,
        used: Vec::new(),
        text,
        pasted: Vec::new(),
        before,
        at: boundary.map_or(0, |boundary| boundary.messages),
    };
    reviews.hear(ctx.db, &thread_id, said).await;
}

/// Let the second model know that the person said no to a command, and what
/// else they said. Asked for again, that command goes to them, not to it.
async fn refused(call: &Call<'_, '_>, feedback: Option<&str>) {
    if call.tc.function_name == tools::jobs::NAME {
        let job = describe_job(call).await;
        let job = job.map_or(String::new(), |(_, job)| job.text);
        call.ctx.tools.reviews().refuse_job();
        let no = match feedback {
            Some(feedback) => format!("No. {feedback}"),
            None => "No, don't.".to_string(),
        };
        hear(call.ctx, true, no, format!("May I do this?\n{job}")).await;
        return;
    }
    if let Some(message) = call.ctx.tools.outbox().take(&call.tc.id) {
        call.ctx.tools.reviews().refuse_job();
        let no = match feedback {
            Some(feedback) => format!("No. {feedback}"),
            None => "No, don't send it.".to_string(),
        };
        let asked = thread_messages::in_words(&message);
        hear(call.ctx, true, no, asked).await;
        return;
    }
    let command = match call.args["command"].as_str() {
        Some(command) if call.tc.function_name == "Bash" => command,
        _ => return,
    };
    let ctx = call.ctx;
    ctx.tools.reviews().refuse(command, ctx.project_root);
    let no = match feedback {
        Some(feedback) => format!("No. {feedback}"),
        None => "No, don't run it.".to_string(),
    };
    let asked = call.args["question"].as_str().unwrap_or_default();
    hear(
        ctx,
        true,
        no,
        format!("{asked}\nMay I run this?\n{command}"),
    )
    .await;
}

/// Leave the call's command out, for the second model's `reason` or because
/// only the person can allow it, and tell the model. They still can, while
/// Koda goes on; a sub-agent goes back to its caller with it instead.
async fn hold_back(call: &Call<'_, '_>, reason: Option<&str>) -> Result<ControlFlow<Exit, bool>> {
    let Call { tc, ctx, .. } = call;
    let reviews = ctx.tools.reviews();
    let offered = ctx.tools.asking_agent().is_none();
    if offered {
        let why = reason.unwrap_or(crate::auto_review::NEEDS_THE_USER);
        offer_held_back(call, why.to_string()).await;
    }
    let told = crate::auto_review::held_back(reason, reviews.unattended(), offered);
    record_unrun_call(tc, &told, ToolOutcome::Declined, ctx).await?;
    Ok(ControlFlow::Break(Exit::Skip))
}

/// Offer the person the call's command, which was held back.
async fn offer_held_back(call: &Call<'_, '_>, held_because: String) {
    let ctx = call.ctx;
    let asked = tools::approval_command(&call.tc.function_name, &call.args, ctx.project_root);
    let Some(asked) = asked else {
        return;
    };
    let reviews = ctx.tools.reviews();
    let held = koda_protocol::turn::HeldBackCommand {
        item_id: call.tc.id.clone(),
        held_because,
        reading: asked
            .reading
            .unwrap_or_else(|| tools::command_reading(&asked.command, asked.outside_sandbox, "")),
        question: asked.question,
        reason: asked.reason,
        command: asked.command,
        cwd: asked.cwd.to_string_lossy().into_owned(),
        outside_sandbox: asked.outside_sandbox,
        background: asked.background,
    };
    reviews.hold(ctx.db, ctx.thread_id, held).await;
    ctx.sink.emit(EngineEvent::HeldBack {
        commands: reviews.held(),
    });
}

/// Whether a person could answer an approval in this thread: a sub-agent's
/// goes to the client of the thread it works for.
fn someone_can_answer(ctx: &TurnContext<'_>) -> bool {
    match ctx.tools.asking_agent() {
        Some(_) => ctx.tools.approver().is_some_and(|asked| asked.can_ask()),
        None => ctx.sink.can_ask(),
    }
}

/// What `mode` makes of a call, before any yes from the thread or the person.
fn approval_in_mode(
    call: &Call<'_, '_>,
    mode: TrustMode,
    caller_spawner: Option<u32>,
) -> ToolApproval {
    let tc = call.tc;
    let tools = call.ctx.tools;
    let mut approval = trust::check_tool_with_registry(
        &tc.function_name,
        &call.args,
        mode,
        Some(call.ctx.project_root),
        tools,
    );
    // With no kernel sandbox to hold it, Auto asks about every command, a
    // `kill` too. Stopping a background process Koda started is Koda's to
    // do, not a command's, so it doesn't ask.
    if mode == TrustMode::Auto
        && approval == ToolApproval::NeedsConfirmation
        && tc.function_name == "Bash"
        && tools::shell::signals_only_own_background(&call.args, &tools.bg_registry, caller_spawner)
    {
        approval = ToolApproval::AutoApprove;
    }
    approval
}

/// Ask for the call's approval, and act on the answer: continues when it
/// may run.
async fn confirm_call(
    call: &Call<'_, '_>,
    effect: tools::ToolEffect,
    thread_keys: Option<Vec<String>>,
    cmd_rx: &mut CommandInbox<'_>,
) -> Result<ControlFlow<Exit>> {
    let decision = match ask_decision(call, effect, thread_keys.is_some(), cmd_rx).await? {
        ControlFlow::Continue(decision) => decision,
        ControlFlow::Break(exit) => return Ok(ControlFlow::Break(exit)),
    };
    let tc = call.tc;
    let ctx = call.ctx;
    match decision {
        Some(ApprovalDecision::Approve) => {}
        Some(ApprovalDecision::ApproveMessage { text, request }) => {
            let outbox = ctx.tools.outbox();
            let changed = match outbox.take(&tc.id) {
                Some(message) => thread_messages::changed(message, text, request),
                None => Err("this isn't a message".into()),
            };
            match changed {
                Ok(message) => outbox.put(&tc.id, message),
                Err(why) => {
                    let result = format!("The user changed the message, but it wasn't sent: {why}");
                    record_unrun_call(tc, &result, ToolOutcome::Declined, ctx).await?;
                    return Ok(ControlFlow::Break(Exit::Skip));
                }
            }
        }
        Some(ApprovalDecision::ApproveForSession) => {
            if let Some(keys) = thread_keys {
                ctx.thread_allows.insert(keys);
            }
        }
        Some(ApprovalDecision::ApproveForRepository) => {
            let offer = (tc.function_name == "Bash")
                .then(|| trust::offer(&call.args, ctx.project_root))
                .flatten();
            let saved = if let Some(trust::Offer {
                commands,
                repository: Some(repository),
                ..
            }) = offer
                && let Some(approver) = ctx.tools.approver()
            {
                let rules = commands.iter().filter_map(|c| c.rule()).collect();
                approver.save_commands(&repository, rules)
            } else {
                false
            };
            // The saved rule covers it from here on, and only it: once the
            // person removes it, this thread asks again too.
            if !saved && let Some(keys) = thread_keys {
                ctx.thread_allows.insert(keys);
            }
        }
        // Only a question about the Mac's apps has that answer.
        Some(
            ApprovalDecision::Reject
            | ApprovalDecision::ApproveAlways
            | ApprovalDecision::RejectAlways,
        ) => {
            refused(call, None).await;
            record_unrun_call(tc, "User rejected this action.", ToolOutcome::Declined, ctx).await?;
            return Ok(ControlFlow::Break(Exit::Skip));
        }
        Some(ApprovalDecision::RejectWithFeedback { feedback }) => {
            refused(call, Some(&feedback)).await;
            let result = format!("User rejected this action with feedback: {feedback}");
            record_unrun_call(tc, &result, ToolOutcome::Declined, ctx).await?;
            return Ok(ControlFlow::Break(Exit::Skip));
        }
        Some(ApprovalDecision::RejectAuto { reason }) => {
            ctx.tools.outbox().take(&tc.id);
            // #1022 B15: distinct from Reject so the model knows
            // there's no human in the loop — it should adapt its
            // plan to the structural constraint, not ask for
            // clarification.
            let result = format!("[auto-rejected: {reason}]");
            record_unrun_call(tc, &result, ToolOutcome::Declined, ctx).await?;
            return Ok(ControlFlow::Break(Exit::Skip));
        }
        // Asking stopped the turn (a sub-agent's: only its own)
        // and said `None`.
        Some(ApprovalDecision::Cancel) | None => {
            ctx.tools.outbox().take(&tc.id);
            return Ok(ControlFlow::Break(Exit::Stopped));
        }
    }
    Ok(ControlFlow::Continue(()))
}

/// The answer to a call's approval question; none when asking stopped the
/// turn. Breaks when there was nobody to ask, which answers the call.
async fn ask_decision(
    call: &Call<'_, '_>,
    effect: tools::ToolEffect,
    allow_for_session: bool,
    cmd_rx: &mut CommandInbox<'_>,
) -> Result<ControlFlow<Exit, Option<ApprovalDecision>>> {
    let Call {
        tc,
        args: parsed_args,
        preview: diff_preview,
        vault,
        ctx,
    } = call;
    let TurnContext {
        project_root,
        tools,
        sink,
        ref cancel,
        ..
    } = **ctx;
    let message = tools.outbox().held(&tc.id);
    let detail = match tc.function_name.as_str() {
        tools::jobs::NAME => describe_job(call).await.ok().map(|(_, job)| job.text),
        _ => message.as_ref().map(thread_messages::in_words),
    };
    let detail = detail.unwrap_or_else(|| tools::describe_action(&tc.function_name, parsed_args));
    let command = tools::approval_command(&tc.function_name, parsed_args, project_root);
    let grant_root = trust::grant_root(
        &tc.function_name,
        parsed_args,
        project_root,
        vault.as_deref(),
    );

    // A sub-agent's thread asks in the main thread, naming the
    // agent, as Claude Code and Codex do; any other asks its
    // client.
    let decision = if let Some(agent) = tools.asking_agent() {
        use crate::approval_flow::AgentAnswer;
        let request = crate::approval_flow::AgentApproval {
            agent_name: agent.name.clone(),
            agent_id: agent.id.clone(),
            thread_id: agent.thread_id.clone(),
            tool_call_id: tc.id.clone(),
            tool_name: tc.function_name.clone(),
            detail,
            command,
            preview: diff_preview.clone(),
            effect,
            allow_for_session,
            grant_root,
        };
        let approver = tools.approver();
        match crate::approval_flow::ask_for_agent(approver.as_ref(), &agent, request, cancel).await
        {
            AgentAnswer::Decided(decision) => Some(decision),
            AgentAnswer::Stopped => None,
            AgentAnswer::Nobody => {
                let result = crate::approval_flow::nobody_to_ask(&tc.function_name);
                record_unrun_call(tc, &result, ToolOutcome::Declined, ctx).await?;
                return Ok(ControlFlow::Break(Exit::Skip));
            }
        }
    } else {
        request_approval(
            sink,
            cmd_rx,
            cancel,
            &tc.id,
            &tc.function_name,
            &detail,
            command,
            message.map(crate::approval_flow::About::Message),
            diff_preview.clone(),
            effect,
            allow_for_session,
            grant_root,
        )
        .await
    };
    Ok(ControlFlow::Continue(decision))
}

/// The stricter mode a background agent's thread switched to while the
/// call waited for its answer, when that mode applies; breaks when it
/// refuses the call, which is answered as blocked.
async fn stricter_mode_after_wait(
    call: &Call<'_, '_>,
    asked: bool,
    mode: TrustMode,
) -> Result<ControlFlow<(), Option<TrustMode>>> {
    let Some(now) = call.ctx.follows.map(crate::trust::FollowedMode::now) else {
        return Ok(ControlFlow::Continue(None));
    };
    if !(asked && now < mode) {
        return Ok(ControlFlow::Continue(None));
    }
    let approval = trust::check_tool_with_registry(
        &call.tc.function_name,
        &call.args,
        now,
        Some(call.ctx.project_root),
        call.ctx.tools,
    );
    if approval == ToolApproval::Blocked {
        let detail = tools::describe_action(&call.tc.function_name, &call.args);
        call.record_blocked(detail).await?;
        return Ok(ControlFlow::Break(()));
    }
    Ok(ControlFlow::Continue(Some(now)))
}

/// Run `call`, one of `tool`, to its end. A stop cuts it off, unless `tool`
/// [`finishes_on_stop`] or it has just finished: `Err` is how long it had run.
///
/// Each call of a batch goes through this by itself, as each of Codex's does,
/// so one that has to finish doesn't keep the others running. A call still
/// running after [`crate::inference::CANCEL_GRACE`] takes the turn down with it,
/// the results of the batch included.
///
/// Boxed: a call is large, and a sub-agent's runs on its parent's stack, inside
/// the parent's own loop.
pub(crate) async fn until_stopped<T>(
    tool: &str,
    call: std::pin::Pin<Box<impl Future<Output = T>>>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<T, Duration> {
    if finishes_on_stop(tool) {
        return Ok(call.await);
    }
    let started = std::time::Instant::now();
    finish_unless_cancelled(call, cancel)
        .await
        .ok_or_else(|| started.elapsed())
}

/// Whether a stop leaves a call of `tool` to end by itself. It cuts any other
/// off where it is, as Codex does: a command dies with its process group, and an
/// MCP server is told that its answer is no longer waited for.
///
/// A sub-agent's loop stops with the turn, and then clears up after itself. An
/// edit, a plan and a goal are stored in a moment: cut off, one could be stored
/// all the same with nobody told, so Koda lets it finish, where Codex doesn't.
fn finishes_on_stop(tool: &str) -> bool {
    matches!(
        tool,
        "InvokeAgent"
            | "SpawnAgent"
            | "Write"
            | "Edit"
            | "TodoWrite"
            | "CreateGoal"
            | "UpdateGoal"
            | tools::jobs::NAME
            | thread_messages::START_THREAD
            | thread_messages::MESSAGE_THREAD
    )
}

/// Record how a call that ran ended: with its result, or cut off by the stop.
/// The model is told that it had begun, as Codex tells it "aborted by user after
/// 3.2s" and that such a call may have partially executed.
async fn record_ended(
    tc: &ToolCall,
    ended: Result<Finished, Duration>,
    ctx: &TurnContext<'_>,
) -> Result<()> {
    match ended {
        Ok((_, result, outcome, full_output, images, ran)) => {
            let full_output = full_output.as_deref();
            record_tool_result(tc, &result, outcome, full_output, &images, ran, ctx).await
        }
        Err(ran_for) => {
            let read = format!(
                "The user stopped the turn while this ran, after {:.1}s. It may have done part \
                 of its work.",
                ran_for.as_secs_f32().max(0.1)
            );
            let ran = Ran {
                exit_code: None,
                duration_ms: Some(u64::try_from(ran_for.as_millis()).unwrap_or(u64::MAX)),
            };
            record_tool_result(tc, &read, ToolOutcome::Cancelled, None, &[], ran, ctx).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ToolCall;

    fn make_tool_call(name: &str) -> ToolCall {
        ToolCall {
            id: "t1".to_string(),
            function_name: name.to_string(),
            arguments: "{}".to_string(),
            thought_signature: None,
        }
    }

    /// A tool the request offered goes on; any other is refused, saying so
    /// for a tool that exists and as an unknown name for one that doesn't. A
    /// sub-agent that calls `InvokeAgent` or the like is told what to do
    /// instead.
    #[test]
    fn a_tool_that_was_not_offered_is_refused() {
        let tools = tools::ToolRegistry::new("/test/project".into(), 100_000);
        tools.set_shell_search(true);
        let offered = tools.get_definitions(&["Read".to_string()], &[]);
        let refused = |name: &str| refuse_unoffered(name, &offered, &tools);
        let none_here = "is not among the tools available here";
        let cases = [
            ("Write", none_here),
            ("docs__lookup", none_here),
            ("ReadMcpResource", none_here),
            ("InvokeAgent", none_here),
            ("AskUser", none_here),
            // Replaced by search through the shell, which this agent lacks.
            ("Grep", none_here),
            ("Frobnicate", "Unknown tool: Frobnicate"),
        ];
        assert_eq!(refused("Read"), None);
        for (name, why) in cases {
            let told = refused(name).unwrap_or_else(|| panic!("{name} went on"));
            assert!(told.contains(why), "{name}: {told}");
        }
        let with_bash = tools.get_definitions(&["Bash".to_string()], &[]);
        let told = refuse_unoffered("Grep", &with_bash, &tools).unwrap();
        assert!(told.contains("through `Bash` instead"), "{told}");

        tools.set_asking_agent(crate::approval_flow::AskingAgent {
            name: "reader".into(),
            id: None,
            thread_id: None,
            waiting: None,
        });
        for (name, told) in [
            ("InvokeAgent", SUB_AGENT_CANT_DELEGATE),
            ("SpawnAgent", SUB_AGENT_CANT_DELEGATE),
            ("SendMessage", SUB_AGENT_CANT_DELEGATE),
            ("AskUser", SUB_AGENT_CANT_ASK),
        ] {
            assert_eq!(refused(name).as_deref(), Some(told), "{name}");
        }
        assert!(refused("Write").is_some_and(|told| told.contains(none_here)));
    }

    /// A stop ends the reads that show and check an edit before it is made, though
    /// the file never answers. The runtime's one thread for files is taken here,
    /// as a drive that doesn't answer takes one.
    #[test]
    fn a_stop_ends_the_reads_before_an_edit() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("a.txt"), "one").unwrap();
            let db = koda_state::db::Database::open(&dir.path().join("koda.db"))
                .await
                .unwrap();
            let config = crate::config::KodaConfig::default_for_testing(
                crate::config::ProviderType::LMStudio,
            );
            let sink = crate::engine::sink::TestSink::new();
            let cache = crate::sub_agent_cache::SubAgentCache::new();
            let agents = std::sync::Arc::new(crate::child_agent::ChildAgentRegistry::new());
            let tools = tools::ToolRegistry::new(dir.path().into(), 100_000);
            let allows = crate::trust::ThreadAllows::default();
            let cancel = tokio_util::sync::CancellationToken::new();
            let ctx = TurnContext::new(
                dir.path(),
                &config,
                &db,
                "thread",
                &sink,
                cancel.clone(),
                &cache,
                &agents,
                TrustMode::Auto,
                &tools,
                &allows,
            );
            let mut tc = make_tool_call("Edit");
            tc.arguments =
                serde_json::json!({"file_path": "a.txt", "old_str": "one", "new_str": "two"})
                    .to_string();
            let call = Call::start(&tc, &ctx).await.expect("nothing stopped it");

            let (let_go, taken) = std::sync::mpsc::channel::<()>();
            tokio::task::spawn_blocking(move || taken.recv());
            let mut shown = std::pin::pin!(Call::start(&tc, &ctx));
            let mut checked = std::pin::pin!(validate_call(&call));
            let waits = std::time::Duration::from_millis(50);
            assert!(tokio::time::timeout(waits, &mut shown).await.is_err());
            assert!(tokio::time::timeout(waits, &mut checked).await.is_err());
            cancel.cancel();

            assert!(shown.await.is_none());
            assert!(matches!(
                checked.await.unwrap(),
                ControlFlow::Break(Exit::Stopped)
            ));
            drop(let_go);
        });
    }

    /// Whether `calls` run in parallel in Auto.
    fn run_together(calls: &[ToolCall]) -> bool {
        let root = Path::new("/test/project");
        let tools = tools::ToolRegistry::new(root.into(), 100_000);
        calls
            .iter()
            .all(|tc| runs_unasked(tc, TrustMode::Auto, root, &tools))
    }

    #[test]
    fn test_can_parallelize_read_only() {
        let calls = vec![make_tool_call("Read"), make_tool_call("Grep")];
        assert!(run_together(&calls));
    }

    #[test]
    fn test_cannot_parallelize_bash() {
        // Dangerous bash command should prevent parallelization
        let calls = vec![
            make_tool_call("Read"),
            ToolCall {
                id: "t2".to_string(),
                function_name: "Bash".to_string(),
                arguments: r#"{"command": "rm -rf /tmp/test"}"#.to_string(),
                thought_signature: None,
            },
        ];
        assert!(!run_together(&calls));
    }

    fn bash(command: &str) -> ToolCall {
        ToolCall {
            id: command.to_string(),
            function_name: "Bash".to_string(),
            arguments: serde_json::json!({ "command": command }).to_string(),
            thought_signature: None,
        }
    }

    /// Commands in the sandbox run without asking, so a batch of them runs in
    /// parallel, with reads, as Codex runs shell calls in parallel.
    #[test]
    fn read_only_bash_joins_a_parallel_batch() {
        let calls = vec![
            bash("git status"),
            bash("ls -la src"),
            make_tool_call("Read"),
        ];
        assert!(run_together(&calls));
    }

    /// In Auto a command that changes files runs in the sandbox without a
    /// question, so it runs in parallel too, as in Codex. One asking to leave
    /// the sandbox asks, and the batch runs in order.
    #[test]
    fn a_command_leaving_the_sandbox_keeps_the_batch_in_order() {
        let calls = vec![bash("git status"), bash("touch new.txt")];
        assert!(run_together(&calls));
        let leaving = ToolCall {
            id: "t3".to_string(),
            function_name: "Bash".to_string(),
            arguments: serde_json::json!({
                "command": "git commit -m x",
                "outside_sandbox": true,
                "reason": "commit",
            })
            .to_string(),
            thought_signature: None,
        };
        let calls = vec![bash("git status"), leaving];
        assert!(!run_together(&calls));
    }

    #[test]
    fn test_can_parallelize_agents() {
        let calls = vec![make_tool_call("InvokeAgent"), make_tool_call("InvokeAgent")];
        assert!(run_together(&calls));
    }

    #[test]
    fn test_is_mutating_tool() {
        // Post-#1265 PR-9: classification flows through the catalog
        // (per-call, args-aware). For args-insensitive tools the
        // result is identical to the legacy name-only check; for
        // `Bash` it depends on the command — here we pass `Null`
        // which `BashTool::classify` treats as "unknown command,
        // assume worst case" → mutating.
        let cat = crate::tools::ToolCatalog::default_static();
        let null = serde_json::Value::Null;
        assert!(cat.is_mutating_call("Write", &null));
        assert!(cat.is_mutating_call("Edit", &null));
        assert!(cat.is_mutating_call("Bash", &null));
        assert!(!cat.is_mutating_call("Read", &null));
        assert!(!cat.is_mutating_call("List", &null));
        // InvokeAgent is ReadOnly (a sub-agent's mode is capped by its parent's)
        assert!(!cat.is_mutating_call("InvokeAgent", &null));

        // A command can change whatever the sandbox lets it, so every
        // Bash call counts as a mutation, `echo` included (no read-only
        // list since 0.8.0, as Codex has none).
        let echo = serde_json::json!({"command": "echo hello"});
        assert!(cat.is_mutating_call("Bash", &echo));
    }

    /// A stop cuts a call off where it is, but for one that stores something in
    /// a moment and for a sub-agent, which stops by itself.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_cuts_off_all_but_edits_plans_goals_and_sub_agents() {
        let stopped = tokio_util::sync::CancellationToken::new();
        stopped.cancel();
        let finish = [
            "Write",
            "Edit",
            "TodoWrite",
            "CreateGoal",
            "UpdateGoal",
            "ScheduleJob",
            "StartThread",
            "MessageThread",
            "InvokeAgent",
            "SpawnAgent",
        ];
        let cut_off = [
            "Bash",
            "Monitor",
            "WriteStdin",
            "Read",
            "WebFetch",
            "ReadMcpResource",
            "docs__save",
        ];
        let catalog = tools::ToolCatalog::default_static();
        for (tools, finishes) in [(&finish[..], true), (&cut_off[..], false)] {
            for tool in tools {
                assert!(!finishes || catalog.has_tool(tool), "{tool} is no tool");
                // It isn't done when it is first looked at.
                let call = Box::pin(tokio::task::yield_now());
                let ended = until_stopped(tool, call, &stopped).await;
                assert_eq!(ended.is_ok(), finishes, "{tool}");
            }
        }
    }

    #[test]
    fn a_result_within_the_limit_is_stored_whole() {
        assert_eq!(truncate_for_history("short output", 100), "short output");
        assert_eq!(truncate_for_history("exact", 5), "exact");
    }

    #[test]
    fn a_long_result_is_cut_and_says_how_much_is_gone() {
        let stored = truncate_for_history(&"x".repeat(150), 100);
        assert!(stored.starts_with(&"x".repeat(100)));
        assert!(!stored.starts_with(&"x".repeat(101)));
        assert!(stored.contains("[...truncated 50 chars."), "{stored}");
    }

    /// The limit falls inside a two-byte character: the cut moves back to
    /// the character's start.
    #[test]
    fn a_cut_never_splits_a_character() {
        let stored = truncate_for_history(&"é".repeat(10), 5);
        assert!(stored.starts_with("éé\n\n"), "{stored}");
        assert!(stored.contains("[...truncated 16 chars."), "{stored}");
    }

    #[test]
    fn only_a_true_run_in_background_runs_in_the_background() {
        for background in [
            r#"{"run_in_background": true}"#,
            r#"{"run_in_background": "true"}"#,
            r#"{"run_in_background": "TRUE"}"#,
        ] {
            assert!(runs_in_background(background), "{background}");
        }
        for blocking in [
            "{}",
            r#"{"run_in_background": false}"#,
            r#"{"run_in_background": "yes"}"#,
            r#"{"run_in_background": 1}"#,
            r#"{"run_in_background": null}"#,
            "not json",
        ] {
            assert!(!runs_in_background(blocking), "{blocking}");
        }
    }
}
