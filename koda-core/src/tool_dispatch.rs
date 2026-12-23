//! Tool execution dispatch — sequential, parallel, and split-batch.
//!
//! Routes tool calls from the inference loop to execution, handling
//! approval flow, parallelization, and result recording.
//!
//! ## Dispatch flow
//!
//! ```text
//! Model emits tool calls
//!   → Classify each call's effect (ReadOnly / LocalMutation / Destructive)
//!   → Split into read-only batch + mutation batch
//!   → Read-only tools: execute in parallel (tokio::join)
//!   → Mutation tools: execute sequentially with approval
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
use crate::preview;
use crate::providers::ToolCall;
use crate::sub_agent_dispatch;
use crate::tools;
use crate::trust::{self, ToolApproval, TrustMode};
use crate::turn_context::{ToolExecutionContext, TurnContext};
use koda_state::db::Role;
use koda_state::session_store::SessionStore;

use anyhow::Result;
use std::ops::ControlFlow;
use std::path::Path;

/// Post-execution recording: emit result event and persist to DB. Called after every successful tool execution regardless
/// of execution strategy (parallel, split-batch, or sequential).
///
/// Takes `&TurnContext` (not `ToolExecutionContext`) because spawner
/// identity is irrelevant to recording — only the per-turn ambient
/// fields are read.
pub(crate) async fn record_tool_result(
    tc: &ToolCall,
    result: &str,
    success: bool,
    full_output: Option<&str>,
    images: &[crate::providers::ImageData],
    ran: Ran,
    ctx: &TurnContext<'_>,
) -> Result<()> {
    let TurnContext {
        db,
        session_id,
        sink,
        tools,
        ..
    } = *ctx;
    let max_result_chars = tools.caps.tool_result_chars;
    sink.emit(EngineEvent::ToolCallResult {
        id: tc.id.clone(),
        name: tc.function_name.clone(),
        output: result.to_string(),
        outcome: success.into(),
        exit_code: ran.exit_code,
        duration_ms: ran.duration_ms,
    });

    // If we have separate full output (Bash smart summary), use the dedicated
    // two-column insert so the model sees the summary while RecallContext can
    // search the full output.
    if let Some(full) = full_output {
        db.insert_tool_message_with_full(session_id, result, &tc.id, full)
            .await?;
    } else {
        let stored = truncate_for_history(result, max_result_chars);
        let message_id = db
            .insert_message(
                session_id,
                &Role::Tool,
                Some(&stored),
                None,
                Some(&tc.id),
                None,
            )
            .await?;
        store_tool_images(db, session_id, message_id, images).await?;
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

/// Store the images a tool returned on its result's message, so every later
/// call sends them, as a prompt's images are (Read v2).
pub(crate) async fn store_tool_images(
    db: &(impl koda_state::session_store::SessionStore + ?Sized),
    session_id: &str,
    message_id: i64,
    images: &[crate::providers::ImageData],
) -> Result<()> {
    if images.is_empty() {
        return Ok(());
    }
    db.set_message_images(session_id, message_id, &serde_json::to_string(images)?)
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

/// Decide whether a batch of tool calls can run in parallel.
///
/// A batch is parallel-eligible iff every call in it (a) auto-approves
/// under the current trust mode and (b) doesn't conflict with another
/// call in the batch on the same target file.
///
/// The batch must hold no `AskUser` beside other calls: it needs no approval,
/// so it would count as eligible, and only [`execute_tools_sequential`] can
/// ask it. The inference loop's `run_batch` gives it a group of its own.
pub(crate) fn can_parallelize(
    tool_calls: &[ToolCall],
    mode: TrustMode,
    project_root: &Path,
    notes_vault: Option<&Path>,
) -> bool {
    let all_approved = !tool_calls.iter().any(|tc| {
        let args: serde_json::Value = serde_json::from_str(&tc.arguments).unwrap_or_default();
        matches!(
            trust::check_tool_with_vault(
                &tc.function_name,
                &args,
                mode,
                Some(project_root),
                notes_vault,
            ),
            ToolApproval::NeedsConfirmation | ToolApproval::Blocked
        )
    });

    if !all_approved {
        return false;
    }

    !has_file_conflict(tool_calls)
}

/// Whether two mutating calls in the batch target the same file. Such a batch
/// has to run in the order the model gave it, so neither
/// [`execute_tools_parallel`] nor [`execute_tools_split_batch`] can take it:
/// concurrent Edits can each read the original file and lose the other's
/// change, and a split can put a later call first.
pub(crate) fn has_file_conflict(tool_calls: &[ToolCall]) -> bool {
    let mut seen = std::collections::HashSet::new();
    let catalog = crate::tools::ToolCatalog::default_static();
    tool_calls.iter().any(|tc| {
        let args: serde_json::Value = serde_json::from_str(&tc.arguments).unwrap_or_default();
        if !catalog.is_mutating_call(&tc.function_name, &args) {
            return false;
        }
        if let Some(path) = catalog
            .get_tool(&tc.function_name)
            .and_then(|tool| tool.mutated_path(&args))
        {
            // If the path is already in the set, we have a conflict
            !seen.insert(path.to_string_lossy().into_owned())
        } else {
            false
        }
    })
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
        "InvokeAgent" | "SpawnAgent" | "SendMessage" | "AskUser"
    )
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
/// agent doesn't have. A sub-agent is told what to do instead of the tools
/// below. An allowlist can still offer it one of them: the call then goes on,
/// and [`execute_one_tool`] or [`answer_ask_user`] refuses it.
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
    // workspace setup, DB session, and a provider call.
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
    // parent turn's sandbox: a session built for Plan and now in Auto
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
    // their model requests used; `TodoWrite` sends the plan;
    // `Monitor`, like `Bash`, needs its call's id to be named in a
    // network question. A call run early, while the reply streams
    // (Anthropic's), always gets the sink.
    let streaming = if matches!(
        tc.function_name.as_str(),
        "Bash" | "Monitor" | "WebSearch" | "WebFetch" | "TodoWrite"
    ) {
        Some((sink, tc.id.as_str()))
    } else {
        None
    };
    // In the turn's mode: a session a person answers may be in Plan
    // now though its tools were built for another.
    // What the person allowed beyond the mode: this call, if it asked,
    // and the notes vault, if they allowed it for the session.
    let approval = crate::tools::CallApproval {
        confirmed: tx.confirmed,
        vault_granted: tools.notes_vault().is_some_and(|vault| {
            tx.turn
                .session_allows
                .contains(&trust::notes_vault_key(&vault))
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
/// success, full output, images, how it ran).
#[tracing::instrument(skip_all, fields(tool = %tc.function_name))]
pub(crate) async fn execute_one_tool(
    tc: &ToolCall,
    tx: ToolExecutionContext<'_>,
) -> (
    String,
    String,
    bool,
    Option<String>,
    Vec<crate::providers::ImageData>,
    Ran,
) {
    let started = std::time::Instant::now();
    let ran = |exit_code: Option<i32>| Ran {
        exit_code,
        duration_ms: Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
    };
    let mut exit_code = None;
    let tools = tx.turn.tools;
    // A sub-agent's loop: it can't start or message agents. Its tool list
    // leaves these out; this answers a model that calls one anyway.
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

    (
        tc.id.clone(),
        result,
        success,
        full_output,
        images,
        ran(exit_code),
    )
}

/// Pre-flight validate a tool call, then execute it.
///
/// Used by the parallel + split-batch arms (#1022 B14). The sequential
/// arm keeps its own pre-execute validation step because it runs *before*
/// approval prompting — we don't want to bother the user with a
/// confirmation that's guaranteed to fail. Parallel/split-batch only
/// reach this point when every tool was already classified `AutoApprove`,
/// so validate-then-execute is the right order.
async fn validate_then_execute_one_tool(
    tc: &ToolCall,
    tx: ToolExecutionContext<'_>,
) -> (
    String,
    String,
    bool,
    Option<String>,
    Vec<crate::providers::ImageData>,
    Ran,
) {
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
            false,
            None,
            Vec::new(),
            Ran::default(),
        );
    }

    execute_one_tool(tc, tx).await
}

/// What each call will change, worked out before any of them runs. A batch
/// that runs together reports its calls once they have finished, when the
/// files no longer show what an edit changed.
async fn previews_of<'a>(
    tool_calls: impl Iterator<Item = &'a ToolCall>,
    project_root: &Path,
    notes_vault: Option<&Path>,
) -> Vec<Option<preview::DiffPreview>> {
    let mut previews = Vec::new();
    for tc in tool_calls {
        let args: serde_json::Value = serde_json::from_str(&tc.arguments).unwrap_or_default();
        previews
            .push(preview::compute_in(&tc.function_name, &args, project_root, notes_vault).await);
    }
    previews
}

/// Say that each of a batch's calls starts, before any runs, as Codex sends
/// each call's begin event as it starts: a client shows them running, and
/// what they do meanwhile (a sub-agent's progress) follows its own call's
/// start.
fn announce<'a>(
    tool_calls: impl Iterator<Item = &'a ToolCall>,
    previews: Vec<Option<preview::DiffPreview>>,
    ctx: &TurnContext<'_>,
) {
    for (tc, preview) in tool_calls.zip(previews) {
        ctx.sink.emit(EngineEvent::ToolCallStart {
            id: tc.id.clone(),
            name: tc.function_name.clone(),
            args: serde_json::from_str(&tc.arguments).unwrap_or_default(),
            is_sub_agent: false,
            preview,
        });
    }
}

/// Run multiple tool calls concurrently and store results.
pub(crate) async fn execute_tools_parallel(
    tool_calls: &[ToolCall],
    tx: ToolExecutionContext<'_>,
) -> Result<()> {
    let ctx = tx.turn;
    let count = tool_calls.len();
    ctx.sink.emit(EngineEvent::Info {
        message: format!("Running {count} tools in parallel..."),
    });

    let previews = previews_of(
        tool_calls.iter(),
        ctx.project_root,
        ctx.tools.notes_vault().as_deref(),
    )
    .await;
    announce(tool_calls.iter(), previews, ctx);

    // Launch all tool calls concurrently
    let futures: Vec<_> = tool_calls
        .iter()
        .map(|tc| {
            // #1022 B14: validate before executing. The sequential arm
            // does this *before* approval; here every tool is already
            // AutoApproved (see `can_parallelize`) so validate-then-execute
            // is the right order.
            validate_then_execute_one_tool(tc, tx)
        })
        .collect();
    let names = tool_calls.iter().map(|tc| tc.function_name.as_str());
    let Some(results) = join_unless_cancelled(names, futures, &ctx.cancel).await else {
        return record_stopped_calls(tool_calls, ctx).await;
    };

    // Each ends in the order the model gave them.
    for (i, (_, result, success, full_output, images, ran)) in results.into_iter().enumerate() {
        record_tool_result(
            &tool_calls[i],
            &result,
            success,
            full_output.as_deref(),
            &images,
            ran,
            ctx,
        )
        .await?;
    }
    Ok(())
}

/// Split a mixed batch: run parallelizable tools concurrently, then
/// execute remaining tools sequentially.
///
/// This is the key optimization for mixed batches like
/// `[InvokeAgent, InvokeAgent, Write]` — the two sub-agents run in
/// parallel while the Write waits for confirmation.
pub(crate) async fn execute_tools_split_batch(
    tool_calls: &[ToolCall],
    tx: ToolExecutionContext<'_>,
    cmd_rx: &mut CommandInbox<'_>,
) -> Result<()> {
    let ctx = tx.turn;
    // Partition into parallelizable vs sequential
    let vault = ctx.tools.notes_vault();
    let (parallel, sequential): (Vec<_>, Vec<_>) = tool_calls.iter().partition(|tc| {
        let args: serde_json::Value = serde_json::from_str(&tc.arguments).unwrap_or_default();
        matches!(
            trust::check_tool_with_vault(
                &tc.function_name,
                &args,
                ctx.mode,
                Some(ctx.project_root),
                vault.as_deref(),
            ),
            ToolApproval::AutoApprove
        )
    });

    // Run parallelizable tools concurrently (if more than one)
    if parallel.len() > 1 {
        ctx.sink.emit(EngineEvent::Info {
            message: format!("Running {} tools in parallel...", parallel.len()),
        });

        let previews =
            previews_of(parallel.iter().copied(), ctx.project_root, vault.as_deref()).await;
        announce(parallel.iter().copied(), previews, ctx);
        let futures: Vec<_> = parallel
            .iter()
            .map(|tc| {
                // #1022 B14: validate before executing. Same reasoning
                // as `execute_tools_parallel` — every tool here is
                // already AutoApproved.
                validate_then_execute_one_tool(tc, tx)
            })
            .collect();
        let names = parallel.iter().map(|tc| tc.function_name.as_str());
        let Some(results) = join_unless_cancelled(names, futures, &ctx.cancel).await else {
            return record_stopped_calls(tool_calls, ctx).await;
        };

        for (j, (_, result, success, full_output, images, ran)) in results.into_iter().enumerate() {
            record_tool_result(
                parallel[j],
                &result,
                success,
                full_output.as_deref(),
                &images,
                ran,
                ctx,
            )
            .await?;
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
                ctx.session_id,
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

/// End a call that started but never ran: the client hears how it ended,
/// and the model reads `text` as its result.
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
            ctx.session_id,
            &Role::Tool,
            Some(text),
            None,
            Some(&tc.id),
            None,
        )
        .await?;
    Ok(())
}

/// The turn stopped while `tool_calls[0]`, already started, waited or ran:
/// end it as cancelled and answer the rest.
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
    async fn start(tc: &'a ToolCall, ctx: &'a TurnContext<'b>) -> Self {
        let parsed_args: serde_json::Value =
            serde_json::from_str(&tc.arguments).unwrap_or_default();
        // What an edit will change, worked out once before it runs: the
        // client is told from the start, as Codex's `fileChange` item is,
        // and an approval or a block shows the same.
        let vault = ctx.tools.notes_vault();
        let diff_preview = preview::compute_in(
            &tc.function_name,
            &parsed_args,
            ctx.project_root,
            vault.as_deref(),
        )
        .await;

        ctx.sink.emit(EngineEvent::ToolCallStart {
            id: tc.id.clone(),
            name: tc.function_name.clone(),
            args: parsed_args.clone(),
            is_sub_agent: false,
            preview: diff_preview.clone(),
        });
        Self {
            tc,
            args: parsed_args,
            preview: diff_preview,
            vault,
            ctx,
        }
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
        // background agent's session may have switched to a stricter one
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
            ctx.sink.emit(EngineEvent::Warn {
                message: "Interrupted".into(),
            });
            return record_stopped_calls(&tool_calls[i..], ctx).await;
        }

        let call = Call::start(tc, ctx).await;
        let asked = match admit_call(&call, mode, tx.caller_spawner, cmd_rx).await? {
            ControlFlow::Continue(asked) => asked,
            ControlFlow::Break(Exit::Skip) => continue,
            ControlFlow::Break(Exit::Stopped) => {
                return record_stopped_after_start(&tool_calls[i..], ctx).await;
            }
        };

        // A background agent's session may have switched to a stricter mode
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
        if !execute_and_record(tc, tx, ctx).await? {
            return record_stopped_after_start(&tool_calls[i..], ctx).await;
        }
    }
    Ok(())
}

/// Let a call through before it runs: AskUser answered, the call validated,
/// and approved by the mode, the session's allows or the person. Continues
/// with whether the call asked.
async fn admit_call(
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
        session_allows,
        ..
    } = **ctx;
    if let ControlFlow::Break(exit) = answer_ask_user(call, cmd_rx).await? {
        return Ok(ControlFlow::Break(exit));
    }
    if let ControlFlow::Break(exit) = validate_call(call).await? {
        return Ok(ControlFlow::Break(exit));
    }

    let mut approval = approval_in_mode(call, mode, caller_spawner);
    // A `kill` of Koda's own processes inside a longer command can't work
    // in the sandbox, approved or not: say how instead of asking.
    if mode != TrustMode::Plan
        && tc.function_name == "Bash"
        && let Some(hint) = tools::shell::own_kill_in_longer_command(
            parsed_args,
            &tools.bg_registry,
            caller_spawner,
        )
    {
        record_tool_result(tc, &hint, false, None, &[], Ran::default(), ctx).await?;
        return Ok(ControlFlow::Break(Exit::Skip));
    }

    // A yes "for this session" covers the same command or file again.
    let effect = (approval == ToolApproval::NeedsConfirmation).then(|| {
        crate::trust::resolve_tool_effect_with_registry(&tc.function_name, parsed_args, tools)
    });
    let session_key = effect.and_then(|effect| {
        trust::session_allow_key(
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
        session_allows.covers(
            &tc.function_name,
            parsed_args,
            effect,
            project_root,
            vault.as_deref(),
        )
    }) {
        approval = ToolApproval::AutoApprove;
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
            if let ControlFlow::Break(exit) =
                confirm_call(call, effect, session_key, cmd_rx).await?
            {
                return Ok(ControlFlow::Break(exit));
            }
        }
    }
    Ok(ControlFlow::Continue(asked))
}

/// AskUser: pause inference, show question in TUI, wait for typed answer.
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
            Some(text) if !text.trim().is_empty() => text,
            Some(_) => tools::ask_user::NO_ANSWER.into(),
            None => return Ok(ControlFlow::Break(Exit::Stopped)),
        };
        record_tool_result(tc, &result, true, None, &[], Ran::default(), ctx).await?;
        return Ok(ControlFlow::Break(Exit::Skip));
    }
    Ok(ControlFlow::Continue(()))
}

/// Pre-flight validation: catch errors before bothering the user
/// with an approval prompt that will inevitably fail.
async fn validate_call(call: &Call<'_, '_>) -> Result<ControlFlow<Exit>> {
    let Call {
        tc,
        args: parsed_args,
        ctx,
        ..
    } = call;
    if let Some(error) = tools::validate::validate_with_registry(
        ctx.tools,
        &tc.function_name,
        parsed_args,
        ctx.project_root,
    )
    .await
    {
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

/// What `mode` makes of a call, before any yes from the session or the person.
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
    // Stopping a background process Koda started is a local mutation,
    // not the destructive `kill` it reads as: Auto doesn't ask.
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
    session_key: Option<String>,
    cmd_rx: &mut CommandInbox<'_>,
) -> Result<ControlFlow<Exit>> {
    let decision = match ask_decision(call, effect, session_key.is_some(), cmd_rx).await? {
        ControlFlow::Continue(decision) => decision,
        ControlFlow::Break(exit) => return Ok(ControlFlow::Break(exit)),
    };
    let tc = call.tc;
    let ctx = call.ctx;
    match decision {
        Some(ApprovalDecision::Approve) => {}
        Some(ApprovalDecision::ApproveForSession) => {
            if let Some(key) = session_key {
                ctx.session_allows.insert(key);
            }
        }
        Some(ApprovalDecision::Reject) => {
            record_unrun_call(tc, "User rejected this action.", ToolOutcome::Declined, ctx).await?;
            return Ok(ControlFlow::Break(Exit::Skip));
        }
        Some(ApprovalDecision::RejectWithFeedback { feedback }) => {
            let result = format!("User rejected this action with feedback: {feedback}");
            record_unrun_call(tc, &result, ToolOutcome::Declined, ctx).await?;
            return Ok(ControlFlow::Break(Exit::Skip));
        }
        Some(ApprovalDecision::RejectAuto { reason }) => {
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
    let detail = tools::describe_action(&tc.function_name, parsed_args);
    let command = tools::approval_command(&tc.function_name, parsed_args, project_root);
    let grant_root = trust::grant_root(
        &tc.function_name,
        parsed_args,
        project_root,
        vault.as_deref(),
    );

    // A sub-agent's session asks in the main session, naming the
    // agent, as Claude Code and Codex do; any other asks its
    // client.
    let decision = if let Some(agent) = tools.asking_agent() {
        use crate::approval_flow::AgentAnswer;
        let request = crate::approval_flow::AgentApproval {
            agent_name: agent.name.clone(),
            agent_id: agent.id.clone(),
            session_id: agent.session_id.clone(),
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
            diff_preview.clone(),
            effect,
            allow_for_session,
            grant_root,
        )
        .await
    };
    Ok(ControlFlow::Continue(decision))
}

/// The stricter mode a background agent's session switched to while the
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

/// Run an admitted call and answer it. `false` when the turn stopped while
/// it ran.
async fn execute_and_record(
    tc: &ToolCall,
    tx: ToolExecutionContext<'_>,
    ctx: &TurnContext<'_>,
) -> Result<bool> {
    let (_, result, success, full_output, images, ran) = if stops_on_cancel(&tc.function_name) {
        match crate::inference_helpers::finish_unless_cancelled(
            execute_one_tool(tc, tx),
            &ctx.cancel,
        )
        .await
        {
            Some(outcome) => outcome,
            None => return Ok(false),
        }
    } else {
        execute_one_tool(tc, tx).await
    };
    record_tool_result(
        tc,
        &result,
        success,
        full_output.as_deref(),
        &images,
        ran,
        ctx,
    )
    .await?;
    Ok(true)
}

/// Wait for a parallel batch. When every call in it is one a cancel may
/// drop ([`stops_on_cancel`]), a cancel drops the batch and returns `None`,
/// unless the batch has finished; a batch with an edit or a sub-agent in it
/// runs to the end.
async fn join_unless_cancelled<'n, F: std::future::Future>(
    mut names: impl Iterator<Item = &'n str>,
    futures: Vec<F>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Option<Vec<F::Output>> {
    let all = futures_util::future::join_all(futures);
    if !names.all(stops_on_cancel) {
        return Some(all.await);
    }
    crate::inference_helpers::finish_unless_cancelled(all, cancel).await
}

/// Tools a cancel may drop mid-call: they only read, or run a command whose
/// whole process group dies with the call (Bash holds a `ProcessGroup`).
/// Without this a running command held the turn until the engine gave up on
/// it after `CANCEL_GRACE` and reported the turn as failed. File edits and
/// sub-agents are left to finish: an edit is quick, and dropping one halfway
/// could leave a file half written.
fn stops_on_cancel(tool: &str) -> bool {
    matches!(
        tool,
        "Bash"
            | "WebFetch"
            | "WebSearch"
            | "Grep"
            | "Glob"
            | "List"
            | "Read"
            | "SearchSessions"
            | "ReadSession"
    )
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
            session_id: None,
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

    #[test]
    fn test_can_parallelize_read_only() {
        let calls = vec![make_tool_call("Read"), make_tool_call("Grep")];
        assert!(can_parallelize(
            &calls,
            TrustMode::Auto,
            Path::new("/test/project"),
            None,
        ));
    }

    /// A write runs in the sandbox without asking in Auto, so it joins a
    /// parallel batch; in Plan it's refused, and the batch runs in order.
    #[test]
    fn a_write_parallelizes_in_auto_but_not_in_plan() {
        let calls = vec![make_tool_call("Read"), make_tool_call("Write")];
        let root = Path::new("/test/project");
        assert!(can_parallelize(&calls, TrustMode::Auto, root, None));
        assert!(!can_parallelize(&calls, TrustMode::Plan, root, None));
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
        assert!(!can_parallelize(
            &calls,
            TrustMode::Auto,
            Path::new("/test/project"),
            None,
        ));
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
        assert!(can_parallelize(
            &calls,
            TrustMode::Auto,
            Path::new("/test/project"),
            None
        ));
    }

    /// In Auto a command that changes files runs in the sandbox without a
    /// question, so it runs in parallel too, as in Codex. One asking to leave
    /// the sandbox asks, and the batch runs in order.
    #[test]
    fn a_command_leaving_the_sandbox_keeps_the_batch_in_order() {
        let root = Path::new("/test/project");
        let calls = vec![bash("git status"), bash("touch new.txt")];
        assert!(can_parallelize(&calls, TrustMode::Auto, root, None));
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
        assert!(!can_parallelize(&calls, TrustMode::Auto, root, None));
    }

    #[test]
    fn test_can_parallelize_agents() {
        let calls = vec![make_tool_call("InvokeAgent"), make_tool_call("InvokeAgent")];
        assert!(can_parallelize(
            &calls,
            TrustMode::Auto,
            Path::new("/test/project"),
            None,
        ));
    }

    #[test]
    fn test_cannot_parallelize_same_file_edits() {
        let calls = vec![
            ToolCall {
                id: "t1".to_string(),
                function_name: "Edit".to_string(),
                arguments: r#"{"file_path": "src/main.rs"}"#.to_string(),
                thought_signature: None,
            },
            ToolCall {
                id: "t2".to_string(),
                function_name: "Edit".to_string(),
                arguments: r#"{"file_path": "src/main.rs"}"#.to_string(),
                thought_signature: None,
            },
        ];
        assert!(!can_parallelize(
            &calls,
            TrustMode::Auto, // Auto mode would normally allow parallelization
            Path::new("/test/project"),
            None,
        ));
    }

    #[test]
    fn test_can_parallelize_different_file_edits() {
        let calls = vec![
            ToolCall {
                id: "t1".to_string(),
                function_name: "Edit".to_string(),
                arguments: r#"{"file_path": "src/main.rs"}"#.to_string(),
                thought_signature: None,
            },
            ToolCall {
                id: "t2".to_string(),
                function_name: "Edit".to_string(),
                arguments: r#"{"file_path": "src/lib.rs"}"#.to_string(),
                thought_signature: None,
            },
        ];
        assert!(can_parallelize(
            &calls,
            TrustMode::Auto,
            Path::new("/test/project"),
            None,
        ));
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

    #[test]
    fn test_mixed_batch_not_fully_parallelizable_in_plan() {
        let calls = vec![make_tool_call("InvokeAgent"), make_tool_call("Write")];
        assert!(!can_parallelize(
            &calls,
            TrustMode::Plan,
            Path::new("/test/project"),
            None,
        ));
    }

    #[test]
    fn test_mixed_batch_fully_parallelizable_in_auto() {
        let calls = vec![make_tool_call("InvokeAgent"), make_tool_call("Write")];
        assert!(can_parallelize(
            &calls,
            TrustMode::Auto,
            Path::new("/test/project"),
            None,
        ));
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
