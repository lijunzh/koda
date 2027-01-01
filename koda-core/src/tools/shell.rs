//! Shell command execution tool (Bash).
//!
//! Runs commands as child processes, each call waiting for one a limited time.
//! Output line cap is set by `OutputCaps` (context-scaled).
//!
//! ## Parameters
//!
//! - **`command`** (required) — The shell command to execute
//! - **`timeout`** (optional, default 120, at most 600) — Seconds the call
//!   waits; a command still running then moves to the background
//! - **`background`** (optional, default false) — Run in background, return PID
//!
//! ## Background mode
//!
//! When `background: true` the command is spawned detached and control returns
//! immediately with the PID. Use for dev servers, file watchers, and other
//! long-running processes. Background processes are tracked in `BgRegistry`.
//! Their stdout and stderr are kept in memory, as Codex's unified exec keeps
//! them, and the model reads them with `WriteStdin` and no chars, as Codex's
//! `write_stdin` polls a session. There is no log file: one in a folder the
//! sandbox can write could be swapped for a link to a file of Koda's.
//!
//! A foreground command that reaches its timeout isn't killed: it moves to the
//! background and goes on there, as in Claude Code (`move_to_background`).
//!
//! ## Safety
//!
//! - Commands are classified by `bash_safety::classify_bash_command`
//! - Destructive commands (`rm -rf`, `git push --force`) always need confirmation
//! - Paths aren't checked: the kernel sandbox decides what a command can write
//! - Output is capped to prevent context overflow: the model sees stderr and
//!   stdout within a ~10,000-token budget, keeping the head and the tail with
//!   the omitted lines marked in the middle (the full output is stored)
//!
//! What the model is told about it, searching with `grep` and `find` included, is
//! in the tool's description below.

use crate::engine::{EngineEvent, EngineSink};
use crate::providers::ToolDefinition;
use crate::tools::bg_output::BgOutput;
use crate::tools::bg_process::{BgRegistry, MAX_BACKGROUND_LIMIT, STOP_WAIT, ends_a_command};
use crate::tools::terminal::Terminal;
use anyhow::Result;
use koda_sandbox::disk_guard::{DiskFilled, DiskWatch};
use koda_sandbox::process_group::{self, ProcessGroup};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt as _, BufReader};

/// Claude Code's defaults: two minutes, and at most ten for a foreground command.
const DEFAULT_TIMEOUT_SECS: u64 = 120;
/// Hard ceiling to prevent LLM-controlled DoS via huge timeout values.
const MAX_TIMEOUT_SECS: u64 = 600;
/// Token budget for the model-facing summary (stderr + stdout together).
/// Matches Codex's `DEFAULT_MAX_OUTPUT_TOKENS`: roomy enough that ordinary
/// command output arrives whole, small enough that one noisy command can't
/// flood the context window.
const SUMMARY_MAX_TOKENS: usize = 10_000;
/// Rough bytes per token, the same approximation Codex uses.
const BYTES_PER_TOKEN: usize = 4;
const SUMMARY_MAX_BYTES: usize = SUMMARY_MAX_TOKENS * BYTES_PER_TOKEN;
/// Hard memory ceiling for line collection. Pathological commands (`yes`,
/// `cat /dev/urandom | base64`) can produce gigabytes within the timeout.
/// Once this byte threshold is reached, lines are still streamed to the TUI
/// but no longer collected into the in-memory Vec. The DB cap
/// (`MAX_FULL_OUTPUT_BYTES`) handles what actually gets persisted.
const MAX_COLLECT_BYTES: usize = 10 * 1024 * 1024; // 10 MB

/// Result of a shell command with both a model-facing summary and full output.
#[derive(Debug, Clone)]
pub struct ShellOutput {
    /// Compact summary for the model's context window.
    pub summary: String,
    /// Full untruncated output for DB storage / RecallContext retrieval.
    /// `None` for background commands (no output to capture).
    pub full_output: Option<String>,
    /// The command exited zero, or runs in the background.
    pub success: bool,
    /// The command's exit code, once it has exited: `None` in the
    /// background, moved there by its timeout included.
    pub exit_code: Option<i32>,
}

/// What the Bash description says about localhost. With a kernel sandbox a
/// command may reach the servers Koda's own background commands run
/// (`BgRegistry::loopback`) and no other localhost port.
const LOCALHOST: (&str, &str, &str) = if cfg!(any(target_os = "macos", target_os = "linux")) {
    (
        "; start a server this way so later commands can connect to it on localhost",
        ", plus the localhost ports of servers Koda runs in the background",
        "other localhost ports",
    )
} else {
    ("", "", "localhost")
};

/// How to find a process from inside macOS's sandbox. It won't run a setuid
/// program, as `ps` and `top` are ("Operation not permitted"), and `pgrep`
/// and `pkill` ask a system service the profile doesn't allow,
/// `com.apple.sysmond` ("Cannot get process list"). `lsof` asks the kernel,
/// and sees what it sees outside: the user's own processes, without a word
/// about others'. Its `-c` takes a regex because a plain name is
/// case-sensitive: `python` misses Homebrew's `Python`. Linux's sandbox
/// runs `ps`, but for one in a container that masks `/proc`.
const FIND_PROCESSES: &str = if cfg!(target_os = "macos") {
    " diskutil, docker and orb can't reach what they need in the sandbox, and can hang \
     there: ask to run them outside at once. \
     ps, top, pgrep and pkill can't run in it; lsof can, but it leaves out \
     other users' processes, such as root's: \
     lsof -nP -iTCP:PORT -sTCP:LISTEN shows which process has a port, and \
     lsof -a -c '/REGEX/i' -d cwd finds processes by program name and shows \
     their folders, not their arguments."
} else {
    ""
};

/// Return tool definitions for the LLM.
pub fn definitions() -> Vec<ToolDefinition> {
    vec![ToolDefinition {
        name: "Bash".to_string(),
        description: format!(
            "Execute a shell command. Use ONLY for builds, tests, git, \
            and commands without a dedicated tool. Never use for file ops \
            (use Read/Write/Edit/Grep/List instead). Suppress verbose output: \
            pipe to tail, use --quiet, avoid -v flags. \
            Output over ~10,000 tokens is shown as its first and last part with \
            a marker in the middle naming the omitted lines; narrow the command \
            (grep, sed -n 'A,Bp') to see them. \
            Set background=true for long-running processes (dev servers, watchers) \
            — returns immediately with the PID; read its output with WriteStdin{bg_localhost}. \
            Run a command whose result you need, such as tests, in the foreground \
            with a longer timeout instead. \
            Waiting for something that runs elsewhere, such as a pull request's CI \
            checks, goes in the background too, and you are told when it ends: first tell \
            the user what is already done, such as the pull request's link. \
            Set tty=true for a program that waits for typed input (a REPL, a debugger, \
            a confirmation prompt): it runs in the background with a terminal, and \
            WriteStdin types into it. \
            Commands run in a sandbox: they write only inside the project (but not its \
            .git, which is read-only, so a git command that changes the repository, such \
            as add, commit or checkout, has to leave the sandbox), /tmp and $TMPDIR, not \
            package caches in the home folder (a build that downloads dependencies has to \
            leave the sandbox), \
            can't change ~/.ssh or other credential folders, and reach \
            the network only through a proxy, over HTTPS, to hosts the user has \
            allowed{own_ports}; when a command reaches for another host, \
            the user is asked whether to allow it where someone can answer, so just run \
            the command. Plain http:// to another machine, ssh, git over SSH, the local \
            network and {other_localhost} are unreachable.{find_processes} The instructions say what to \
            do when a command fails because of the sandbox.",
            bg_localhost = LOCALHOST.0,
            own_ports = LOCALHOST.1,
            other_localhost = LOCALHOST.2,
            find_processes = FIND_PROCESSES,
        ),
        parameters: json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "The shell command to execute"
                },
                "timeout": {
                    "type": "integer",
                    "description": "Timeout in seconds (default: 120, max: 600). A command still running then moves to the background and goes on there. One that needs longer than the max belongs in the background from the start. With background=true it's ignored, except in a thread with a time limit for background commands (`koda exec`), where it sets how long the command may run (max: 7200)."
                },
                "background": {
                    "type": "boolean",
                    "description": "Run in background and return immediately with PID (default: false). \
                        Use for dev servers, file watchers, and other long-running processes. \
                        Its stdout and stderr are kept for WriteStdin with no chars to read."
                },
                "tty": {
                    "type": "boolean",
                    "description": "Run in the background with a terminal, for a program that waits \
                        for typed input: a REPL, a debugger, a prompt that asks to confirm (default: \
                        false). Implies background=true. Returns the PID and the first second of \
                        output; type into it and read what follows with WriteStdin."
                },
                "description": {
                    "type": "string",
                    "description": "What the command does, in a few words in active voice, e.g. \
                        \"Run the test suite\". Koda's desktop app shows the command by it while \
                        it runs, in the background too."
                },
                "outside_sandbox": {
                    "type": "boolean",
                    "description": "Run this one command outside the sandbox (default: false). \
                        The user must approve it, every time and in every mode. Only for what \
                        the sandbox blocks: run everything else in calls of its own, inside, \
                        without asking."
                },
                "question": {
                    "type": "string",
                    "description": "With outside_sandbox: the one short question the user \
                        answers, in plain words and without command names, e.g. \"Push the \
                        commit to GitHub?\". Name a delete or sudo."
                },
                "reason": {
                    "type": "string",
                    "description": "With outside_sandbox: in one sentence, why it is needed \
                        and has to leave the sandbox, shown under the question, e.g. \"The \
                        push goes over SSH, which the sandbox blocks\"."
                },
                "prefix_rule": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "With outside_sandbox: the words a command starts with that \
                        the user may allow for the rest of the thread, e.g. [\"git\", \
                        \"commit\"]. For plain commands, also joined with &&, ||, ; or | \
                        (then the words one of them starts with), without redirects, \
                        heredocs, wildcards or $; too broad a prefix, such as [\"git\"] \
                        or [\"bash\"], isn't offered."
                }
            },
            "required": ["command"]
        }),
    }]
}

/// Execute a shell command, with output capping and optional streaming, and
/// wait for it as long as its timeout: past that it goes on in the background.
///
/// When `sink` is provided, each line of stdout/stderr is emitted as a
/// `ToolOutputLine` event as it arrives — giving the TUI a live terminal feel.
/// The full output is still collected and returned as the tool result.
///
/// When `args["background"]` is `true`, the process is spawned detached and
/// this function returns immediately with the PID.  The `BgRegistry` tracks
/// the child so it is cleaned up (SIGTERM) when the thread ends.
//
// 9 args is over clippy's default 7 — every one is load-bearing context
// (project root, args, output cap, bg registry, streaming sink, trust
// mode, two proxy ports). Bundling into a struct just to placate a lint
// would obscure the call sites; the named-keyword feel comes for free
// from Rust's positional-with-types discipline.
#[allow(clippy::too_many_arguments)]
pub async fn run_shell_command(
    project_root: &Path,
    args: &Value,
    max_lines: usize,
    bg: &BgRegistry,
    sink: Option<(&dyn EngineSink, &str)>,
    trust: &crate::trust::TrustMode,
    policy: &koda_sandbox::SandboxPolicy,
    proxy_port: Option<u16>,
    socks5_port: Option<u16>,
    // Phase E of #996: who invoked this Bash call? Threaded down to
    // `spawn_background` so the bg-process registry entry is tagged
    // with the right `spawner`. Without this, a sub-agent that calls
    // `Bash{background:true}` and later tries to `CancelTask` its
    // own process gets `Forbidden` because the entry is tagged with
    // `None` while the caller is `Some(my_invocation_id)`.
    //
    // Top-level callers pass `None` and the entry is also tagged
    // with `None` — the existing top-level happy path is preserved.
    caller_spawner: Option<u32>,
    // Search through the shell ([`crate::shell_search`]): the process runs
    // the command behind Claude Code's `grep` and `find`, while every
    // message names the model's own command.
    shell_search: bool,
    // Questions about a host open for this command
    // ([`ToolExecCtx::asking`]): its time stands still meanwhile.
    asking: Option<tokio::sync::watch::Receiver<usize>>,
) -> Result<ShellOutput> {
    let command = args["command"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing 'command' argument"))?;
    let spawned = if shell_search {
        std::borrow::Cow::Owned(crate::shell_search::wrap(command))
    } else {
        std::borrow::Cow::Borrowed(command)
    };
    let tty = args["tty"].as_bool().unwrap_or(false);
    let background = tty || args["background"].as_bool().unwrap_or(false);
    let outside_sandbox = wants_outside_sandbox(args);
    if tty && outside_sandbox {
        // Typing into it would run anything outside the sandbox, on an
        // approval given for one command.
        anyhow::bail!(
            "tty and outside_sandbox can't be used together: a terminal outside the \
             sandbox would let typed input do what the approval didn't cover"
        );
    }

    tracing::info!(
        "Running shell command (background={background}, outside_sandbox={outside_sandbox}): [{} chars]",
        command.len()
    );

    if background {
        let (mut msg, pid, terminal) = spawn_background(
            project_root,
            command,
            &spawned,
            tty,
            bg,
            trust,
            policy,
            if outside_sandbox {
                Egress::Unsandboxed
            } else {
                background_egress(bg, proxy_port, socks5_port).await
            },
            caller_spawner,
        )?;
        if let Some(description) = background_description(args) {
            bg.set_description(pid, description);
        }
        note_background_limit(bg, pid, args["timeout"].as_u64(), caller_spawner, &mut msg);
        if let Some(output) = terminal {
            let output = output.read(FIRST_OUTPUT_WAIT).await;
            let status = settled_status(bg, pid, output.closed).await;
            msg.push_str(&terminal_report(&output, status, None));
        }
        return Ok(ShellOutput {
            summary: msg,
            full_output: None,
            success: true,
            exit_code: None,
        });
    }

    // A `kill` of background processes this caller started is Koda's to do:
    // the sandbox can't signal a process an earlier Bash call started.
    if !outside_sandbox
        && let Some(kill) = kill_command(command)
        && let Some(done) = signal_own_background(bg, &kill, caller_spawner).await
    {
        return Ok(done);
    }

    let timeout_secs = foreground_timeout_secs(args, policy);

    let egress = if outside_sandbox {
        Egress::Unsandboxed
    } else {
        Egress::Sandboxed {
            proxy_port,
            socks5_port,
            loopback: bg.loopback().await,
        }
    };
    let mut child = spawn_foreground(command, &spawned, project_root, trust, policy, egress)?;
    // Nothing here listens for a cancel, so a turn that's given up on drops
    // this call. The command mustn't carry on with nobody watching it.
    let mut group = ProcessGroup::of(&child);
    let disk = bg.disk_guard().watch(
        group.leader().unwrap_or_default(),
        writable_folders(project_root, policy, outside_sandbox),
    );

    let started = std::time::Instant::now();
    let mut streams = Streams::of(&mut child, max_lines);
    let time_up = time_up(std::time::Duration::from_secs(timeout_secs), asking);
    let result = read_until_exit(&mut child, &mut streams, sink, time_up).await;

    match result {
        Ok(Some(status)) => {
            let mut captured = streams.captured();
            let (left_running, filled) =
                adopt_left_running(&mut group, bg, command, caller_spawner, disk).await;
            let exit_code = status.code().unwrap_or(-1);

            if let Some(filled) = filled {
                say_why(&filled.to_string(), &mut captured, sink);
            } else {
                annotate_sandbox_denials(outside_sandbox, exit_code, &mut captured, sink);
                hint_at_closed_folders(exit_code, policy, &mut captured);
            }
            Ok(foreground_output(
                exit_code,
                &captured,
                left_running.map(|group| left_running_note(group, caller_spawner)),
                policy,
            ))
        }
        Err(e) => Err(e),
        Ok(None) => Ok(move_to_background(
            child,
            group,
            streams,
            bg,
            disk,
            Moved {
                command,
                args,
                timeout_secs,
                caller_spawner,
                ran: started.elapsed(),
            },
            policy,
        )),
    }
}

/// Where a command can write, and so which disks it can fill.
fn writable_folders(
    project_root: &Path,
    policy: &koda_sandbox::SandboxPolicy,
    outside_sandbox: bool,
) -> std::collections::BTreeSet<std::path::PathBuf> {
    let open = policy.fs.allow_write.iter().map(|p| p.as_path().into());
    let home = std::env::var_os("HOME").filter(|_| outside_sandbox);
    [project_root.into(), "/tmp".into(), std::env::temp_dir()]
        .into_iter()
        .chain(open)
        .chain(home.map(Into::into))
        .collect()
}

/// Say why Koda stopped the command, to the user as it happens and to the
/// model in the result.
fn say_why(why: &str, captured: &mut Captured, sink: Option<(&dyn EngineSink, &str)>) {
    if let Some((sink, id)) = sink {
        sink.emit(EngineEvent::ToolOutputLine {
            id: id.to_string(),
            line: why.to_string(),
            is_stderr: true,
        });
    }
    captured.stderr.push(why);
}

/// Surface kernel-sandbox denials to the model, in the stderr it will see.
fn annotate_sandbox_denials(
    outside_sandbox: bool,
    exit_code: i32,
    captured: &mut Captured,
    sink: Option<(&dyn EngineSink, &str)>,
) {
    // A command run outside the sandbox can't hit a sandbox denial;
    // an "Operation not permitted" there is the OS's own. Nor can one
    // run where no sandbox backend exists (every command asks, and
    // runs unsandboxed).
    if !outside_sandbox && crate::sandbox::is_available() {
        // Whoever can approve: a sub-agent asks in the main thread,
        // as Codex's child inherits its approval policy; a run whose
        // client answers approvals itself (headless) can't. With no
        // sink to ask (tests), keep the usual hint.
        let approvable = sink.is_none_or(|(sink, _)| sink.can_ask());
        hint_at_refusal(exit_code, captured, approvable);
    }
}

/// Tell the model that it may have met a closed folder, or it would ask to
/// leave the sandbox, which opens none.
fn hint_at_closed_folders(
    exit_code: i32,
    policy: &koda_sandbox::SandboxPolicy,
    captured: &mut Captured,
) {
    if exit_code == 0 || policy.fs.deny_read.is_empty() {
        return;
    }
    let output = [&captured.stdout.lines[..], &captured.stderr.lines[..]]
        .concat()
        .join("\n");
    if !koda_sandbox::monitor::refused_lines(&output).is_empty() {
        captured.stderr.push(crate::closed_folders::COMMAND_HINT);
    }
}

/// The call whose command reached its timeout.
struct Moved<'a> {
    command: &'a str,
    args: &'a Value,
    timeout_secs: u64,
    caller_spawner: Option<u32>,
    /// How long it ran, its waits for the user included.
    ran: std::time::Duration,
}

/// Leave a command that reached its timeout running in the background, as
/// Claude Code does, and say so: killing it would throw away what it had done.
/// From here on it is a background command like any other. The model is told
/// when it exits, and `koda exec` and a goal wait for it. The result has what
/// it printed so far, and `WriteStdin` reads what comes after.
///
/// On Linux later commands can't connect to a server it runs, as they can to
/// one started with `background`: its network namespace has no socket to
/// reach it by ([`loopback_socket`]).
fn move_to_background(
    child: tokio::process::Child,
    mut group: ProcessGroup,
    mut streams: Streams,
    bg: &BgRegistry,
    disk: DiskWatch,
    call: Moved<'_>,
    policy: &koda_sandbox::SandboxPolicy,
) -> ShellOutput {
    let captured = streams.captured();
    let output = streams.drain();
    // It hasn't been reaped, so the group is still ours and has its leader.
    let pid = group.leader().unwrap_or_default();
    bg.insert_moved(
        pid,
        call.command.to_string(),
        child,
        call.caller_spawner,
        call.ran,
        output,
    );
    bg.set_disk_watch(pid, disk);
    // Only now: until the registry has it, a dropped call takes it along.
    group.release();
    if let Some(description) = background_description(call.args) {
        bg.set_description(pid, description);
    }

    let asked = call.args["timeout"].as_u64();
    let mut msg = moved_message(call.timeout_secs, asked, pid, call.caller_spawner);
    if let Some(default) = bg.time_limit() {
        let limit = moved_limit(default, asked, call.timeout_secs);
        bg.set_limit(pid, limit);
        msg.push_str(&format!(
            "\nTime limit: {} from now, then Koda stops it{}.",
            duration_words(limit),
            told(call.caller_spawner)
        ));
    }
    let mut full = msg.clone();
    if captured.stdout.lines.is_empty() && captured.stderr.lines.is_empty() {
        msg.push_str("\n\nIt has printed no whole line so far.");
    } else {
        msg.push_str("\n\nIts output so far:");
        msg.push_str(&output_sections(&captured.stdout, &captured.stderr));
    }
    full.push_str(&full_sections(
        &captured.stdout.lines,
        &captured.stderr.lines,
    ));
    ShellOutput {
        summary: msg,
        full_output: Some(cap_full_output(full, max_full_output(policy))),
        success: true,
        exit_code: None,
    }
}

/// How long a command moved to the background may go on there, in a thread
/// with a time limit: `default`, or what is left of a longer timeout the
/// model asked for, as in Claude Code.
fn moved_limit(
    default: std::time::Duration,
    asked: Option<u64>,
    timeout_secs: u64,
) -> std::time::Duration {
    let left = asked.unwrap_or(0).saturating_sub(timeout_secs);
    default
        .max(std::time::Duration::from_secs(left))
        .min(MAX_BACKGROUND_LIMIT)
}

/// Ends once `limit` has passed, not counting the time a question is open
/// (`asking` is over 0): the command waits for the user then, and moving it
/// away from its question would leave nobody to answer for it. Codex pauses a
/// command's timeout for as long, too.
async fn time_up(limit: std::time::Duration, asking: Option<tokio::sync::watch::Receiver<usize>>) {
    let Some(mut asking) = asking else {
        return tokio::time::sleep(limit).await;
    };
    let mut left = limit;
    loop {
        // An error is the registration gone: nothing more is asked.
        let _ = asking.wait_for(|open| *open == 0).await;
        let from = tokio::time::Instant::now();
        tokio::select! {
            // A question that opens as the time runs out is asked.
            biased;
            Ok(_) = asking.wait_for(|open| *open > 0) => {}
            () = tokio::time::sleep(left) => return,
        }
        left = left.saturating_sub(from.elapsed());
    }
}

/// How long a call waits for a foreground command.
fn foreground_timeout_secs(args: &Value, policy: &koda_sandbox::SandboxPolicy) -> u64 {
    // Phase 5 PR-3 of #934: timeout precedence is
    //   1. explicit `timeout` arg (model-supplied per-call)
    //   2. `policy.limits.wall_time_secs` (per-agent default)
    //   3. `DEFAULT_TIMEOUT_SECS` legacy constant fallback
    // Hard ceiling `MAX_TIMEOUT_SECS` clamps all three — keeps the
    // DoS protection that the LLM can't widen its own deadline by
    // asking for a 1-hour run.
    args["timeout"]
        .as_u64()
        .or(policy.limits.wall_time_secs)
        .unwrap_or(DEFAULT_TIMEOUT_SECS)
        .min(MAX_TIMEOUT_SECS)
}

/// The egress of a background command: the proxy ports, and the loopback
/// socket it serves where there is one.
async fn background_egress(
    bg: &BgRegistry,
    proxy_port: Option<u16>,
    socks5_port: Option<u16>,
) -> Egress {
    let loopback = koda_sandbox::Loopback {
        serve: loopback_socket(proxy_port),
        ..bg.loopback().await
    };
    Egress::Sandboxed {
        proxy_port,
        socks5_port,
        loopback,
    }
}

/// Only the main thread's model is told when a command is stopped at its
/// limit; a sub-agent reads it with `WriteStdin`.
fn told(caller_spawner: Option<u32>) -> &'static str {
    match caller_spawner {
        None => " and tells you",
        Some(_) => "",
    }
}

/// Tell the model what limit a background command runs under: a time limit
/// when nobody attends the thread, or that its `timeout` was ignored.
fn note_background_limit(
    bg: &BgRegistry,
    pid: u32,
    asked: Option<u64>,
    caller_spawner: Option<u32>,
    msg: &mut String,
) {
    match bg.time_limit() {
        // Nobody attends the thread: the command gets a time limit, as
        // Claude Code's do in `claude -p`.
        Some(default) => {
            let limit = asked
                .map_or(default, std::time::Duration::from_secs)
                .min(MAX_BACKGROUND_LIMIT);
            bg.set_limit(pid, limit);
            msg.push_str(&format!(
                "\nTime limit: {}, then Koda stops it{}. Pass a longer \
                 `timeout` (in seconds, at most {}) with `background` if it needs more.",
                duration_words(limit),
                told(caller_spawner),
                duration_words(MAX_BACKGROUND_LIMIT),
            ));
        }
        _ if asked.is_some() => msg.push_str(
            "\nThe timeout was ignored: a background command runs until it \
             exits, is killed, or the thread ends.",
        ),
        _ => {}
    }
}

/// Spawn a foreground command with piped output in its own process group.
fn spawn_foreground(
    command: &str,
    spawned: &str,
    project_root: &Path,
    trust: &crate::trust::TrustMode,
    policy: &koda_sandbox::SandboxPolicy,
    egress: Egress,
) -> Result<tokio::process::Child> {
    // Spawn via sandbox wrapper (enforced for all trust modes).
    // Phase 5 PR-2 of #934: policy is now threaded in from the
    // ToolRegistry (set via [`ToolRegistry::with_sandbox_policy`] in
    // sub-agent dispatch; defaults to `strict_default()` for the main
    // agent). PR-3 will start populating the policy with non-default
    // values via [`crate::sandbox::policy_for_agent`].
    let mut cmd = command_for(command, spawned, project_root, trust, policy, egress)?;
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    process_group::isolate(&mut cmd);
    cmd.spawn()
        .map_err(|e| anyhow::anyhow!("Failed to execute command: {e}"))
}

/// What a foreground command wrote, as far as it was collected.
#[derive(Default)]
struct Captured {
    stdout: Printed,
    stderr: Printed,
}

/// What one stream printed: the lines that were kept, and how much there was.
#[derive(Default)]
struct Printed {
    lines: Vec<String>,
    /// Lines printed, kept or not.
    total: usize,
    /// Bytes printed, kept or not.
    bytes: usize,
    /// Lines left out of the middle.
    dropped: usize,
    /// Where in `lines` the marker for them stands.
    gap: Option<usize>,
}

impl Printed {
    /// Add a line of Koda's own.
    fn push(&mut self, line: &str) {
        self.total += 1;
        self.bytes += line.len() + 1;
        self.lines.push(line.to_string());
    }

    /// The number of the kept line `index` in what was printed, from 1.
    fn number(&self, index: usize) -> usize {
        match self.gap {
            Some(gap) if index > gap => (self.total + index + 1).saturating_sub(self.lines.len()),
            _ => index + 1,
        }
    }
}

impl From<Vec<String>> for Printed {
    /// Lines of which none is missing.
    fn from(lines: Vec<String>) -> Self {
        Self {
            total: lines.len(),
            bytes: lines_cost(&lines),
            lines,
            dropped: 0,
            gap: None,
        }
    }
}

/// Read the command's stdout and stderr until it exits: its status, or `None`
/// when it is still running once `time_up` ends.
async fn read_until_exit(
    child: &mut tokio::process::Child,
    streams: &mut Streams,
    sink: Option<(&dyn EngineSink, &str)>,
    time_up: impl std::future::Future<Output = ()>,
) -> Result<Option<std::process::ExitStatus>> {
    // Read stdout and stderr concurrently, streaming lines as they arrive.
    // One deadline for both: a command can close its output and keep running.
    // The call ends when the shell does, not when its pipes close: a process
    // it started with `&` may hold them open for as long as it runs (Codex
    // likewise returns from a command that's still going).
    let exit = tokio::select! {
        // An exit that is there as the time runs out counts.
        biased;
        read = async {
            tokio::select! {
                read = streams.read(sink) => {
                    read.map_err(|e| anyhow::anyhow!("Stream read error: {e}"))?;
                    child.wait().await.map_err(|e| anyhow::anyhow!("wait: {e}"))
                }
                status = child.wait() => status.map_err(|e| anyhow::anyhow!("wait: {e}")),
            }
        } => Some(read),
        // Outside tokio's budget for a task: a command that prints without end
        // spends it on every pass, and the timer would never be looked at.
        () = tokio::task::unconstrained(time_up) => None,
    };
    let status = match exit {
        Some(status) => status?,
        // One that exited as the time ran out has a result to give.
        None => match child.try_wait().map_err(|e| anyhow::anyhow!("wait: {e}"))? {
            Some(status) => status,
            None => return Ok(None),
        },
    };
    // Output still in the pipes arrives within the grace; past it, whatever
    // holds them open is left running.
    if let Ok(read) = tokio::time::timeout(PIPE_GRACE, streams.read(sink)).await {
        read.map_err(|e| anyhow::anyhow!("Stream read error: {e}"))?;
    }
    Ok(Some(status))
}

/// Processes the command left running in its group are Koda's now, as in
/// Codex: checked and stopped by Koda, reachable through the sandbox,
/// stopped when the thread ends. Returns the group's leader when one is, and
/// why Koda stopped the command, if it filled the disk until now.
async fn adopt_left_running(
    group: &mut ProcessGroup,
    bg: &BgRegistry,
    command: &str,
    caller_spawner: Option<u32>,
    disk: DiskWatch,
) -> (Option<u32>, Option<DiskFilled>) {
    // Ours until the registry has it: a stop during the wait drops this call,
    // and the group with it.
    let left_running = match group.leader() {
        Some(leader) if still_running_after(leader, EXIT_GRACE).await => Some(leader),
        _ => None,
    };
    // Also of a job that was stopped after the shell had exited.
    let filled = disk.filled();
    if filled.is_some() {
        // What is left is dying.
        group.kill();
        return (None, filled);
    }
    if let Some(leader) = left_running {
        bg.adopt(leader, command.to_string(), caller_spawner);
        bg.set_disk_watch(leader, disk);
    }
    group.release();
    (left_running, filled)
}

/// The result of a foreground command that ran to its exit.
fn foreground_output(
    exit_code: i32,
    captured: &Captured,
    left_running: Option<String>,
    policy: &koda_sandbox::SandboxPolicy,
) -> ShellOutput {
    let Captured { stdout, stderr } = captured;
    let mut summary = format_summary(exit_code, stdout, stderr);
    if let Some(note) = left_running {
        summary.push_str(&note);
    }
    // Phase 5 PR-8 of #934: thread the policy-supplied output cap
    // into format_full_output. `None` keeps the historical 2 MB
    // default so today's behavior is byte-identical until a
    // future PR populates `policy.limits.max_output_bytes`.
    let full = format_full_output(
        exit_code,
        &stdout.lines,
        &stderr.lines,
        max_full_output(policy),
    );

    ShellOutput {
        summary,
        full_output: Some(full),
        success: exit_code == 0,
        exit_code: Some(exit_code),
    }
}

/// The most of a command's output that is stored.
fn max_full_output(policy: &koda_sandbox::SandboxPolicy) -> usize {
    policy
        .limits
        .max_output_bytes
        .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
        .unwrap_or(DEFAULT_MAX_FULL_OUTPUT_BYTES)
}

/// How long a foreground call keeps reading after its shell has exited: output
/// still in the pipes comes within it, and whatever holds them open past it
/// was left running.
const PIPE_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// How long a group may take to empty after its shell exits before what's
/// left counts as left running: in `yes | head -1`, `yes` dies of SIGPIPE a
/// moment after the shell is done.
const EXIT_GRACE: std::time::Duration = std::time::Duration::from_millis(300);

/// Whether anything in the group `leader` led is still alive after `grace`,
/// checked every 50 ms so a group that empties sooner ends the wait.
async fn still_running_after(leader: u32, grace: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + grace;
    loop {
        if !koda_sandbox::process_group::group_alive(leader) {
            return false;
        }
        if std::time::Instant::now() >= deadline {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// What a foreground call says about the processes it left running. It names
/// the group, not the PIDs the command may have printed: on Linux those
/// count in the sandbox's own namespace and are nobody's outside it.
fn left_running_note(group: u32, caller_spawner: Option<u32>) -> String {
    // A sub-agent isn't told of any exit.
    let unless = match caller_spawner {
        None => ", unless it stops them because they fill the disk",
        Some(_) => "",
    };
    format!(
        "\n\nThe command left processes running (process group {group}). Koda now \
         tracks them as a background process: check it with Bash{{command: \"kill -0 {group}\"}} \
         and stop it with Bash{{command: \"kill {group}\"}}. Koda doesn't \
         wait for them or tell you when they exit{unless}, and they stop when the thread \
         ends. Next time, start long-running commands with background=true."
    )
}

/// What a call says of its command once its time ran out, first in Claude
/// Code's words. A `timeout` over [`MAX_TIMEOUT_SECS`] was cut to it, so the
/// model learns that. A sub-agent isn't told of an exit, and its commands
/// stop when it ends, so it waits for the command itself.
fn moved_message(
    timeout_secs: u64,
    asked: Option<u64>,
    pid: u32,
    caller_spawner: Option<u32>,
) -> String {
    let most = match asked {
        Some(asked) if asked > MAX_TIMEOUT_SECS => {
            format!(" (the most a foreground command gets; {asked}s was asked for)")
        }
        _ => String::new(),
    };
    let next = if caller_spawner.is_none() {
        "You'll be told when it exits, with its exit code and last lines: don't poll it to wait \
         for it. Until then it hasn't finished, whatever its output shows, so don't start it \
         again, or a step that needs its result."
            .to_string()
    } else {
        format!(
            "If you need its result, wait for it with WriteStdin{{pid: {pid}, yield_time_ms: \
             300000}}, again if need be, or without that tool look in on it with Bash{{command: \
             \"kill -0 {pid}\"}}: it is stopped when you finish. Don't start it again."
        )
    };
    let unreachable = if cfg!(target_os = "linux") {
        "\nLater commands can't connect to a server it runs: start one with background=true for that."
    } else {
        ""
    };
    format!(
        "Command did not complete within its {timeout_secs}s timeout{most} and was moved to the \
         background, where it goes on.\n  PID:     {pid}\n{next}\n\
         What it prints from now on:  WriteStdin{{pid: {pid}}}\n\
         To stop:  Bash{{command: \"kill {pid}\"}}{unreachable}"
    )
}

/// Lines past the capture cap each stream still keeps from its end: a long
/// command's last lines are the ones that say how it went (a test run's
/// result, the error that stopped a build).
const CAPTURE_TAIL_LINES: usize = 100;
/// Bytes those tail lines may hold, per stream.
const CAPTURE_TAIL_BYTES: usize = MAX_COLLECT_BYTES / 10;

/// The most of a line that is read at once: a longer one is taken in pieces.
/// Without a limit, a line that never ends (`base64` of a large file on
/// macOS) would grow in memory for as long as the command prints. Small
/// enough that the tail always holds the last few.
const LINE_PIECE_BYTES: usize = CAPTURE_TAIL_BYTES / 4;

/// The last lines of a stream past the capture cap, kept in a rolling window.
#[derive(Default)]
struct Tail {
    /// Each line, or piece of one, and whether it goes on where the one
    /// before it ended.
    pieces: std::collections::VecDeque<(String, bool)>,
    bytes: usize,
    /// Lines of which something was dropped.
    dropped: usize,
}

impl Tail {
    fn keep(&mut self, piece: String, continues: bool) {
        self.bytes += piece.len();
        self.pieces.push_back((piece, continues));
        while self.pieces.len() > CAPTURE_TAIL_LINES || self.bytes > CAPTURE_TAIL_BYTES {
            if let Some((old, continues)) = self.pieces.pop_front() {
                self.bytes -= old.len();
                // The rest of a line that is counted already isn't another.
                if !continues || self.dropped == 0 {
                    self.dropped += 1;
                }
            }
        }
    }

    /// Whether a line past the cap has come yet.
    fn is_empty(&self) -> bool {
        self.pieces.is_empty() && self.dropped == 0
    }

    /// Append to `lines` what was kept: a marker for the lines dropped from
    /// the middle, then the tail. Returns how many were dropped.
    fn finish(self, lines: &mut Vec<String>) -> usize {
        if self.dropped > 0 {
            lines.push(format!(
                "[\u{2026} {} lines not kept \u{2026}]",
                self.dropped
            ));
        }
        for (i, (piece, continues)) in self.pieces.into_iter().enumerate() {
            match lines.last_mut() {
                // What it continues is there, not dropped.
                Some(line) if continues && (i > 0 || self.dropped == 0) => line.push_str(&piece),
                _ => lines.push(piece),
            }
        }
        self.dropped
    }
}

/// One of a foreground command's pipes.
struct Stream {
    /// `None` once the command closed it.
    pipe: Option<BufReader<Box<dyn AsyncRead + Send + Unpin>>>,
    /// The line being read, or the piece of a long one. It is kept here, not
    /// in the read, so a read that is cut off (by the other pipe, or the
    /// timeout) loses nothing.
    line: Vec<u8>,
    /// `line` goes on where the piece taken before it ended.
    continues: bool,
    lines: Vec<String>,
    tail: Tail,
    /// Lines and bytes read, kept or not.
    total: usize,
    bytes: usize,
}

impl Stream {
    fn new(pipe: impl AsyncRead + Send + Unpin + 'static) -> Self {
        Self {
            pipe: Some(BufReader::new(Box::new(pipe))),
            line: Vec::new(),
            continues: false,
            lines: Vec::new(),
            tail: Tail::default(),
            total: 0,
            bytes: 0,
        }
    }

    /// Read to the end of a line, or [`LINE_PIECE_BYTES`] of it. Whether the
    /// pipe has more to give; never returns once it is closed.
    async fn next(&mut self) -> std::io::Result<bool> {
        match &mut self.pipe {
            Some(pipe) => {
                let room = LINE_PIECE_BYTES.saturating_sub(self.line.len()).max(1);
                let mut pipe = pipe.take(room as u64);
                Ok(pipe.read_until(b'\n', &mut self.line).await? > 0)
            }
            None => std::future::pending().await,
        }
    }

    /// The line just read as text, or the piece of one, and whether it goes
    /// on where the last piece ended. `None` when there is nothing.
    fn take_line(&mut self, seen: &BgOutput) -> Option<(String, bool)> {
        if self.line.is_empty() {
            return None;
        }
        let cut = self.line.len() >= LINE_PIECE_BYTES && !self.line.ends_with(b"\n");
        // A character that the cut goes through belongs to the next piece.
        let rest = if cut {
            self.line.split_off(whole_characters(&self.line))
        } else {
            Vec::new()
        };
        seen.push_seen(&self.line);
        self.bytes += self.line.len();
        let raw = if cut {
            &self.line[..]
        } else {
            let raw = self.line.strip_suffix(b"\n").unwrap_or(&self.line);
            raw.strip_suffix(b"\r").unwrap_or(raw)
        };
        let text = String::from_utf8_lossy(raw).into_owned();
        self.line = rest;
        let continues = std::mem::replace(&mut self.continues, cut);
        if !continues {
            self.total += 1;
        }
        Some((text, continues))
    }

    /// What was collected, for the call's result.
    fn printed(&mut self) -> Printed {
        let mut lines = std::mem::take(&mut self.lines);
        let gap = lines.len();
        let dropped = std::mem::take(&mut self.tail).finish(&mut lines);
        Printed {
            lines,
            total: self.total,
            bytes: self.bytes,
            dropped,
            gap: (dropped > 0).then_some(gap),
        }
    }
}

/// How many of `bytes` to take so that no character is cut at the end, nor a
/// `\r\n`.
fn whole_characters(bytes: &[u8]) -> usize {
    if let Some(before) = bytes.strip_suffix(b"\r")
        && !before.is_empty()
    {
        return before.len();
    }
    // The last character starts within the last four bytes.
    let from = bytes.len().saturating_sub(4);
    let start = bytes[from..]
        .iter()
        .rposition(|b| b & 0b1100_0000 != 0b1000_0000)
        .map_or(bytes.len(), |at| from + at);
    match std::str::from_utf8(&bytes[start..]) {
        // `None`: what is there is right, and more has to come.
        Err(e) if e.error_len().is_none() && start > 0 => start,
        _ => bytes.len(),
    }
}

/// A foreground command's output as it is read: collected as lines for the
/// call's result, and kept as it came for the background, should the command
/// go on there.
///
/// Lines are always streamed to the sink (if there is one), but collecting
/// them stops at two caps:
///   - `max_lines` — total stdout + stderr lines collected
///   - `MAX_COLLECT_BYTES` — total bytes collected (OOM protection)
///
/// Past either cap, each stream keeps its last [`CAPTURE_TAIL_LINES`] in a
/// rolling window, appended after a marker once the call ends, so the end
/// of a long output isn't lost along with its middle. The lines that fall
/// out of the window are counted ([`Printed::dropped`]) so the summary can say so.
struct Streams {
    stdout: Stream,
    stderr: Stream,
    max_lines: usize,
    collected_lines: usize,
    collected_bytes: usize,
    output: Arc<BgOutput>,
}

impl Streams {
    fn of(child: &mut tokio::process::Child, max_lines: usize) -> Self {
        Self {
            stdout: Stream::new(child.stdout.take().unwrap()),
            stderr: Stream::new(child.stderr.take().unwrap()),
            max_lines,
            collected_lines: 0,
            collected_bytes: 0,
            output: BgOutput::new(2),
        }
    }

    /// Read until both pipes are closed. A read that was cut off goes on
    /// where it was.
    async fn read(&mut self, sink: Option<(&dyn EngineSink, &str)>) -> std::io::Result<()> {
        while self.stdout.pipe.is_some() || self.stderr.pipe.is_some() {
            let (more, is_stderr) = tokio::select! {
                more = self.stdout.next() => (more?, false),
                more = self.stderr.next() => (more?, true),
            };
            self.take_line(is_stderr, sink);
            if !more {
                let stream = if is_stderr {
                    &mut self.stderr
                } else {
                    &mut self.stdout
                };
                stream.pipe = None;
                self.output.end();
            }
        }
        Ok(())
    }

    /// Collect and stream the line just read; the last may have no line end.
    fn take_line(&mut self, is_stderr: bool, sink: Option<(&dyn EngineSink, &str)>) {
        let stream = if is_stderr {
            &mut self.stderr
        } else {
            &mut self.stdout
        };
        let Some((line, continues)) = stream.take_line(&self.output) else {
            return;
        };
        if let Some((sink, id)) = sink {
            sink.emit(EngineEvent::ToolOutputLine {
                id: id.to_string(),
                line: line.clone(),
                is_stderr,
            });
        }
        // The rest of a line that is collected isn't another line.
        let same_line = continues && stream.tail.is_empty();
        if (same_line || self.collected_lines < self.max_lines)
            && self.collected_bytes < MAX_COLLECT_BYTES
        {
            self.collected_bytes += line.len();
            match stream.lines.last_mut() {
                Some(last) if same_line => last.push_str(&line),
                _ => {
                    self.collected_lines += 1;
                    stream.lines.push(line);
                }
            }
        } else {
            stream.tail.keep(line, continues);
        }
    }

    /// What was collected so far, for the call's result.
    fn captured(&mut self) -> Captured {
        Captured {
            stdout: self.stdout.printed(),
            stderr: self.stderr.printed(),
        }
    }

    /// Go on reading for a command that goes on in the background: what comes
    /// from here on, a line it was in the middle of included, is new to the
    /// model. The two pipes are read apart, as they come, so what is printed
    /// to both at once can mix within a line.
    fn drain(self) -> Arc<BgOutput> {
        for stream in [self.stdout, self.stderr] {
            if let Some(pipe) = stream.pipe {
                self.output.push(&stream.line);
                self.output.drain_pipe(pipe);
            }
        }
        self.output
    }
}

/// What the model says a background command does, on one line: the name a
/// client lists it by.
fn background_description(args: &Value) -> Option<String> {
    let words: Vec<&str> = args["description"].as_str()?.split_whitespace().collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// Whether a Bash call asks to run outside the sandbox. The user approves
/// each such call: [`BashTool::classify`] makes it `Destructive`, which asks
/// in every mode and is refused where no one can answer (sub-agents, Plan,
/// headless).
pub(crate) fn wants_outside_sandbox(args: &Value) -> bool {
    args.get("outside_sandbox")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Where a command's network traffic may go.
#[derive(Clone)]
enum Egress {
    /// The kernel sandbox, with the thread's egress proxies when it has them.
    Sandboxed {
        proxy_port: Option<u16>,
        socks5_port: Option<u16>,
        /// Koda's own background servers, which the command may reach.
        loopback: koda_sandbox::Loopback,
    },
    /// No sandbox and no proxy: a call the user approved with `outside_sandbox`.
    Unsandboxed,
}

/// The socket a background command serves its network namespace on, so later
/// commands can reach the servers it starts. bwrap with the egress proxy
/// only: that's when each command gets its own namespace.
fn loopback_socket(proxy_port: Option<u16>) -> Option<std::path::PathBuf> {
    if cfg!(not(target_os = "linux")) || proxy_port.is_none() {
        return None;
    }
    #[cfg(target_os = "linux")]
    return koda_sandbox::bwrap_loopback::new_socket_path()
        .inspect_err(|e| tracing::warn!("no loopback socket for a background command: {e}"))
        .ok();
    #[cfg(not(target_os = "linux"))]
    None
}

/// The process for the model's `command`, which runs `spawned`: `command`,
/// behind the shell-search prelude when that's on.
fn command_for(
    command: &str,
    spawned: &str,
    project_root: &Path,
    trust: &crate::trust::TrustMode,
    policy: &koda_sandbox::SandboxPolicy,
    egress: Egress,
) -> Result<tokio::process::Command> {
    let mut cmd = match egress {
        Egress::Sandboxed {
            proxy_port,
            socks5_port,
            loopback,
        } => crate::sandbox::build_with_loopback(
            spawned,
            project_root,
            trust,
            policy,
            proxy_port,
            socks5_port,
            &loopback,
        )?,
        Egress::Unsandboxed => crate::sandbox::build_unsandboxed(spawned, project_root, policy)?,
    };
    // Which tool's variables it gets (`CARGO_HOME` for `cargo`) goes by the
    // model's own command: `spawned` may start with the prelude.
    koda_sandbox::env::add_tool_extras(&mut cmd, command);
    Ok(cmd)
}

/// Spawn a command in the background and register it.
///
/// Returns immediately with the PID and instructions, and the command's
/// output when it was started with `tty`, for its first second. Sync because
/// `spawn()` doesn't need to await — only `output()` / `wait()` block.
#[allow(clippy::too_many_arguments)]
fn spawn_background(
    project_root: &Path,
    command: &str,
    // What the process runs: `command`, behind the shell-search prelude
    // when that's on. Messages and the registry keep `command`.
    spawned: &str,
    tty: bool,
    bg: &BgRegistry,
    trust: &crate::trust::TrustMode,
    policy: &koda_sandbox::SandboxPolicy,
    egress: Egress,
    caller_spawner: Option<u32>,
) -> Result<(String, u32, Option<Arc<BgOutput>>)> {
    // Spawn via sandbox wrapper (enforced for all trust modes).
    // Phase 5 PR-2 of #934: policy threaded in from the registry
    // (see comment on `run_shell_command` above for the threading rationale).
    let serve = match &egress {
        Egress::Sandboxed { loopback, .. } => loopback.serve.clone(),
        Egress::Unsandboxed => None,
    };
    let outside_sandbox = matches!(egress, Egress::Unsandboxed);
    let folders = writable_folders(project_root, policy, outside_sandbox);
    // With a terminal, the command reads and writes it, and Koda reads its
    // end; it also leads its own session, and so its own group, as `isolate`
    // makes it: the process spawned here (the sandbox's wrapper, whose
    // command stays in its session) calls `setsid`. The sandbox opens that
    // one terminal to it.
    let pty = if tty {
        let opened = koda_sandbox::pty::open()
            .and_then(|pty| koda_sandbox::pty::device_path(&pty.terminal).map(|path| (pty, path)))
            .map_err(|e| anyhow::anyhow!("Failed to open a terminal: {e}"))?;
        Some(opened)
    } else {
        None
    };
    let mut cmd = match &pty {
        Some((_, device)) => {
            let mut own = policy.clone();
            own.fs.terminal = Some(device.clone());
            command_for(command, spawned, project_root, trust, &own, egress)?
        }
        None => command_for(command, spawned, project_root, trust, policy, egress)?,
    };
    let (controller, pipe) = if let Some((pty, _)) = pty {
        koda_sandbox::pty::attach(&mut cmd, &pty.terminal)
            .map_err(|e| anyhow::anyhow!("Failed to open a terminal: {e}"))?;
        (Some(pty.controller), None)
    } else {
        // No stdin, so the process doesn't block on terminal I/O; stdout and
        // stderr share one pipe, so Koda keeps them in the order written.
        let (reader, writer) = std::io::pipe()
            .map_err(|e| anyhow::anyhow!("Failed to open a pipe for its output: {e}"))?;
        let stderr = writer
            .try_clone()
            .map_err(|e| anyhow::anyhow!("Failed to open a pipe for its output: {e}"))?;
        cmd.stdin(std::process::Stdio::null())
            .stdout(writer)
            .stderr(stderr);
        // Its own group, so the registry can find the ports its children
        // listen on and stop them with it (`npm run dev` and its server).
        process_group::isolate(&mut cmd);
        (None, Some(reader))
    };
    let child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("Failed to spawn background command: {e}"))?;
    // The command has its copies of the terminal or pipe; ours must close, or
    // Koda never sees that the command is done.
    drop(cmd);
    let output = BgOutput::new(1);

    let pid = child
        .id()
        .ok_or_else(|| anyhow::anyhow!("Spawned process has no PID (already exited)"))?;

    // A command with a terminal is registered with it, so that every stop
    // kills its whole session from the start ([`BgRegistry::insert_with_terminal`]).
    let terminal = match controller {
        Some(controller) => match Terminal::start(controller, &output) {
            Ok(terminal) => Some(Arc::new(terminal)),
            Err(e) => {
                koda_sandbox::process_group::kill_session(pid);
                anyhow::bail!("Failed to read the terminal: {e}");
            }
        },
        None => None,
    };
    let in_terminal = terminal.is_some();
    match terminal {
        Some(terminal) => {
            bg.insert_with_terminal(pid, command.to_string(), child, caller_spawner, terminal)
        }
        None => bg.insert(pid, command.to_string(), child, caller_spawner),
    };
    bg.set_output(pid, Arc::clone(&output));
    bg.set_disk_watch(pid, bg.disk_guard().watch(pid, folders));
    if let Some(socket) = serve {
        bg.set_loopback_socket(pid, socket);
    }
    if let Some(reader) = pipe {
        output
            .drain(reader)
            .map_err(|e| anyhow::anyhow!("Failed to read its output: {e}"))?;
    }
    let message = background_started_message(command, pid, caller_spawner, in_terminal);
    Ok((message, pid, in_terminal.then_some(output)))
}

/// What the model is told about a background command it just started, for
/// one with a terminal or one with plain output pipes.
fn background_started_message(
    command: &str,
    pid: u32,
    caller_spawner: Option<u32>,
    in_terminal: bool,
) -> String {
    // The thread tells the model when its own commands exit; a
    // sub-agent's are stopped when it ends.
    let told = if caller_spawner.is_none() {
        "You'll be told when it exits, with its exit code and last lines: don't poll it to \
         wait for it.\n"
    } else {
        ""
    };
    if in_terminal {
        return format!(
            "Background process started with a terminal.\n  PID:     {pid}\n  \
             Command: {command}\n\
             Type into it with WriteStdin{{pid: {pid}, chars: \"...\"}}: end a line with \
             \"\\n\", and \"\\u0003\" is Ctrl+C. WriteStdin with no chars waits for more \
             output.\n{told}To stop:  Bash{{command: \"kill {pid}\"}}\n\
             Note: process will be stopped automatically when the thread ends."
        );
    }
    format!(
        "Background process started.\n  PID:     {pid}\n  Command: {command}\n  \
         Output:  read what it printed since the last read (stdout and stderr) with \
         WriteStdin{{pid: {pid}}}\n\
         {told}Still running?  Bash{{command: \"kill -0 {pid}\"}}\n\
         To stop:  Bash{{command: \"kill {pid}\"}}\n\
         Send either on its own, not chained with other commands, and Koda \
         checks or stops the process itself.\n\
         Note: process will be stopped automatically when the thread ends."
    )
}

/// Start `Monitor`'s command: a background command in the sandbox, as
/// [`spawn_background`] starts one, whose stdout and stderr are kept apart,
/// since its stdout lines are the monitor's events. Returns its PID, the
/// monitor's id.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn spawn_monitor(
    project_root: &Path,
    command: &str,
    bg: &BgRegistry,
    trust: &crate::trust::TrustMode,
    policy: &koda_sandbox::SandboxPolicy,
    proxy_port: Option<u16>,
    socks5_port: Option<u16>,
    description: &str,
    deadline: std::time::Duration,
) -> Result<u32> {
    let pipe = || {
        std::io::pipe().map_err(|e| anyhow::anyhow!("Failed to open a pipe for its output: {e}"))
    };
    let (out_reader, out_writer) = pipe()?;
    let (err_reader, err_writer) = pipe()?;
    let loopback = koda_sandbox::Loopback {
        serve: loopback_socket(proxy_port),
        ..bg.loopback().await
    };
    let serve = loopback.serve.clone();
    let mut cmd = command_for(
        command,
        command,
        project_root,
        trust,
        policy,
        Egress::Sandboxed {
            proxy_port,
            socks5_port,
            loopback,
        },
    )?;
    cmd.stdin(std::process::Stdio::null())
        .stdout(out_writer)
        .stderr(err_writer);
    process_group::isolate(&mut cmd);
    let child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("Failed to start the monitor's command: {e}"))?;
    drop(cmd);
    let pid = child
        .id()
        .ok_or_else(|| anyhow::anyhow!("The monitor's command has no PID (already exited)"))?;
    let (stdout, stderr) = (BgOutput::new(1), BgOutput::new(1));
    bg.insert(pid, command.to_string(), child, None);
    // Its stdout settles its exit; the watch reads it, and nothing else may.
    bg.set_output(pid, Arc::clone(&stdout));
    let folders = writable_folders(project_root, policy, false);
    bg.set_disk_watch(pid, bg.disk_guard().watch(pid, folders));
    if let Some(socket) = serve {
        bg.set_loopback_socket(pid, socket);
    }
    bg.set_monitor(
        pid,
        crate::tools::monitor::MonitorWatch::new(
            description.to_string(),
            Arc::clone(&stdout),
            Arc::clone(&stderr),
            deadline,
        ),
    );
    let read = |output: &Arc<BgOutput>, reader| {
        output
            .drain(reader)
            .map_err(|e| anyhow::anyhow!("Failed to read the monitor's output: {e}"))
    };
    read(&stdout, out_reader)?;
    read(&stderr, err_reader)?;
    Ok(pid)
}

/// `10m`, `2h`, `1h 30m`, `45s`.
fn duration_words(duration: std::time::Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes, rest) = (seconds / 3_600, seconds % 3_600 / 60, seconds % 60);
    match (hours, minutes, rest) {
        (0, 0, s) => format!("{s}s"),
        (0, m, 0) => format!("{m}m"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, 0, _) => format!("{h}h"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

/// How long a `tty` start waits for the command's first output, so the
/// model sees a REPL's prompt without a second call. Codex's `exec_command`
/// waits up to 10 s; Koda's background start returns at once, so a second
/// is enough for a prompt, and `WriteStdin` waits longer when asked.
const FIRST_OUTPUT_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// The status of `pid` after a read. A command that closed its terminal has
/// exited, but the reaper may not have seen it yet: give it a moment, so the
/// exit code can be reported.
pub(crate) async fn settled_status(
    bg: &BgRegistry,
    pid: u32,
    closed: bool,
) -> Option<crate::tools::bg_process::BgProcessStatus> {
    use crate::tools::bg_process::BgProcessStatus;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
    loop {
        let status = bg.status(pid);
        if !closed
            || status != Some(BgProcessStatus::Running)
            || tokio::time::Instant::now() >= deadline
        {
            return status;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// What a background command printed, for the model: plain text, cut to the
/// shell output budget around a marker, then whether the process is still
/// running.
pub(crate) fn terminal_report(
    output: &crate::tools::bg_output::Output,
    status: Option<crate::tools::bg_process::BgProcessStatus>,
    // [`BgRegistry::ending`], where there is one.
    ending: Option<&str>,
) -> String {
    use crate::tools::bg_process::BgProcessStatus;
    let text = output.text();
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut out = String::from("\n\n");
    if lines.iter().all(|line| line.trim().is_empty()) {
        out.push_str("(no new output)");
    } else {
        out.push_str("Output:\n");
        out.push_str(&head_and_tail(&lines.into(), SUMMARY_MAX_BYTES));
    }
    if let Some(ending) = ending {
        return out + &format!("\n\n[{ending}]");
    }
    out.push_str(match status {
        Some(BgProcessStatus::Running) if !output.closed => "\n\n[still running]",
        Some(BgProcessStatus::Killed) => "\n\n[stopped]",
        Some(BgProcessStatus::Exited { code: Some(code) }) => {
            return out + &format!("\n\n[exited with code {code}]");
        }
        _ => "\n\n[exited]",
    });
    out
}

/// A command that does nothing but signal processes: `kill PID…`, with an
/// optional signal (`-9`, `-TERM`, `-s KILL`), or `kill -0 PID…`, which only
/// checks that they're running. These are the commands the background message
/// suggests; anything more (a chain, a pipe, a variable) isn't one.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PlainKill {
    /// `kill -0`: are they running?
    Check(Vec<u32>),
    /// Any other signal, by its number and name.
    Send((i32, &'static str), Vec<u32>),
}

pub(crate) fn plain_kill(command: &str) -> Option<PlainKill> {
    let mut words: Vec<&str> = command.split_whitespace().collect();
    if words.first() != Some(&"kill") {
        return None;
    }
    words.remove(0);
    let mut named = "TERM";
    match words.first().copied() {
        Some("-s" | "-n") => {
            named = words.get(1)?;
            words.drain(..2);
        }
        Some(flag) if flag.starts_with('-') => {
            #[expect(
                clippy::string_slice,
                reason = "flag starts with ASCII '-', so byte 1 is a char boundary"
            )]
            let signal = &flag[1..];
            named = signal;
            words.remove(0);
        }
        _ => {}
    }
    if words.is_empty() {
        return None;
    }
    let pids = words
        .iter()
        .map(|w| w.parse::<u32>().ok().filter(|pid| *pid > 0))
        .collect::<Option<Vec<_>>>()?;
    Some(if named == "0" {
        PlainKill::Check(pids)
    } else {
        // One Koda doesn't know is the shell's to run, or to refuse.
        PlainKill::Send(process_group::signal_named(named)?, pids)
    })
}

/// A [`PlainKill`] with the `&& echo …` / `|| echo …` tails models put on a
/// check, `kill -0 PID && echo alive`, so Koda can run that too: the echo
/// prints the way the shell would print it after the kill.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct KillCommand {
    pub(crate) kill: PlainKill,
    /// Printed when the kill succeeds (`&& echo …`).
    pub(crate) on_success: Option<String>,
    /// Printed when it fails (`|| echo …`).
    pub(crate) on_failure: Option<String>,
}

/// Split `command` at `&&` and `||` outside quotes, keeping each operator.
fn split_and_or(command: &str) -> Vec<(Option<&'static str>, &str)> {
    let bytes = command.as_bytes();
    let (mut parts, mut start, mut quote, mut op) = (Vec::new(), 0, None, None);
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == b'\'' || c == b'"' => quote = Some(c),
            None if i + 1 < bytes.len()
                && (&bytes[i..i + 2] == b"&&" || &bytes[i..i + 2] == b"||") =>
            {
                #[expect(
                    clippy::string_slice,
                    reason = "start and i are at ASCII '&' or '|' bytes or 0, so char boundaries"
                )]
                parts.push((op, &command[start..i]));
                op = Some(if c == b'&' { "&&" } else { "||" });
                start = i + 2;
                i += 1;
            }
            None => {}
        }
        i += 1;
    }
    #[expect(
        clippy::string_slice,
        reason = "start is 0 or just past an ASCII operator, so a char boundary"
    )]
    parts.push((op, &command[start..]));
    parts
}

/// The literal text of `echo TEXT`, quoted or not, when nothing in it would
/// make the shell do more than print it.
fn literal_echo(command: &str) -> Option<String> {
    let text = command.trim().strip_prefix("echo")?;
    if !text.starts_with(char::is_whitespace) {
        return None;
    }
    let text = text.trim();
    let quoted = |q: char| {
        text.strip_prefix(q)
            .and_then(|t| t.strip_suffix(q))
            .filter(|inner| !inner.contains(q))
    };
    let inner = quoted('\'')
        .or_else(|| quoted('"').filter(|t| !t.contains(['$', '`', '\\'])))
        .or_else(|| {
            text.chars()
                .all(|c| c.is_ascii_alphanumeric() || " _.,:/-=+".contains(c))
                .then_some(text)
        })?;
    Some(inner.to_string())
}

pub(crate) fn kill_command(command: &str) -> Option<KillCommand> {
    let mut parts = split_and_or(command).into_iter();
    let (_, first) = parts.next()?;
    let mut found = KillCommand {
        kill: plain_kill(first.trim())?,
        on_success: None,
        on_failure: None,
    };
    for (op, part) in parts {
        let text = literal_echo(part)?;
        let slot = match op {
            Some("&&") => &mut found.on_success,
            _ => &mut found.on_failure,
        };
        if slot.replace(text).is_some() {
            return None;
        }
    }
    Some(found)
}

/// The caller's background entry `pid` belongs to: one it leads, or a running
/// one whose process group `pid` is in (the server a `server & echo $!`
/// started, whose shell has exited).
fn owner_of(
    pid: u32,
    own: &[crate::tools::bg_process::BgProcessSnapshot],
) -> Option<&crate::tools::bg_process::BgProcessSnapshot> {
    use crate::tools::bg_process::BgProcessStatus;
    own.iter()
        .find(|s| s.pid == pid || s.members.contains(&pid))
        .or_else(|| {
            let group = koda_sandbox::process_group::group_of(pid)?;
            own.iter()
                .find(|s| s.pid == group && s.status == BgProcessStatus::Running)
        })
}

/// Whether this Bash call only checks or stops background processes the
/// caller started, which [`run_shell_command`] then does itself. The
/// dispatcher uses it to approve such a call in Auto where a `kill` would
/// ask, as every command does with no kernel sandbox to hold it: the process
/// is Koda's, like a file Koda created (#465).
pub(crate) fn signals_only_own_background(
    args: &Value,
    bg: &BgRegistry,
    caller_spawner: Option<u32>,
) -> bool {
    if wants_outside_sandbox(args) || args["background"].as_bool().unwrap_or(false) {
        return false;
    }
    let Some(found) = args["command"].as_str().and_then(kill_command) else {
        return false;
    };
    let (PlainKill::Check(pids) | PlainKill::Send(_, pids)) = &found.kill;
    let own = bg.snapshot_for_caller(caller_spawner);
    pids.iter().all(|pid| owner_of(*pid, &own).is_some())
}

/// For a Bash call that isn't a plain `kill` but does `kill` (or `kill -0`)
/// only Koda's own background processes among other commands, the message
/// that sends the model to Koda's way: the sandbox can't signal a process an
/// earlier call started, so run as written the kill fails even if approved.
/// PIDs may be written out or read from a file (`kill $(cat app.pid)`), which
/// is looked for in `folder`, where the command would run.
/// `None` when there's no such kill, or one names a PID that isn't Koda's.
///
/// Codex stops a running command through its harness too (Ctrl-C to the exec
/// thread), and a shell `kill` there meets the sandbox like any command.
pub(crate) fn own_kill_in_longer_command(
    args: &Value,
    folder: &Path,
    bg: &BgRegistry,
    caller_spawner: Option<u32>,
) -> Option<String> {
    if wants_outside_sandbox(args) || args["background"].as_bool().unwrap_or(false) {
        return None;
    }
    let command = args["command"].as_str()?;
    if kill_command(command).is_some() {
        return None; // a plain kill: Koda runs it
    }
    let own = bg.snapshot_for_caller(caller_spawner);
    let mut pids: Vec<u32> = Vec::new();
    // The first signal it sends to each, and to which: a second one is often
    // the way out should the first not do.
    let mut sends: Vec<(&'static str, Vec<u32>)> = Vec::new();
    // `PID=$(cat app.pid)` (or `PID=123`) earlier in the command, for `kill $PID`.
    let mut vars: Vec<(String, String)> = Vec::new();
    for segment in command.split(['\n', ';', '|', '&']) {
        let segment = segment.trim().trim_start_matches(['(', '{', '!']).trim();
        if let Some((name, value)) = segment.split_once('=')
            && !name.is_empty()
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && let Some(value) = resolve_pid_files(value.trim_matches('"'), folder)
            && value.parse::<u32>().is_ok()
        {
            vars.push((name.to_string(), value));
            continue;
        }
        if !segment.starts_with("kill ") {
            continue;
        }
        let mut segment = resolve_pid_files(segment, folder)?;
        for (name, value) in &vars {
            for form in [
                format!("\"${{{name}}}\""),
                format!("\"${name}\""),
                format!("${{{name}}}"),
                format!("${name}"),
            ] {
                segment = segment.replace(&form, value);
            }
        }
        let kill = plain_kill(segment.split("2>").next().unwrap_or(&segment).trim())?;
        if let PlainKill::Send((_, name), found) = &kill {
            for pid in found {
                if sends.iter().any(|(_, sent)| sent.contains(pid)) {
                    continue;
                }
                match sends.iter_mut().find(|(sent, _)| sent == name) {
                    Some((_, pids)) => pids.push(*pid),
                    None => sends.push((name, vec![*pid])),
                }
            }
        }
        let (PlainKill::Check(found) | PlainKill::Send(_, found)) = kill;
        if !found.iter().all(|pid| owner_of(*pid, &own).is_some()) {
            return None;
        }
        pids.extend(found);
    }
    if pids.is_empty() {
        return None;
    }
    pids.sort_unstable();
    pids.dedup();
    let list = |pids: &[u32]| {
        let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
        pids.join(" ")
    };
    // One that only checks is told how to stop them as well.
    if sends.is_empty() {
        sends.push(("SIGTERM", pids.clone()));
    }
    let send: Vec<String> = sends
        .iter()
        .map(|(name, pids)| match name.strip_prefix("SIG") {
            Some(signal) if signal != "TERM" => {
                format!(
                    "Bash{{command: \"kill -{signal} {}\"}} to send {name}",
                    list(pids)
                )
            }
            _ => format!("Bash{{command: \"kill {}\"}} to stop", list(pids)),
        })
        .collect();
    let (send, list) = (send.join(", "), list(&pids));
    Some(format!(
        "Not run: {list} {is} Koda's background {process}, and the sandbox can't signal \
         {it} from inside a longer command. Send the kill on its own and Koda does it \
         without asking: {send}, or \
         Bash{{command: \"kill -0 {list}\"}} to check. Run the rest of the command \
         separately.",
        is = if pids.len() == 1 { "is" } else { "are" },
        process = if pids.len() == 1 {
            "process"
        } else {
            "processes"
        },
        it = if pids.len() == 1 { "it" } else { "them" },
    ))
}

/// `kill $(cat FILE)` and `` kill `cat FILE` `` with the PID read from FILE,
/// as the shell would in `folder`; the segment unchanged when there's no such
/// read, and `None` when the file can't be read.
fn resolve_pid_files(segment: &str, folder: &Path) -> Option<String> {
    let mut out = String::new();
    let mut rest = segment;
    loop {
        let (start, open, close) = match (rest.find("$(cat "), rest.find("`cat ")) {
            (Some(a), Some(b)) if b < a => (b, "`cat ", "`"),
            (Some(a), _) => (a, "$(cat ", ")"),
            (None, Some(b)) => (b, "`cat ", "`"),
            (None, None) => break,
        };
        #[expect(
            clippy::string_slice,
            reason = "start is where an ASCII marker was found, a char boundary"
        )]
        out.push_str(&rest[..start]);
        #[expect(
            clippy::string_slice,
            reason = "start + open.len() is just past an ASCII marker, a char boundary"
        )]
        let after = &rest[start + open.len()..];
        let end = after.find(close)?;
        #[expect(
            clippy::string_slice,
            reason = "end is where an ASCII close marker was found, a char boundary"
        )]
        let path = after[..end].trim().trim_matches(['"', '\'']);
        // Only a small, regular file: reading a pipe could wait for good.
        let path = folder.join(path);
        let found = std::fs::metadata(&path).ok()?;
        if !found.is_file() || found.len() > 4096 {
            return None;
        }
        out.push_str(std::fs::read_to_string(&path).ok()?.trim());
        #[expect(
            clippy::string_slice,
            reason = "end + close.len() is just past an ASCII marker, a char boundary"
        )]
        let next = &after[end + close.len()..];
        rest = next;
    }
    out.push_str(rest);
    Some(out)
}

/// Check or signal background processes through the registry, when every PID
/// is one the caller started. `None` means at least one isn't, and the
/// command runs as written.
async fn signal_own_background(
    bg: &BgRegistry,
    found: &KillCommand,
    caller_spawner: Option<u32>,
) -> Option<ShellOutput> {
    use crate::tools::bg_process::BgProcessStatus;
    let kill = &found.kill;
    let (PlainKill::Check(pids) | PlainKill::Send(_, pids)) = kill;
    let own = bg.snapshot_for_caller(caller_spawner);
    // A PID is this caller's when it leads one of its groups, or is in a
    // group of its that's still running: the server a `server & echo $!`
    // started, whose shell has exited.
    let entries = pids
        .iter()
        .map(|pid| owner_of(*pid, &own).map(|entry| (*pid, entry)))
        .collect::<Option<Vec<_>>>()?;
    for (pid, entry) in &entries {
        bg.note_member(entry.pid, *pid);
    }
    // How each one is before the signal: a member it ends would look as if it
    // had ended by itself.
    let gone: Vec<Option<String>> = entries
        .iter()
        .map(|(pid, entry)| {
            // A member's own state for a check; the group's for its leader.
            let member_gone =
                *pid != entry.pid && !koda_sandbox::process_group::process_alive(*pid);
            match entry.status {
                BgProcessStatus::Running if member_gone => Some("exited".to_string()),
                // A moved command that has exited, whatever it left running.
                BgProcessStatus::Running
                    if *pid == entry.pid && matches!(kill, PlainKill::Check(_)) =>
                {
                    bg.ending(*pid)
                }
                BgProcessStatus::Running => None,
                BgProcessStatus::Exited { code: Some(code) } => {
                    Some(format!("exited with code {code}"))
                }
                BgProcessStatus::Exited { code: None } => {
                    Some(bg.ending(*pid).unwrap_or_else(|| "exited".to_string()))
                }
                BgProcessStatus::Killed => Some("stopped".to_string()),
            }
        })
        .collect();
    // The signal goes to the command's whole group, as closing a Codex exec
    // session does, and once, however many of its processes are named.
    let (mut stopped, mut unsent) = (Vec::new(), Vec::new());
    if let PlainKill::Send((signal, _), _) = kill {
        let mut groups: Vec<u32> = entries
            .iter()
            .zip(&gone)
            .filter(|(_, gone)| gone.is_none())
            .map(|((_, entry), _)| entry.pid)
            .collect();
        groups.sort_unstable();
        groups.dedup();
        for group in &groups {
            if !bg.signal(*group, *signal, caller_spawner) {
                unsent.push(*group);
            }
        }
        if ends_a_command(*signal) {
            stopped = bg.stopped(&groups).await;
        }
    }
    let mut lines = Vec::new();
    let (mut all_running, mut all_sent) = (true, true);
    for ((pid, entry), gone) in entries.into_iter().zip(gone) {
        let command = &entry.command;
        match (kill, gone) {
            (PlainKill::Check(_), None) => lines.push(format!("{pid} is running: {command}")),
            (PlainKill::Check(_), Some(how)) => {
                all_running = false;
                lines.push(format!("{pid} is not running ({how}): {command}"));
            }
            (PlainKill::Send(..), None) if stopped.contains(&entry.pid) => {
                lines.push(format!("Stopped background process {pid}: {command}"));
            }
            (PlainKill::Send(..), None)
                if unsent.contains(&entry.pid)
                    && bg.status(entry.pid) != Some(BgProcessStatus::Running) =>
            {
                lines.push(format!("{pid} had already exited: {command}"));
            }
            (PlainKill::Send((_, name), _), None) if unsent.contains(&entry.pid) => {
                all_sent = false;
                lines.push(format!(
                    "{name} didn't reach background process {pid}, which may only be starting. \
                     Try again in a moment: {command}"
                ));
            }
            (PlainKill::Send((signal, name), _), None) => {
                let sent = format!("Sent {name} to background process {pid}");
                lines.push(if ends_a_command(*signal) {
                    format!(
                        "{sent}, which still runs after {}. Check it again with kill -0 \
                         {pid}, or stop it at once with kill -9 {pid}: {command}",
                        duration_words(STOP_WAIT)
                    )
                } else {
                    format!("{sent}: {command}")
                });
            }
            (PlainKill::Send(..), Some(how)) => {
                lines.push(format!("{pid} had already {how}: {command}"));
            }
        }
    }
    // `kill -0` fails when a process is gone; stopping one that already
    // ended isn't a failure.
    let killed = all_sent && (all_running || matches!(kill, PlainKill::Send(..)));
    // Then the echo the shell would run, and the status it would end with.
    let echo = if killed {
        &found.on_success
    } else {
        &found.on_failure
    };
    if let Some(text) = echo {
        lines.push(text.clone());
    }
    let success = killed || found.on_failure.is_some();
    Some(ShellOutput {
        summary: format_summary(i32::from(!success), &lines.into(), &Printed::default()),
        full_output: None,
        success,
        // As the summary reports it.
        exit_code: Some(i32::from(!success)),
    })
}

/// Build a compact summary for the model's context window.
///
/// Stderr comes first (high-signal: errors and warnings), then stdout. Both
/// share a [`SUMMARY_MAX_BYTES`] budget. Output that fits is passed through
/// whole; otherwise each stream keeps its head and its tail (whole lines) and
/// a marker in the middle says which lines were left out, so the model never
/// mistakes a partial view for the full output. This is Codex's shape
/// (`format_exec_output_for_model`): head + tail within a token budget, an
/// explicit marker, and a header with the original size.
fn format_summary(exit_code: i32, stdout: &Printed, stderr: &Printed) -> String {
    format!(
        "Exit code: {exit_code} | stdout: {} lines | stderr: {} lines{}",
        stdout.total,
        stderr.total,
        output_sections(stdout, stderr)
    )
}

/// What a command printed, within the model's budget: a warning when some is
/// left out, then a section for each stream that has something.
fn output_sections(stdout: &Printed, stderr: &Printed) -> String {
    let mut out = String::new();

    let stdout_bytes = lines_cost(&stdout.lines);
    let stderr_bytes = lines_cost(&stderr.lines);
    let truncated = stdout_bytes + stderr_bytes > SUMMARY_MAX_BYTES;
    let uncaptured = stdout.dropped + stderr.dropped;

    // Each stream may use up to half the budget; whatever one leaves unused
    // goes to the other.
    let stderr_budget =
        stderr_bytes.min(SUMMARY_MAX_BYTES - stdout_bytes.min(SUMMARY_MAX_BYTES / 2));
    let stdout_budget = SUMMARY_MAX_BYTES - stderr_budget;

    if uncaptured > 0 {
        // The collection cap (`OutputCaps::shell_output_lines`) stopped capture:
        // what follows is the start of the output and its last lines, with a
        // `[… N lines not kept …]` marker where the middle was.
        out.push_str(&format!(
            "\nWarning: truncated output: {uncaptured} lines from the middle were not \
             kept; the start and the last lines are below"
        ));
    }
    if truncated {
        out.push_str(&format!(
            "\nWarning: truncated output (original token count: {})\nTotal output lines: {}",
            tokens_for_bytes(stdout.bytes + stderr.bytes),
            stdout.total + stderr.total,
        ));
    }

    for (name, printed, budget) in [
        ("stderr", stderr, stderr_budget),
        ("stdout", stdout, stdout_budget),
    ] {
        if !printed.lines.is_empty() {
            out.push_str(&format!("\n\n--- {name} ({} lines) ---\n", printed.total));
            out.push_str(&head_and_tail(printed, budget));
        }
    }

    if truncated || uncaptured > 0 {
        out.push_str(
            "\n\nTo see what is missing, narrow the command (grep, sed -n 'A,Bp', tail). \
             The captured output is also stored; RecallContext can search it.",
        );
    }

    out
}

/// Bytes `lines` take in the summary: the text plus one newline per line.
fn lines_cost(lines: &[String]) -> usize {
    lines.iter().map(|l| l.len() + 1).sum()
}

fn tokens_for_bytes(bytes: usize) -> usize {
    bytes.div_ceil(BYTES_PER_TOKEN)
}

/// Join the lines, or, if they cost more than `budget` bytes, keep whole lines
/// from the start and end (half the budget each) around a marker naming the
/// omitted line range.
///
/// A side that can't fit even one whole line (a minified blob on one line) keeps
/// as much of that line as fits instead, so the model still sees something.
fn head_and_tail(printed: &Printed, budget: usize) -> String {
    let lines = &printed.lines[..];
    let total = lines.len();
    if lines_cost(lines) <= budget {
        return lines.join("\n");
    }
    let (head_budget, tail_budget) = (budget / 2, budget - budget / 2);

    let mut head: Vec<&str> = Vec::new();
    let mut used = 0;
    for line in lines {
        used += line.len() + 1;
        if used > head_budget {
            break;
        }
        head.push(line);
    }
    let mut tail_start = total;
    let mut used = 0;
    for (i, line) in lines.iter().enumerate().skip(head.len().max(1)).rev() {
        used += line.len() + 1;
        if used > tail_budget {
            break;
        }
        tail_start = i;
    }

    // Nothing whole fits on a side: clip the line next to the gap. A single
    // over-budget line has no gap to speak of, so clip its middle.
    if total == 1 {
        let line = &lines[0];
        let (cut_head, cut_tail) = (
            line.floor_char_boundary(head_budget),
            line.ceil_char_boundary(line.len() - tail_budget),
        );
        #[expect(
            clippy::string_slice,
            reason = "cut points come from floor/ceil_char_boundary, so they are char boundaries"
        )]
        return format!(
            "{}…{} bytes of this line truncated…{}",
            &line[..cut_head],
            cut_tail - cut_head,
            &line[cut_tail..],
        );
    }
    let mut head_text = head.join("\n");
    let mut head_shown = head.len();
    if head.is_empty() {
        let line = &lines[0];
        let cut = line.floor_char_boundary(head_budget);
        #[expect(
            clippy::string_slice,
            reason = "cut comes from floor_char_boundary, so it is a char boundary"
        )]
        let kept = &line[..cut];
        head_text = format!("{}…[line cut]", kept);
        head_shown = 1;
    }
    let mut tail_text = lines[tail_start..].join("\n");
    let mut tail_from = tail_start;
    if tail_start == total {
        let line = &lines[total - 1];
        let cut = line.ceil_char_boundary(line.len() - tail_budget);
        #[expect(
            clippy::string_slice,
            reason = "cut comes from ceil_char_boundary, so it is a char boundary"
        )]
        let kept = &line[cut..];
        tail_text = format!("[line cut]…{}", kept);
        tail_from = total - 1;
    }

    // Numbered as printed, so that `sed -n 'A,Bp'` finds them.
    let (first, next) = (printed.number(head_shown), printed.number(tail_from));
    let marker = if head_shown < tail_from && first < next {
        let omitted = &lines[head_shown..tail_from];
        // What the lines that weren't kept cost isn't known.
        let tokens = match printed.gap {
            Some(gap) if (head_shown..tail_from).contains(&gap) => String::new(),
            _ => format!(", ~{} tokens", tokens_for_bytes(lines_cost(omitted))),
        };
        format!(
            "…{} lines truncated (lines {first}-{} of {}{tokens})…",
            next - first,
            next - 1,
            printed.total,
        )
    } else {
        "…truncated…".to_string()
    };
    format!("{head_text}\n{marker}\n{tail_text}")
}

/// Default per-command full-output cap when the active sandbox policy
/// doesn't override it. 2 MB is the historical value — generous enough
/// for RecallContext to find errors deep in build/test output, while
/// still preventing pathological commands from bloating the SQLite DB.
///
/// Per-policy override comes in via `policy.limits.max_output_bytes`,
/// threaded through to [`format_full_output`] (Phase 5 PR-8 of #934 —
/// the last declared-but-not-enforced field in the sandbox policy).
const DEFAULT_MAX_FULL_OUTPUT_BYTES: usize = 2 * 1024 * 1024; // 2 MB

/// Render a byte count as a human-friendly string for the truncation
/// marker. Round numbers get clean labels ("2MB", "512KB"); everything
/// else falls back to raw bytes so the model + human reader can always
/// tell exactly where the cap landed.
fn format_byte_cap(bytes: usize) -> String {
    const KB: usize = 1024;
    const MB: usize = 1024 * 1024;
    if bytes >= MB && bytes.is_multiple_of(MB) {
        format!("{}MB", bytes / MB)
    } else if bytes >= KB && bytes.is_multiple_of(KB) {
        format!("{}KB", bytes / KB)
    } else {
        format!("{bytes} bytes")
    }
}

/// Build the full output for DB storage.
///
/// Stored in `messages.full_content` and searchable via RecallContext.
///
/// `max_bytes` is the hard cap. The caller computes it from
/// `policy.limits.max_output_bytes`, falling back to
/// [`DEFAULT_MAX_FULL_OUTPUT_BYTES`] when the policy is silent. Threading
/// the cap as a parameter (rather than reading the policy here) keeps
/// this function trivially testable without spinning up a `SandboxPolicy`.
fn format_full_output(
    exit_code: i32,
    stdout_lines: &[String],
    stderr_lines: &[String],
    max_bytes: usize,
) -> String {
    let sections = full_sections(stdout_lines, stderr_lines);
    let full = format!("Exit code: {exit_code}\n{sections}");
    cap_full_output(full, max_bytes)
}

/// Everything collected of what a command printed, a section for each stream.
fn full_sections(stdout_lines: &[String], stderr_lines: &[String]) -> String {
    let mut out = String::new();
    if !stdout_lines.is_empty() {
        out.push_str("\n--- stdout ---\n");
        out.push_str(&stdout_lines.join("\n"));
    }
    if !stderr_lines.is_empty() {
        out.push_str("\n\n--- stderr ---\n");
        out.push_str(&stderr_lines.join("\n"));
    }
    out
}

/// Cut `out` to `max_bytes`, saying so.
fn cap_full_output(mut out: String, max_bytes: usize) -> String {
    // Hard cap to prevent DB bloat from pathological commands. Cap is
    // policy-controlled (see `max_bytes` doc above); the message names
    // the actual byte count so a future per-trust-mode override is
    // legible to the model and the human reading the DB.
    if out.len() > max_bytes {
        out.truncate(out.floor_char_boundary(max_bytes));
        out.push_str(&format!(
            "\n\n[... output truncated at {} ...]",
            format_byte_cap(max_bytes)
        ));
    }

    out
}

/// After a command the sandbox refused something
/// ([`koda_sandbox::monitor::refused_lines`]), add to its stderr what the model
/// can do about it. Its stdout counts too, as in Codex: `2>&1` puts the words
/// there.
///
/// Only when the command failed: words like these in the output of one that
/// succeeded are mostly a folder it couldn't read and went past, as `find /`
/// does.
///
/// `approvable` says whether someone can approve a run outside the sandbox:
/// the hint offers that way out only then, so a headless run isn't sent toward
/// a call it will be refused.
fn hint_at_refusal(exit_code: i32, captured: &mut Captured, approvable: bool) {
    let output = [&captured.stdout.lines[..], &captured.stderr.lines[..]]
        .concat()
        .join("\n");
    // All it said, so that it isn't a command that ran and quotes the words.
    if exit_code == 1 && output.starts_with("bwrap: Can't ") && output.lines().count() == 1 {
        captured.stderr.push(NOT_STARTED_HINT);
        return;
    }
    let refused = koda_sandbox::monitor::refused_lines(&output);
    let in_git = wrote_to_git(&output);
    if exit_code == 0 || (refused.is_empty() && !in_git) {
        return;
    }
    // `/dev/tty`, not `/dev/ttys003`: the command's own terminal.
    let names_tty = |line: &&str| {
        line.split(|c: char| c.is_whitespace() || matches!(c, ':' | '\'' | '"'))
            .any(|word| word == "/dev/tty")
    };
    captured
        .stderr
        .push(if !in_git && refused.iter().all(names_tty) {
            NO_TERMINAL_HINT
        } else if approvable {
            OUTSIDE_SANDBOX_HINT
        } else {
            NO_WAY_OUT_HINT
        });
    if approvable && in_git {
        captured.stderr.push(GIT_READ_ONLY_HINT);
    }
}

/// Whether a refusal was of a write into a repository's `.git`, which the
/// sandbox keeps read-only.
fn wrote_to_git(output: &str) -> bool {
    output.to_ascii_lowercase().lines().any(|line| {
        // `git config` in a repository further down, on Linux without a word
        // of a refusal: "could not write config file .git/config: Device or
        // resource busy".
        if line.contains(".git/config")
            && ["unwritable", "could not lock", "could not write"]
                .iter()
                .any(|words| line.contains(words))
        {
            return true;
        }
        (["/.git/", "'.git/", "/.git:"]
            .iter()
            .any(|git| line.contains(git)))
            && [
                "unable to create",
                "cannot lock ref",
                "operation not permitted",
                "read-only file system",
            ]
            .iter()
            .any(|words| line.contains(words))
    })
}

/// Follows a denial of a write into `.git`: how to run a git command that
/// changes the repository, as Codex's model asks to leave its sandbox with a
/// reusable prefix.
pub(crate) const GIT_READ_ONLY_HINT: &str = "The sandbox keeps the project's .git \
     read-only, and in a repository further down its hooks and settings, on Linux all of its \
     .git. Run git commands that change them (add, commit, checkout, stash, merge, rebase; \
     config, init or clone further down) \
     with outside_sandbox=true, a reason, and a prefix_rule such as [\"git\", \"commit\"], \
     so the user can allow them for the rest of the thread.";

/// Follows bubblewrap's own failure to set the sandbox up. It binds what it
/// protects by name, and a repository that something else removes at that very
/// moment stops it, before the command has begun.
pub(crate) const NOT_STARTED_HINT: &str = "The sandbox couldn't be set up, so the command didn't \
     run. If a file or folder it names was being removed just then, run the command again.";

/// Follows a sandbox denial, so the model knows the way out and that the
/// user decides, rather than guessing at the cause (it once took a blocked
/// `nc` to mean the user was off their home network).
pub(crate) const OUTSIDE_SANDBOX_HINT: &str = "Koda's sandbox may have blocked this command. \
     If the user needs it, run it again with Bash, outside_sandbox=true and a reason; \
     they'll be asked to approve it.";

/// Follows a refusal of `/dev/tty` alone, in place of
/// [`OUTSIDE_SANDBOX_HINT`]: outside the sandbox a command has no terminal
/// either.
pub(crate) const NO_TERMINAL_HINT: &str = "A command has no terminal unless it is started with \
     tty=true, which gives it one of its own.";

/// [`OUTSIDE_SANDBOX_HINT`] where no one can approve: a headless run.
pub(crate) const NO_WAY_OUT_HINT: &str = "Koda's sandbox may have blocked this command, \
     and this run can't leave the sandbox: no one is here to approve it. If so, do without \
     it, or say which command the user should run themselves.";

// =============================================================
// Tool trait implementation (#1265 item 5, PR-6/N).
//
// `Bash` is the most state-heavy built-in: it reads bg_registry,
// trust, sandbox_policy, both proxy ports, the streaming sink, and
// the caller-spawner id off the context. PR-6 added all of those
// to `ToolExecCtx`.
//
// Bash is also the **showcase** for input-aware classification:
// `classify(args)` extracts the command string and delegates to
// `bash_safety::classify_bash_command`, so `rm -rf /` classifies
// `Destructive` while `echo hi` classifies `ReadOnly`. Pre-#1265
// this happened in a *separate* match arm in `tools::classify_tool`
// (which then delegated to `bash_safety` itself). Folding it into
// the trait closes the per-tool/per-call gap that `tools::
// classify_tool` had to paper over.
// =============================================================

use crate::tools::{Tool, ToolEffect, ToolExecCtx, ToolResult};
use async_trait::async_trait;

/// `Bash` — sandboxed shell command execution.
pub struct BashTool;

#[async_trait]
impl Tool for BashTool {
    fn name(&self) -> &'static str {
        "Bash"
    }
    fn definition(&self) -> ToolDefinition {
        definitions()
            .into_iter()
            .find(|d| d.name == "Bash")
            .expect("shell::definitions() must contain Bash")
    }
    /// Per-call classification: extract `command` and delegate to
    /// the `bash_safety` analyzer. Falls back to `Destructive` if
    /// the args are malformed (defensive: better to over-gate than
    /// to under-gate when we can't read the command).
    fn classify(&self, args: &serde_json::Value) -> ToolEffect {
        // Leaving the sandbox needs the user's yes whatever the command
        // does: `Destructive` asks in Auto too, and is refused where no one
        // can answer.
        if wants_outside_sandbox(args) {
            return ToolEffect::Destructive;
        }
        match args.get("command").and_then(|v| v.as_str()) {
            Some(cmd) => crate::bash_safety::classify_bash_command(cmd),
            None => ToolEffect::Destructive,
        }
    }
    async fn execute(&self, ctx: &ToolExecCtx<'_>, args: &serde_json::Value) -> ToolResult {
        // Bash is special-cased on result mapping: success returns
        // a `ShellOutput { summary, full_output }` rather than a
        // `Result<String>`, so we can't use `wrap_result`. We open-
        // code the conversion here, matching the legacy match arm
        // byte-for-byte (#1232 §4 `{:#}` for error chains).
        match run_shell_command(
            ctx.project_root,
            args,
            ctx.caps.shell_output_lines,
            ctx.bg_registry,
            ctx.sink,
            ctx.trust,
            ctx.sandbox_policy,
            ctx.proxy_port,
            ctx.socks5_port,
            ctx.caller_spawner,
            ctx.shell_search,
            ctx.asking.clone(),
        )
        .await
        {
            Ok(so) => ToolResult {
                output: so.summary,
                success: so.success,
                full_output: so.full_output,
                images: Vec::new(),
                exit_code: so.exit_code,
            },
            Err(e) => ToolResult {
                output: format!("Error: {e:#}"),
                success: false,
                full_output: None,
                images: Vec::new(),
                exit_code: None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wait until `done` holds, checking every 20 ms for up to 10 s: a
    /// process exiting or a file appearing, which takes as long as the
    /// runner is slow, not a fixed sleep.
    async fn until(what: &str, done: impl Fn() -> bool) {
        until_or(what, done, String::new).await;
    }

    /// [`until`], with `why` in the failure: the state of what was waited on.
    async fn until_or(what: &str, done: impl Fn() -> bool, why: impl Fn() -> String) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !done() {
            assert!(
                std::time::Instant::now() < deadline,
                "never {what}\n{}",
                why()
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// The PID a background start's result names.
    fn started_pid(started: &ShellOutput) -> Option<u32> {
        started
            .summary
            .lines()
            .find_map(|l| l.trim().strip_prefix("PID:"))
            .and_then(|rest| rest.trim().parse().ok())
    }

    /// For a failure message: how the registry's background commands stand,
    /// and what the one `started` reports has printed. A command the sandbox
    /// couldn't start exits at once, and only its output says why: on Linux
    /// CI a background `sleep 60` has "exited with code 1" with nothing else
    /// to go on (2026-11-15 and 16).
    fn background_report(registry: &BgRegistry, started: &ShellOutput) -> String {
        let commands: Vec<_> = registry
            .snapshot()
            .into_iter()
            .map(|s| (s.pid, s.command, s.status))
            .collect();
        let printed = match started_pid(started).and_then(|pid| registry.transcript(pid)) {
            Some(text) if text.is_empty() => "(empty)".to_string(),
            Some(text) => format!("\n{text}"),
            None => format!("no output kept for: {}", started.summary),
        };
        format!("background commands (PID, command, status): {commands:?}\noutput {printed}")
    }
    use crate::tools::bg_process::{BgProcessStatus, BgRegistry};

    fn bg() -> BgRegistry {
        BgRegistry::new()
    }

    /// Its output so far is in the result, its exit is handed out like any
    /// background command's, and a line the move cut in two is whole.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_past_its_timeout_goes_on_in_the_background() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = bg();
        let command = "echo before; printf par; until [ -e go ]; do sleep 0.05; done; echo tial; \
                       until [ -e end ]; do sleep 0.05; done; echo after >&2; exit 3";
        let args = serde_json::json!({
            // Room for a busy machine to start the shell.
            "command": command, "timeout": 5, "description": "Wait for go"
        });
        let result = run_with(tmp.path(), &registry, args).await;
        assert!(result.success, "{}", result.summary);
        assert_eq!(result.exit_code, None);
        assert!(
            result.summary.starts_with(
                "Command did not complete within its 5s timeout and was moved to the background"
            ),
            "{}",
            result.summary
        );
        assert!(result.summary.ends_with("\nbefore"), "{}", result.summary);

        assert!(registry.any_running(), "a thread waits for it");
        let listed = registry.snapshot().remove(0);
        assert_eq!(listed.description.as_deref(), Some("Wait for go"));
        assert!(listed.age.as_secs() >= 5, "counted from its start");
        assert!(result.summary.contains(&format!("PID:     {}", listed.pid)));

        std::fs::write(tmp.path().join("go"), "").unwrap();
        // Two pipes, read apart: the line on the other waits for this one.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !registry.transcript(listed.pid).unwrap().contains("tial") {
            assert!(
                std::time::Instant::now() < deadline,
                "it isn't read any more"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        std::fs::write(tmp.path().join("end"), "").unwrap();
        let exit = first_exit(&registry).await;
        assert_eq!(exit.code, Some(3));
        assert_eq!(exit.last_lines.unwrap(), "before\npartial\nafter");
        let (output, _) = registry.output_as_caller(listed.pid, None).unwrap();
        let unread = output.take().text();
        assert!(
            !unread.contains("before"),
            "in the result already: {unread}"
        );
        assert!(unread.contains("partial"), "{unread}");
    }

    /// The first exit the registry hands out.
    async fn first_exit(registry: &BgRegistry) -> crate::tools::bg_process::BgExit {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            if let Some(exit) = registry.take_exits().pop() {
                return exit;
            }
            assert!(std::time::Instant::now() < deadline, "it never exited");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// A project beside the test itself: `/tmp` can be in memory, and what goes
    /// there isn't counted on Linux.
    fn project_on_disk() -> tempfile::TempDir {
        let test = std::env::current_exe().unwrap();
        tempfile::tempdir_in(test.parent().unwrap()).unwrap()
    }

    /// A registry for which the disk has 40 MB, less what is in `file`. Once that
    /// was asked, there is a `looked` beside the file.
    fn bg_with_small_disk(file: std::path::PathBuf) -> BgRegistry {
        let free = move |_: &Path| {
            let taken = std::fs::metadata(&file).map_or(0, |about| about.len());
            let free = 40_000_000_u64.saturating_sub(taken);
            std::fs::write(file.with_file_name("looked"), "").unwrap();
            Some(koda_sandbox::disk_guard::Disk {
                id: 1,
                size: 1,
                free,
                in_memory: false,
            })
        };
        BgRegistry::with_disk_guard(koda_sandbox::disk_guard::DiskGuard::new(free))
    }

    /// Writes 150 MB to `big`, and then waits to be stopped.
    const FILLS_THE_DISK: &str = "echo begun; \
         while [ ! -e looked ]; do sleep 0.05; done; i=0; while [ $i -lt 300 ]; do \
         printf '%0500000d' 0; i=$((i+1)); sleep 0.01; done > big; sleep 600";

    async fn run_watched(
        bg: &BgRegistry,
        dir: &Path,
        args: &serde_json::Value,
        sink: Option<(&dyn EngineSink, &str)>,
    ) -> ShellOutput {
        let policy = koda_sandbox::SandboxPolicy::strict_default();
        let trust = crate::trust::TrustMode::Auto;
        run_shell_command(
            dir, args, 256, bg, sink, &trust, &policy, None, None, None, false, None,
        )
        .await
        .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_that_fills_the_disk_is_stopped_and_told_why() {
        let tmp = project_on_disk();
        let bg = bg_with_small_disk(tmp.path().join("big"));
        let sink = crate::engine::sink::TestSink::new();
        let args = serde_json::json!({ "command": FILLS_THE_DISK });
        let result = run_watched(&bg, tmp.path(), &args, Some((&sink, "1"))).await;
        let why = "Koda stopped this command because it was filling the disk";
        assert!(result.summary.contains(why), "{}", result.summary);
        // Koda counts what a command in the sandbox writes.
        assert!(
            result.summary.contains("just written"),
            "{}",
            result.summary
        );
        assert!(result.summary.contains("begun"), "{}", result.summary);
        assert!(!result.success);
        let shown = |event: &EngineEvent| matches!(event, EngineEvent::ToolOutputLine { line, .. } if line.contains(why));
        assert!(sink.events().iter().any(shown), "the user isn't told");
    }

    /// The one that fills the disk ends, and the model is told why; the other
    /// goes on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_the_background_command_that_fills_the_disk_is_stopped() {
        use crate::tools::bg_process::BgProcessStatus;
        let tmp = project_on_disk();
        let bg = bg_with_small_disk(tmp.path().join("big"));
        for command in ["sleep 600", FILLS_THE_DISK] {
            let args = serde_json::json!({ "command": command, "background": true });
            run_watched(&bg, tmp.path(), &args, None).await;
        }
        let exit = first_exit(&bg).await;
        assert_eq!(exit.command, FILLS_THE_DISK);
        let notice = crate::tools::bg_process::exit_notice(std::slice::from_ref(&exit));
        assert!(notice.contains("filling the disk"), "{notice}");
        assert!(!notice.contains("signal"), "{notice}");
        let ending = bg.ending(exit.pid).unwrap_or_default();
        assert!(ending.contains("filling the disk"), "{ending}");
        let other = bg.snapshot().into_iter().find(|p| p.command == "sleep 600");
        assert_eq!(other.unwrap().status, BgProcessStatus::Running);
    }

    /// What a foreground call left running is still watched, and so is a
    /// command that its timeout moved to the background.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_that_went_to_the_background_is_still_watched() {
        let later = format!("while [ ! -e go ]; do sleep 0.05; done; {FILLS_THE_DISK}");
        for (command, timeout) in [(format!("({later}) > /dev/null 2>&1 &"), 60), (later, 1)] {
            let tmp = project_on_disk();
            let bg = bg_with_small_disk(tmp.path().join("big"));
            let args = serde_json::json!({ "command": command, "timeout": timeout });
            let result = run_watched(&bg, tmp.path(), &args, None).await;
            assert_eq!(bg.len(), 1, "{}", result.summary);
            std::fs::write(tmp.path().join("go"), "").unwrap();
            let exit = first_exit(&bg).await;
            assert!(exit.filled.is_some(), "{command}: {exit:?}");
        }
    }

    /// The model was told that the command had exited and left a job running.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_end_of_a_job_that_a_moved_command_left_is_told() {
        let tmp = project_on_disk();
        let bg = bg_with_small_disk(tmp.path().join("big"));
        let wait = |file: &str| format!("while [ ! -e {file} ]; do sleep 0.05; done");
        let (moved, go) = (wait("moved"), wait("go"));
        let command = format!("({go}; {FILLS_THE_DISK}) > /dev/null 2>&1 & {moved}");
        let args = serde_json::json!({ "command": command, "timeout": 1 });
        run_watched(&bg, tmp.path(), &args, None).await;
        std::fs::write(tmp.path().join("moved"), "").unwrap();
        let exit = first_exit(&bg).await;
        assert!(exit.left_running && exit.filled.is_none(), "{exit:?}");
        std::fs::write(tmp.path().join("go"), "").unwrap();
        let end = first_exit(&bg).await;
        assert!(end.filled.is_some(), "{end:?}");
        assert!(bg.take_exits().is_empty(), "told once");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_monitor_that_fills_the_disk_says_why_it_ended() {
        use crate::tools::monitor::{MonitorEnd, notice_text};
        let tmp = project_on_disk();
        let bg = bg_with_small_disk(tmp.path().join("big"));
        let minute = std::time::Duration::from_secs(60);
        monitor_with(tmp.path(), &bg, FILLS_THE_DISK, minute).await;
        let notices = notices_until_end(&bg, minute).await;
        let end = notices.last().and_then(|notice| notice.end.clone());
        assert!(matches!(end, Some(MonitorEnd::DiskFilled(_))), "{end:?}");
        let text = notice_text(&notices);
        assert!(text.contains("filling the disk"), "{text}");
    }

    /// A job that fills the disk as its shell exits can be stopped before the
    /// call is done: the result says so, or else its exit does.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_job_stopped_as_its_shell_exits_is_not_passed_over() {
        let tmp = project_on_disk();
        let bg = bg_with_small_disk(tmp.path().join("big"));
        let command = format!("({FILLS_THE_DISK}) > /dev/null 2>&1 &");
        let args = serde_json::json!({ "command": command });
        let result = run_watched(&bg, tmp.path(), &args, None).await;
        if !result.summary.contains("filling the disk") {
            assert!(first_exit(&bg).await.filled.is_some());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn output_that_is_not_utf8_is_shown_as_far_as_it_is_text() {
        let tmp = tempfile::tempdir().unwrap();
        let args = serde_json::json!({ "command": "printf 'a\\377b\\n'; echo next" });
        let result = run_in(tmp.path(), &args).await.unwrap();
        assert!(
            result.summary.ends_with("a\u{fffd}b\nnext"),
            "{}",
            result.summary
        );
    }

    /// A line on one pipe is whole though the other had lines meanwhile.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_line_printed_in_two_parts_is_one_line() {
        let tmp = tempfile::tempdir().unwrap();
        let command = "printf par; for i in 1 2 3; do echo $i >&2; sleep 0.1; done; echo tial";
        let args = serde_json::json!({ "command": command });
        let result = run_in(tmp.path(), &args).await.unwrap();
        assert!(result.summary.ends_with("\npartial"), "{}", result.summary);
        assert!(result.summary.contains("\n1\n2\n3\n"), "{}", result.summary);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shell_respects_custom_timeout_parameter() {
        let tmp = tempfile::tempdir().unwrap();
        let args = serde_json::json!({"command": "echo hello", "timeout": 5});
        let result = run_shell_command(
            tmp.path(),
            &args,
            256,
            &bg(),
            None,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            None,
            false,
            None,
        )
        .await
        .unwrap();
        assert!(
            result.summary.contains("hello"),
            "Fast command should succeed: {}",
            result.summary
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shell_default_timeout_is_applied_when_not_specified() {
        let tmp = tempfile::tempdir().unwrap();
        let args = serde_json::json!({"command": "echo world"});
        let result = run_shell_command(
            tmp.path(),
            &args,
            256,
            &bg(),
            None,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            None,
            false,
            None,
        )
        .await
        .unwrap();
        assert!(
            result.summary.contains("world"),
            "Command without explicit timeout should work: {}",
            result.summary
        );
    }

    /// Phase 5 PR-8 of #934: end-to-end test that
    /// `policy.limits.max_output_bytes` actually flows through
    /// `run_shell_command` to truncate `full_output`. Pins the
    /// integration that the unit tests on `format_full_output` can't
    /// see — without this, a future refactor could silently drop the
    /// policy lookup at the call site and only the unit tests would
    /// stay green (because they call `format_full_output` directly).
    ///
    /// Generates ~10KB of stdout under a 1KB cap and asserts the
    /// stored full_output respects the cap + carries the policy-aware
    /// truncation marker.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn run_shell_command_honors_policy_max_output_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        // ~10KB of output: yes printed 1000 times of a 10-char string.
        let args = serde_json::json!({
            "command": "yes 'aaaaaaaaa' | head -1000"
        });
        let mut policy = koda_sandbox::SandboxPolicy::strict_default();
        policy.limits.max_output_bytes = Some(1024); // 1 KB cap

        let result = run_shell_command(
            tmp.path(),
            &args,
            2000,
            &bg(),
            None,
            &crate::trust::TrustMode::Auto,
            &policy,
            None,
            None,
            None,
            false,
            None,
        )
        .await
        .expect("shell command must succeed");

        let full = result.full_output.expect("full_output should be populated");
        assert!(
            full.len() <= 1024 + 50,
            "full_output ({} bytes) must respect policy cap (1024) + small marker overhead",
            full.len()
        );
        assert!(
            full.contains("truncated at 1KB"),
            "truncation marker should name the policy-supplied cap, got tail: {:?}",
            full.lines().last()
        );
    }

    /// Run `command` in the foreground with the arguments these tests share.
    async fn run_in(
        dir: &std::path::Path,
        args: &serde_json::Value,
    ) -> anyhow::Result<ShellOutput> {
        run_shell_command(
            dir,
            args,
            256,
            &BgRegistry::new(),
            None,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            None,
            false,
            None,
        )
        .await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_a_foreground_call_kills_all_it_started() {
        let tmp = tempfile::tempdir().unwrap();
        // The shell's next line, and a job it forked.
        let command = "(sleep 1; touch forked) & sleep 1; touch finished";
        let args = serde_json::json!({ "command": command });
        let call = run_in(tmp.path(), &args);
        let cut_off = tokio::time::timeout(std::time::Duration::from_millis(300), call);
        assert!(cut_off.await.is_err(), "the command was still running");

        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert!(!tmp.path().join("finished").exists());
        assert!(!tmp.path().join("forked").exists());
    }

    /// What a moved command started is in its group, so the thread's end
    /// stops it all.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_moved_command_stops_with_all_it_started() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = bg();
        let command = "(until [ -e go ]; do sleep 0.05; done; touch forked) & sleep 300";
        let args = serde_json::json!({ "command": command, "timeout": 1 });
        run_with(tmp.path(), &registry, args).await;
        let pid = registry.snapshot()[0].pid;
        assert!(koda_sandbox::process_group::group_alive(pid));
        assert_eq!(registry.kill_all(), 1);
        while koda_sandbox::process_group::group_alive(pid) {
            registry.reap();
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        std::fs::write(tmp.path().join("go"), "").unwrap();
        assert!(!tmp.path().join("forked").exists());
    }

    /// In a thread nobody attends, so `koda exec` isn't held by it forever.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_moved_command_gets_the_threads_time_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = bg();
        let limit = std::time::Duration::from_secs(2);
        registry.set_time_limit(Some(limit));
        let args = serde_json::json!({ "command": "sleep 300", "timeout": 1 });
        let moved = run_with(tmp.path(), &registry, args).await;
        assert!(
            moved.summary.contains("Time limit: 2s from now"),
            "{}",
            moved.summary
        );
        assert_eq!(first_exit(&registry).await.limit, Some(limit));
    }

    /// Output that is always there to read doesn't keep the call from its
    /// limit. The registry goes with the test, and the command with it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_timeout_holds_while_a_command_prints_without_end() {
        let tmp = tempfile::tempdir().unwrap();
        let args = serde_json::json!({ "command": "yes", "timeout": 1 });
        let call = run_in(tmp.path(), &args);
        let result = tokio::time::timeout(std::time::Duration::from_secs(30), call)
            .await
            .expect("the call outlived its timeout")
            .unwrap();
        assert!(
            result.summary.contains("was moved to the background"),
            "{}",
            result.summary
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_timeout_holds_after_a_command_closes_its_output() {
        let tmp = tempfile::tempdir().unwrap();
        // 300 s against a 30 s bound: starting the sandboxed shell and the
        // one-second timeout fit in it on a busy runner, and a call held by
        // the command still doesn't.
        let command = "exec > /dev/null 2>&1; sleep 300";
        let args = serde_json::json!({ "command": command, "timeout": 1 });
        let call = run_in(tmp.path(), &args);
        let result = tokio::time::timeout(std::time::Duration::from_secs(30), call)
            .await
            .expect("the call outlived its timeout")
            .unwrap();
        assert!(
            result.summary.contains("was moved to the background"),
            "{}",
            result.summary
        );
    }

    /// Run `args` against `registry`, the thread's background registry.
    async fn run_with(
        dir: &std::path::Path,
        registry: &BgRegistry,
        args: serde_json::Value,
    ) -> ShellOutput {
        run_shell_command(
            dir,
            &args,
            256,
            registry,
            None,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            None,
            false,
            None,
        )
        .await
        .unwrap()
    }

    /// Start a monitor in `dir` the way `Monitor` does.
    async fn monitor_with(
        dir: &std::path::Path,
        registry: &BgRegistry,
        command: &str,
        deadline: std::time::Duration,
    ) -> u32 {
        spawn_monitor(
            dir,
            command,
            registry,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            "test",
            deadline,
        )
        .await
        .unwrap()
    }

    /// Monitor notices until one ends the watch, or `within` passes.
    async fn notices_until_end(
        registry: &BgRegistry,
        within: std::time::Duration,
    ) -> Vec<crate::tools::monitor::MonitorNotice> {
        let start = std::time::Instant::now();
        let mut all = Vec::new();
        while start.elapsed() < within {
            all.extend(registry.take_monitor_notices());
            if all.iter().any(|n| n.end.is_some()) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        all
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_monitor_streams_stdout_lines_and_its_exit() {
        use crate::tools::monitor::MonitorEnd;
        let tmp = tempfile::tempdir().unwrap();
        let registry = BgRegistry::new();
        let pid = monitor_with(
            tmp.path(),
            &registry,
            "printf 'ready\nERROR disk full\n'; echo noise >&2; exit 3",
            std::time::Duration::from_secs(60),
        )
        .await;
        let notices = notices_until_end(&registry, std::time::Duration::from_secs(10)).await;
        let lines: Vec<&str> = notices
            .iter()
            .flat_map(|n| n.lines.iter().map(String::as_str))
            .collect();
        assert_eq!(lines, ["ready", "ERROR disk full"], "stderr isn't an event");
        let last = notices.last().unwrap();
        assert_eq!(last.id, pid);
        assert_eq!(last.end, Some(MonitorEnd::Exited(Some(3))));
        assert_eq!(last.stderr, None, "it sent events");
        assert!(registry.take_exits().is_empty(), "no second, exit notice");
        assert!(!registry.has_monitor_notices(), "told once");

        // The user reads both, stderr last: they come through two pipes.
        let wanted = ("ready\nERROR disk full\nnoise\n".to_string(), false);
        let start = std::time::Instant::now();
        while registry.tail_for_the_user(pid, 1_000).as_ref() != Ok(&wanted) {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(30),
                "{:?}",
                registry.tail_for_the_user(pid, 1_000)
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_monitor_stops_at_its_deadline_and_quotes_stderr_when_silent() {
        use crate::tools::monitor::MonitorEnd;
        let tmp = tempfile::tempdir().unwrap();
        let registry = BgRegistry::new();
        // The deadline also bounds how long the sandboxed shell may take to
        // start and write to stderr: 10 s, so a busy runner's shell has
        // written before the monitor stops.
        let deadline = std::time::Duration::from_secs(10);
        let pid = monitor_with(
            tmp.path(),
            &registry,
            "echo cannot open log >&2; sleep 300",
            deadline,
        )
        .await;
        let notices = notices_until_end(&registry, std::time::Duration::from_secs(40)).await;
        let last = notices.last().expect("an end notice");
        assert_eq!(last.end, Some(MonitorEnd::Deadline(deadline)));
        assert_eq!(
            last.stderr.as_deref(),
            Some("cannot open log"),
            "silent, but it wrote to stderr"
        );
        assert_ne!(registry.status(pid), Some(BgProcessStatus::Running));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stopped_monitor_owes_the_model_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = BgRegistry::new();
        let pid = monitor_with(
            tmp.path(),
            &registry,
            "sleep 30",
            std::time::Duration::from_secs(60),
        )
        .await;
        assert_eq!(registry.running_monitors(), 1);
        assert_eq!(
            registry.kill_as_caller(pid, None),
            crate::child_agent::CancelOutcome::Cancelled
        );
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(registry.take_monitor_notices().is_empty());
        assert!(!registry.has_monitor_notices());
        assert_eq!(registry.running_monitors(), 0);
    }

    /// The number to check or stop the job of a `job & echo $!` by: the PID
    /// it `printed`, or on Linux, where that one counts only inside the
    /// sandbox, the job's group.
    fn job_pid(registry: &BgRegistry, printed: u32) -> u32 {
        if cfg!(target_os = "linux") {
            started_group(registry)
        } else {
            printed
        }
    }

    /// The first number in a call's output: the PID an `echo $!` printed.
    fn first_pid(out: &ShellOutput) -> u32 {
        let text = out
            .full_output
            .clone()
            .unwrap_or_else(|| out.summary.clone());
        text.split(|c: char| !c.is_ascii_digit())
            .filter_map(|w| w.parse().ok())
            .find(|n: &u32| *n > 1)
            .unwrap_or_else(|| panic!("no PID in {text}"))
    }

    /// What a finished command left running is Koda's, as in Codex: it keeps
    /// running, the result says so, and it shows as a background process.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_finished_command_hands_its_background_jobs_to_koda() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = BgRegistry::new();
        // The job waits for the file `go`, which the test creates once it
        // has seen the job running: a job that slept a second could be gone
        // before a busy runner got that far.
        let command = "(while [ ! -e go ]; do sleep 0.05; done; touch survived) > /dev/null 2>&1 &";
        let result = run_with(
            tmp.path(),
            &registry,
            serde_json::json!({ "command": command }),
        )
        .await;
        assert!(result.success, "{}", result.summary);
        assert!(
            result.summary.contains("left processes running"),
            "{}",
            result.summary
        );
        let snap = registry.snapshot();
        assert_eq!(snap.len(), 1, "{snap:?}");
        assert_eq!(snap[0].status, BgProcessStatus::Running);

        std::fs::write(tmp.path().join("go"), "").unwrap();
        until("survived", || tmp.path().join("survived").exists()).await;
        // Once nothing in the group is left, the entry has exited.
        until("exited", || {
            matches!(
                registry.snapshot()[0].status,
                BgProcessStatus::Exited { .. }
            )
        })
        .await;
    }

    /// Koda's background processes stop with the thread, taken-over ones too.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn left_running_jobs_stop_when_the_thread_ends() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = BgRegistry::new();
        // The job waits for the file `go`, which the test creates only once
        // the thread's end has stopped it: a job that slept a second could
        // touch its file before a busy runner had ended the thread.
        let command = "(while [ ! -e go ]; do sleep 0.05; done; touch too_late) > /dev/null 2>&1 &";
        run_with(
            tmp.path(),
            &registry,
            serde_json::json!({ "command": command }),
        )
        .await;
        let group = registry.snapshot().first().expect("the job is Koda's").pid;
        drop(registry);
        until("stopped", || {
            !koda_sandbox::process_group::group_alive(group)
        })
        .await;
        std::fs::write(tmp.path().join("go"), "").unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert!(!tmp.path().join("too_late").exists());
    }

    /// A job that keeps the call's output pipe open doesn't hold the call
    /// until its timeout: the call ends when its shell does. `kill -0` and
    /// `kill` then work on the job ([`job_pid`]), without asking.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_job_holding_the_pipe_doesnt_hold_the_call() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = BgRegistry::new();
        let started = std::time::Instant::now();
        let result = run_with(
            tmp.path(),
            &registry,
            serde_json::json!({ "command": "sleep 300 & echo $!", "timeout": 50 }),
        )
        .await;
        // 25 s against the call's 50 s timeout: the call's graces after its
        // shell exits and a busy runner fit in it, and a call the job held
        // until the timeout still doesn't.
        assert!(
            started.elapsed() < std::time::Duration::from_secs(25),
            "{:?}",
            started.elapsed()
        );
        assert!(result.success, "{}", result.summary);
        let pid = job_pid(&registry, first_pid(&result));
        let group = started_group(&registry);

        let check = run_with(
            tmp.path(),
            &registry,
            serde_json::json!({ "command": format!("kill -0 {pid}") }),
        )
        .await;
        assert!(
            check.summary.contains(&format!("{pid} is running")),
            "{}",
            check.summary
        );
        let stop = run_with(
            tmp.path(),
            &registry,
            serde_json::json!({ "command": format!("kill {pid}") }),
        )
        .await;
        assert!(
            stop.summary.contains("Stopped background process"),
            "{}",
            stop.summary
        );
        until("stopped", || {
            !koda_sandbox::process_group::group_alive(group)
        })
        .await;
    }

    /// `server & echo $!` run with background=true: the shell Koda started
    /// exits at once, but the server is in its group, so the entry stays
    /// running and the server ([`job_pid`]) is Koda's to check.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_background_shell_that_exits_keeps_its_jobs_koda_s() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = BgRegistry::new();
        let log = tmp.path().join("pid");
        let command = format!("sleep 30 > /dev/null 2>&1 & echo $! > {}", log.display());
        let started = run_with(
            tmp.path(),
            &registry,
            serde_json::json!({ "command": command, "background": true }),
        )
        .await;
        // Why it isn't running, should a check below find it so.
        let why = || background_report(&registry, &started);
        let pid = || {
            std::fs::read_to_string(&log)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
        };
        until_or("wrote its PID", || pid().is_some(), why).await;
        let pid = job_pid(&registry, pid().unwrap());
        let group = started_group(&registry);
        let snap = registry.snapshot();
        assert_eq!(snap[0].status, BgProcessStatus::Running, "{}", why());

        let check = run_with(
            tmp.path(),
            &registry,
            serde_json::json!({ "command": format!("kill -0 {pid}") }),
        )
        .await;
        assert!(
            check.summary.contains(&format!("{pid} is running")),
            "{}",
            check.summary
        );
        let stop = run_with(
            tmp.path(),
            &registry,
            serde_json::json!({ "command": format!("kill {pid}") }),
        )
        .await;
        assert!(
            stop.summary.contains("Stopped background process"),
            "{}",
            stop.summary
        );
        until("stopped", || {
            !koda_sandbox::process_group::group_alive(group)
        })
        .await;
    }

    /// A `kill` of Koda's own process inside a longer command gets the hint;
    /// a plain kill, a PID that isn't Koda's, or a PID Koda can't read don't.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_chained_kill_of_koda_s_process_gets_the_hint() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = BgRegistry::new();
        let started = run_with(
            tmp.path(),
            &registry,
            serde_json::json!({ "command": "sleep 30 > /dev/null 2>&1 & echo $!" }),
        )
        .await;
        let pid = job_pid(&registry, first_pid(&started));
        let group = started_group(&registry);
        let pidfile = tmp.path().join("app.pid");
        std::fs::write(&pidfile, format!("{pid}\n")).unwrap();
        let hint = |command: String| {
            own_kill_in_longer_command(
                &serde_json::json!({ "command": command }),
                tmp.path(),
                &registry,
                None,
            )
        };

        for command in [
            format!("kill {pid}; sleep 1; kill -0 {pid} && echo up || echo down"),
            format!("kill -0 {pid} 2>/dev/null && echo alive; cat log.txt"),
            format!("kill $(cat {}); sleep 1; echo done", pidfile.display()),
            format!(
                "curl -s localhost:1/health; kill `cat {}`",
                pidfile.display()
            ),
        ] {
            let text = hint(command.clone()).unwrap_or_else(|| panic!("no hint for {command}"));
            assert!(
                text.starts_with(&format!("Not run: {pid} is Koda's")),
                "{text}"
            );
            assert!(text.contains(&format!("kill {pid}")), "{text}");
        }
        // The signal it names is kept: one that reloads isn't a stop.
        let reload = hint(format!("kill -USR1 {pid}; sleep 1")).unwrap();
        assert!(
            reload.contains(&format!("\"kill -USR1 {pid}\"}} to send SIGUSR1")),
            "{reload}"
        );
        // With two for one process, it is the first.
        let twice = hint(format!("kill {pid}; sleep 2; kill -9 {pid}")).unwrap();
        assert!(
            twice.contains(&format!(
                "without asking: Bash{{command: \"kill {pid}\"}} to stop, or"
            )),
            "{twice}"
        );
        // A plain kill is Koda's to run, not to explain.
        assert_eq!(hint(format!("kill {pid}")), None);
        // A PID that isn't Koda's, alone or beside one that is.
        assert_eq!(hint("kill 1; echo done".into()), None);
        assert_eq!(hint(format!("kill {pid} 1; echo done")), None);
        // A name without a folder is in the thread's, wherever Koda started.
        assert!(hint("echo stopping; kill $(cat app.pid)".into()).is_some());
        // A pipe isn't read: that would wait for whoever writes to it.
        #[cfg(unix)]
        {
            let made = std::process::Command::new("mkfifo")
                .arg(tmp.path().join("pipe.pid"))
                .status();
            assert!(made.unwrap().success());
            assert_eq!(hint("echo stopping; kill $(cat pipe.pid)".into()), None);
        }
        // A PID file that can't be read, or a variable: nothing to go on.
        assert_eq!(hint("kill $(cat /nonexistent/app.pid); echo".into()), None);
        assert_eq!(hint("PID=1; kill $PID; echo".into()), None);
        // No kill at all.
        assert_eq!(hint("echo hi; ls".into()), None);
        // A variable read from the PID file earlier in the command (Haiku,
        // 2026-11-10).
        let with_var = format!(
            "PID=$(cat {}); kill $PID; sleep 1; kill -0 \"$PID\" && echo up || echo down",
            pidfile.display()
        );
        assert!(hint(with_var.clone()).is_some(), "{with_var}");

        // Stopped through Koda, the PID stays known: a check chained after the
        // stop still gets the hint, and the plain check says it's gone.
        let stop = run_with(
            tmp.path(),
            &registry,
            serde_json::json!({ "command": format!("kill {pid}") }),
        )
        .await;
        assert!(
            stop.summary.contains("Stopped background process"),
            "{}",
            stop.summary
        );
        until("stopped", || {
            !koda_sandbox::process_group::group_alive(group)
        })
        .await;
        assert!(
            hint(format!(
                "kill -0 {pid} && echo up || echo down; curl -s localhost:1"
            ))
            .is_some()
        );
        let check = run_with(
            tmp.path(),
            &registry,
            serde_json::json!({ "command": format!("kill -0 {pid}") }),
        )
        .await;
        assert!(
            check.summary.contains(&format!("{pid} is not running")),
            "{}",
            check.summary
        );
    }

    /// A stop that comes just after a command has ended, while Koda looks
    /// whether it left something running, ends what it left. Nobody had it
    /// then, and it outlived the thread and Koda.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_as_a_command_ends_takes_the_job_it_left() {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args(["-c", "sleep 600 & true"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        process_group::isolate(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let mut group = ProcessGroup::of(&child);
        let leader = child.id().unwrap();
        child.wait().await.unwrap();
        assert!(process_group::group_alive(leader), "the job never ran");

        let bg = BgRegistry::new();
        let looking = adopt_left_running(
            &mut group,
            &bg,
            "sleep 600 & true",
            None,
            bg.disk_guard().watch(leader, []),
        );
        // Polled once, then dropped, as a cancelled call is.
        let looked = tokio::time::timeout(std::time::Duration::ZERO, looking).await;
        assert!(looked.is_err(), "it didn't wait: {looked:?}");
        drop(group);
        until("the job ended", || !process_group::group_alive(leader)).await;
    }

    /// The one entry in `registry`: the group a test's call left running.
    fn started_group(registry: &BgRegistry) -> u32 {
        registry.snapshot()[0].pid
    }

    /// A pipeline whose upstream dies a moment after the shell isn't "left
    /// running".
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_pipeline_that_finishes_leaves_nothing_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = BgRegistry::new();
        let result = run_with(
            tmp.path(),
            &registry,
            serde_json::json!({ "command": "yes | head -1" }),
        )
        .await;
        assert!(result.success, "{}", result.summary);
        assert!(
            !result.summary.contains("left processes running"),
            "{}",
            result.summary
        );
        assert!(registry.snapshot().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_reading_stdin_sees_end_of_file() {
        let tmp = tempfile::tempdir().unwrap();
        let args = serde_json::json!({ "command": "cat; echo done" });
        let result = run_in(tmp.path(), &args).await.unwrap();
        assert!(result.success, "{}", result.summary);
        assert!(result.full_output.unwrap().contains("done"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn background_spawn_returns_pid() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = BgRegistry::new();
        let args = serde_json::json!({"command": "sleep 60", "background": true});
        let result = run_shell_command(
            tmp.path(),
            &args,
            256,
            &registry,
            None,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            None,
            false,
            None,
        )
        .await
        .unwrap();
        assert!(
            result.summary.contains("Background process started"),
            "{}",
            result.summary
        );
        assert!(result.summary.contains("PID:"), "{}", result.summary);
        assert!(result.summary.contains("kill"), "{}", result.summary);
        assert!(
            result.full_output.is_none(),
            "background has no full_output"
        );
        assert_eq!(registry.len(), 1);
        assert!(
            !result.summary.contains("timeout was ignored"),
            "{}",
            result.summary
        );
    }

    /// The output of a background command is kept in memory, stdout and
    /// stderr both, and `WriteStdin`'s read returns it; a passed timeout is
    /// reported as ignored. Before, both streams went to /dev/null and the
    /// result said nothing about either (seen on Ornith: a backgrounded test
    /// run with `timeout: 600` came back with only a PID). Then they went to
    /// a log file in the temp folder, which a sandboxed command could swap
    /// for a link to one of Koda's own files.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn background_output_is_kept_in_memory() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = BgRegistry::new();
        let args = serde_json::json!({
            "command": "echo to-stdout; echo to-stderr >&2",
            "background": true,
            "timeout": 600,
        });
        let result = run_shell_command(
            tmp.path(),
            &args,
            256,
            &registry,
            None,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            None,
            false,
            None,
        )
        .await
        .unwrap();
        assert!(
            result.summary.contains("timeout was ignored"),
            "{}",
            result.summary
        );
        assert!(
            result.summary.contains("WriteStdin{pid: ") && !result.summary.contains("tail -50"),
            "no file to name: {}",
            result.summary
        );
        let pid = started_pid(&result).unwrap_or_else(|| panic!("no PID in {}", result.summary));
        let (output, terminal) = registry.output_as_caller(pid, None).unwrap();
        assert!(terminal.is_none());
        // Both lines are there once the sandboxed shell has run, which a busy
        // runner can take seconds to start: read for up to 30 s.
        let mut text = String::new();
        for _ in 0..60 {
            let read = output.read(std::time::Duration::from_millis(500)).await;
            text.push_str(&read.text());
            if read.closed {
                break;
            }
        }
        assert!(text.contains("to-stdout"), "{text:?}");
        assert!(text.contains("to-stderr"), "{text:?}");
        assert_eq!(
            output.take(),
            crate::tools::bg_output::Output {
                closed: true,
                ..Default::default()
            },
            "read once"
        );
        let all = registry.transcript(pid).unwrap();
        assert!(
            all.contains("to-stdout") && all.contains("to-stderr"),
            "{all:?}"
        );
    }

    /// Phase E of #996 regression: when a sub-agent (caller_spawner =
    /// `Some(N)`) does `Bash{background:true}`, the bg-process entry
    /// must be tagged with the same `Some(N)`. Without this fix, the
    /// entry was hard-coded `None`, which meant the sub-agent's later
    /// `CancelTask` / `WaitTask` (also `Some(N)`) would get
    /// `Forbidden` because `None != Some(N)`.
    ///
    /// We assert at the registry level (`snapshot()` exposes the
    /// `spawner` field) rather than driving CancelTask, because the
    /// scoping check is what this PR fixes — the cancel mechanics are
    /// already covered by `bg_process::tests::kill_as_caller_*`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn background_spawn_tags_entry_with_caller_spawner() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = BgRegistry::new();
        let args = serde_json::json!({"command": "sleep 60", "background": true});
        let _ = run_shell_command(
            tmp.path(),
            &args,
            256,
            &registry,
            None,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            Some(42), // sub-agent invocation id
            false,
            None,
        )
        .await
        .unwrap();

        let snap = registry.snapshot();
        assert_eq!(snap.len(), 1, "one bg process expected");
        assert_eq!(
            snap[0].spawner,
            Some(42),
            "bg-process entry must carry the caller's spawner id so a \
             same-spawner CancelTask doesn't get Forbidden"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn background_false_runs_synchronously() {
        let tmp = tempfile::tempdir().unwrap();
        let args = serde_json::json!({"command": "echo sync", "background": false});
        let result = run_shell_command(
            tmp.path(),
            &args,
            256,
            &bg(),
            None,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            None,
            false,
            None,
        )
        .await
        .unwrap();
        assert!(result.summary.contains("sync"), "{}", result.summary);
        assert!(
            !result.summary.contains("PID:"),
            "foreground should not have PID line: {}",
            result.summary
        );
    }

    #[test]
    fn test_format_summary_short_output() {
        let stdout: Vec<String> = vec!["hello", "world"]
            .into_iter()
            .map(String::from)
            .collect();
        let stderr: Vec<String> = vec![];
        let summary = format_summary(0, &stdout.clone().into(), &stderr.clone().into());
        assert!(summary.contains("Exit code: 0"));
        assert!(summary.contains("stdout: 2 lines"));
        assert!(summary.contains("hello"));
        assert!(summary.contains("world"));
        // Short output should NOT have the RecallContext hint
        assert!(!summary.contains("RecallContext"));
    }

    /// `n` numbered lines of about 70 bytes each.
    fn numbered_lines(n: usize) -> Vec<String> {
        (1..=n)
            .map(|i| format!("line {i:05} {}", "x".repeat(60)))
            .collect()
    }

    #[test]
    fn test_format_summary_moderate_output_is_whole() {
        // Far past the old 20-line tail, well inside the budget: nothing is cut.
        let stdout = numbered_lines(300);
        let summary = format_summary(0, &stdout.clone().into(), &Printed::default());
        assert!(summary.contains("--- stdout (300 lines) ---"));
        assert!(summary.contains("line 00001 "));
        assert!(summary.contains("line 00150 "));
        assert!(summary.contains("line 00300 "));
        assert!(!summary.contains("truncated"));
        assert!(!summary.contains("RecallContext"));
    }

    #[test]
    fn test_format_summary_long_stdout_keeps_head_and_tail() {
        let stdout = numbered_lines(2000);
        let summary = format_summary(0, &stdout.clone().into(), &Printed::default());
        // Header names the original size.
        assert!(summary.contains("Warning: truncated output (original token count:"));
        assert!(summary.contains("Total output lines: 2000"));
        // Head and tail survive, the middle does not.
        assert!(summary.contains("line 00001 "));
        assert!(summary.contains("line 02000 "));
        assert!(!summary.contains("line 01000 "));
        // The marker says which lines are missing, so a follow-up `sed -n`
        // can be aimed at them.
        let marker = summary
            .lines()
            .find(|l| l.contains("lines truncated"))
            .expect("marker line");
        assert!(marker.contains("of 2000"), "{marker}");
        assert!(summary.contains("RecallContext"));
        // Stays inside the budget (plus a few hundred bytes of framing).
        assert!(summary.len() < SUMMARY_MAX_BYTES + 500, "{}", summary.len());
    }

    #[test]
    fn test_format_summary_marker_range_matches_omitted_lines() {
        let stdout = numbered_lines(2000);
        let summary = format_summary(0, &stdout.clone().into(), &Printed::default());
        let marker = summary
            .lines()
            .find(|l| l.contains("lines truncated"))
            .unwrap();
        // "…N lines truncated (lines A-B of 2000, ~T tokens)…"
        let range = marker.split("(lines ").nth(1).unwrap();
        let (a, rest) = range.split_once('-').unwrap();
        let (b, _) = rest.split_once(' ').unwrap();
        let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
        // The line just before A and just after B are present; A and B are not.
        assert!(summary.contains(&format!("line {:05} ", a - 1)));
        assert!(summary.contains(&format!("line {:05} ", b + 1)));
        assert!(!summary.contains(&format!("line {a:05} ")));
        assert!(!summary.contains(&format!("line {b:05} ")));
    }

    #[test]
    fn test_format_summary_stderr_first_with_long_stdout() {
        let stdout = numbered_lines(2000);
        let stderr: Vec<String> = vec!["warning: something".into(), "error: boom".into()];
        let summary = format_summary(1, &stdout.clone().into(), &stderr.clone().into());
        assert!(summary.starts_with("Exit code: 1 | stdout: 2000 lines | stderr: 2 lines"));
        let (err_at, out_at) = (
            summary.find("--- stderr (2 lines) ---").unwrap(),
            summary.find("--- stdout (2000 lines) ---").unwrap(),
        );
        assert!(err_at < out_at);
        // Short stderr is complete, and costs stdout almost nothing.
        assert!(summary.contains("warning: something\nerror: boom"));
        assert!(summary.contains("line 00001 "));
        assert!(summary.contains("line 02000 "));
        assert!(summary.contains("Total output lines: 2002"));
    }

    #[test]
    fn test_format_summary_long_stderr_cannot_starve_stdout() {
        let stdout = numbered_lines(10);
        let stderr = numbered_lines(2000);
        let summary = format_summary(2, &stdout.clone().into(), &stderr.clone().into());
        // Stdout fits whole; stderr keeps head and tail.
        assert!(summary.contains("--- stdout (10 lines) ---"));
        assert!(summary.contains("line 00010 "));
        assert!(summary.contains("lines truncated"));
        assert!(summary.len() < SUMMARY_MAX_BYTES + 500, "{}", summary.len());
    }

    #[test]
    fn test_format_summary_both_streams_long_share_budget() {
        let summary = format_summary(
            1,
            &numbered_lines(2000).into(),
            &numbered_lines(2000).into(),
        );
        assert_eq!(summary.matches("lines truncated").count(), 2);
        assert!(summary.len() < SUMMARY_MAX_BYTES + 800, "{}", summary.len());
    }

    /// Past the capture cap the end of the output is kept too: a long test
    /// run's result line was what the model never saw.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_long_output_keeps_its_last_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let out = run_shell_command(
            tmp.path(),
            &serde_json::json!({"command": "seq 1 5000; echo 'test result: FAILED. 1 failed' >&2"}),
            50,
            &bg(),
            None,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            None,
            false,
            None,
        )
        .await
        .unwrap();
        let s = &out.summary;
        assert!(s.contains("\n1\n2\n"), "the start: {s}");
        assert!(s.contains("\n5000"), "the last line: {s}");
        assert!(s.contains("test result: FAILED"), "stderr's end: {s}");
        assert!(s.contains("lines not kept \u{2026}]"), "the marker: {s}");
        assert!(s.contains("lines from the middle were not kept"), "{s}");
        assert!(!s.contains("\n2500\n"), "the middle is dropped: {s}");
    }

    /// The header says how many lines a command printed, not how many of them
    /// were kept, and the marker numbers the ones it leaves out as printed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_line_count_is_of_what_was_printed() {
        // Lines so long that those that are kept don't all fit in the summary.
        let command = format!(
            "seq 1 5000 | sed 's/$/ {}/'; printf 'x\\ny\\nz'",
            "-".repeat(200)
        );
        let out = run_with(
            Path::new("/tmp"),
            &bg(),
            serde_json::json!({ "command": command }),
        )
        .await;
        let s = &out.summary;
        assert!(s.contains("stdout: 5003 lines | stderr: 0 lines"), "{s}");
        assert!(s.contains("--- stdout (5003 lines) ---"), "{s}");
        assert!(s.contains("Total output lines: 5003"), "{s}");
        // The last line before the marker and the first one after it.
        let marker = s
            .lines()
            .position(|l| l.contains("lines truncated"))
            .unwrap();
        let line = |at: usize| s.lines().nth(at).unwrap();
        let number = |at: usize| {
            line(at)
                .split(' ')
                .next()
                .unwrap()
                .parse::<usize>()
                .unwrap()
        };
        let (last, next) = (number(marker - 1), number(marker + 1));
        assert!(
            line(marker).contains(&format!("(lines {}-{} of 5003", last + 1, next - 1)),
            "{} after {last}, before {next}",
            line(marker)
        );
    }

    /// Everything `pipe` gives, as a command's stdout.
    async fn read_all(pipe: impl AsyncRead + Send + Unpin + 'static) -> Printed {
        let mut streams = Streams {
            stdout: Stream::new(pipe),
            stderr: Stream::new(tokio::io::empty()),
            max_lines: 100,
            collected_lines: 0,
            collected_bytes: 0,
            output: BgOutput::new(2),
        };
        streams.read(None).await.unwrap();
        streams.captured().stdout
    }

    /// A line without an end is kept up to the limits, like many short ones:
    /// its start and its end.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_endless_line_stays_within_the_limits() {
        let mut stream = Stream::new(tokio::io::repeat(b'a'));
        assert!(stream.next().await.unwrap());
        assert_eq!(stream.line.len(), LINE_PIECE_BYTES);

        let most = MAX_COLLECT_BYTES + CAPTURE_TAIL_BYTES + LINE_PIECE_BYTES;
        let printed = read_all(
            tokio::io::repeat(b'a')
                .take(3 * most as u64)
                .chain(&b"the end\nlast"[..]),
        )
        .await;
        assert_eq!(printed.total, 2);
        assert_eq!(printed.bytes, 3 * most + 12);
        assert!(lines_cost(&printed.lines) <= most + 100);
        assert_eq!(
            printed.lines.len(),
            4,
            "start, marker, end and the next line"
        );
        assert!(printed.lines[2].ends_with("aathe end"));
        let summary = format_summary(0, &printed, &Printed::default());
        assert!(
            summary.contains("aa…[line cut]\n…truncated…\n"),
            "{summary}"
        );
        assert!(
            summary.ends_with("RecallContext can search it."),
            "{summary}"
        );
    }

    /// A long line read in pieces is one line, as it was printed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_line_read_in_pieces_is_whole() {
        // Two and three bytes a character, so that some piece ends in one.
        let line = "é€".repeat(LINE_PIECE_BYTES / 2);
        // And one that ends between the two bytes of a line end.
        let cut = "x".repeat(LINE_PIECE_BYTES - 1);
        let text = format!("first\n{line}\r\n{cut}\r\nlast\n");
        let printed = read_all(std::io::Cursor::new(text)).await;
        assert_eq!(printed.total, 4);
        assert!(printed.lines == ["first", &line, &cut, "last"]);
    }

    #[test]
    fn a_tail_keeps_a_rolling_window_of_the_last_lines() {
        let mut tail = Tail::default();
        for i in 0..250 {
            tail.keep(format!("l{i}"), false);
        }
        let mut lines = vec!["head".to_string()];
        assert_eq!(tail.finish(&mut lines), 150);
        assert_eq!(lines[1], "[\u{2026} 150 lines not kept \u{2026}]");
        assert_eq!(lines[2], "l150");
        assert_eq!(lines.last().unwrap(), "l249");
        assert_eq!(lines.len(), 2 + CAPTURE_TAIL_LINES);
        // Under the window: kept whole, no marker.
        let mut tail = Tail::default();
        tail.keep("only".into(), false);
        let mut lines = Vec::new();
        assert_eq!(tail.finish(&mut lines), 0);
        assert_eq!(lines, vec!["only"]);
    }

    #[test]
    fn test_format_summary_says_when_capture_stopped_early() {
        // Few enough lines to fit the budget, but the collection cap dropped
        // 99,744 more: the model must not read this as the whole output.
        let mut lines = numbered_lines(256);
        lines.insert(156, "[… 99744 lines not kept …]".into());
        let printed = Printed {
            total: 100_000,
            dropped: 99_744,
            gap: Some(156),
            ..lines.into()
        };
        let summary = format_summary(0, &printed, &Printed::default());
        assert!(summary.contains("99744 lines from the middle were not kept"));
        assert!(summary.contains("stdout: 100000 lines"), "{summary}");
        assert!(
            summary.contains("--- stdout (100000 lines) ---"),
            "{summary}"
        );
        assert!(summary.contains("narrow the command"));
        // Nothing dropped, nothing cut: no warning at all.
        assert!(
            !format_summary(0, &numbered_lines(256).into(), &Printed::default())
                .contains("Warning")
        );
    }

    #[test]
    fn test_format_summary_single_huge_line_is_clipped_in_the_middle() {
        let blob = format!("START{}END", "z".repeat(200_000));
        let summary = format_summary(0, &vec![blob].into(), &Printed::default());
        assert!(summary.contains("START"));
        assert!(summary.contains("END"));
        assert!(summary.contains("bytes of this line truncated"));
        assert!(summary.len() < SUMMARY_MAX_BYTES + 500, "{}", summary.len());
    }

    #[test]
    fn test_format_summary_huge_lines_on_both_ends_still_show_something() {
        let big = |c: &str| c.repeat(100_000);
        let stdout = vec![big("a"), "middle".to_string(), big("b")];
        let summary = format_summary(0, &stdout.clone().into(), &Printed::default());
        assert!(summary.contains("[line cut]"));
        assert!(summary.contains("lines truncated (lines 2-2 of 3"));
        assert!(!summary.contains("middle"));
        assert!(summary.len() < SUMMARY_MAX_BYTES + 500, "{}", summary.len());
    }

    #[test]
    fn test_format_summary_multibyte_text_cuts_on_char_boundaries() {
        // 3-byte characters, so budget-sized byte cuts land mid-character.
        let stdout: Vec<String> = (0..4000)
            .map(|i| format!("行{i} {}", "你".repeat(10)))
            .collect();
        let summary = format_summary(0, &stdout.clone().into(), &Printed::default());
        assert!(summary.contains("lines truncated"));
        let blob = vec!["你".repeat(50_000)];
        assert!(
            format_summary(0, &blob.clone().into(), &Printed::default())
                .contains("bytes of this line truncated")
        );
    }

    #[test]
    fn test_format_full_output_includes_everything() {
        let stdout: Vec<String> = (0..100).map(|i| format!("line {i}")).collect();
        let stderr: Vec<String> = vec!["err1".into(), "err2".into()];
        let full = format_full_output(1, &stdout, &stderr, DEFAULT_MAX_FULL_OUTPUT_BYTES);
        assert!(full.contains("Exit code: 1"));
        assert!(full.contains("line 0"));
        assert!(full.contains("line 99"));
        assert!(full.contains("err1"));
        assert!(full.contains("err2"));
    }

    #[test]
    fn test_format_full_output_capped_at_2mb() {
        // Each line is ~16 bytes; 200K lines ≈ 3.2 MB → should truncate.
        let stdout: Vec<String> = (0..200_000).map(|i| format!("line {i}: padding")).collect();
        let full = format_full_output(0, &stdout, &[], DEFAULT_MAX_FULL_OUTPUT_BYTES);
        assert!(full.len() <= 2 * 1024 * 1024 + 50); // 2MB + truncation message
        assert!(full.contains("truncated at 2MB"));
    }

    /// Phase 5 PR-8 of #934: the policy-supplied `max_output_bytes`
    /// overrides the historical 2 MB default. Pins the contract that
    /// `format_full_output` honors its `max_bytes` parameter and
    /// surfaces the actual cap in the truncation marker (so the model
    /// + human reading the DB can always tell where output stopped).
    #[test]
    fn format_full_output_cap_inside_a_character_does_not_panic() {
        let header = "Exit code: 0\n\n--- stdout ---\n".len();
        for character in ["é", "界", "🐻"] {
            for inside in 1..character.len() {
                let cap = 4 * 1024;
                let line = "x".repeat(cap - header - inside) + character;
                let full = format_full_output(0, &[line], &[], cap);
                assert!(full.contains("truncated at 4KB"), "{character} {inside}");
            }
        }
    }

    #[test]
    fn format_full_output_honors_explicit_cap() {
        // Tight 4KB cap; the marker should show "4KB", and total output
        // length must not exceed the cap + a small marker overhead.
        let stdout: Vec<String> = (0..2000).map(|i| format!("line {i}: padding")).collect();
        let cap = 4 * 1024;
        let full = format_full_output(0, &stdout, &[], cap);
        assert!(
            full.len() <= cap + 50,
            "output {} should fit within cap {} + marker",
            full.len(),
            cap
        );
        assert!(
            full.contains("truncated at 4KB"),
            "truncation marker should name the actual cap, got: {}",
            full.lines().last().unwrap_or("")
        );
    }

    /// `format_byte_cap` formats round MB / KB cleanly so the truncation
    /// marker is human-legible for the common cases (2 MB default,
    /// future per-trust-mode caps that'll likely be round numbers).
    /// Falls back to raw bytes for anything weird so the marker is
    /// always exact, never lossy.
    #[test]
    fn format_byte_cap_renders_round_units() {
        assert_eq!(format_byte_cap(2 * 1024 * 1024), "2MB");
        assert_eq!(format_byte_cap(4 * 1024), "4KB");
        assert_eq!(format_byte_cap(1500), "1500 bytes");
        assert_eq!(format_byte_cap(0), "0 bytes");
    }

    #[test]
    fn test_shell_output_has_full_output() {
        // Verify ShellOutput struct works correctly
        let so = ShellOutput {
            summary: "Exit code: 0".into(),
            full_output: Some("full output here".into()),
            success: true,
            exit_code: Some(0),
        };
        assert_eq!(so.summary, "Exit code: 0");
        assert_eq!(so.full_output.unwrap(), "full output here");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collection_keeps_the_first_lines_and_the_last_past_the_cap() {
        let tmp = tempfile::tempdir().unwrap();
        // 500 lines, collection capped at 10: the first 10, a marker for the
        // 390 in the middle, and the last 100.
        let args = serde_json::json!({
            "command": "seq 1 500"
        });
        let result = run_shell_command(
            tmp.path(),
            &args,
            10,
            &bg(),
            None,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            None,
            false,
            None,
        )
        .await
        .unwrap();
        // What it printed, not what was kept.
        assert!(
            result.summary.contains("stdout: 500 lines"),
            "{}",
            result.summary
        );
        let full = result.full_output.unwrap();
        assert!(
            full.contains("\n10\n[\u{2026} 390 lines not kept \u{2026}]\n401\n"),
            "{full}"
        );
        assert!(full.ends_with("\n500"), "{full}");
        assert!(!full.contains("\n200\n"), "the middle isn't kept: {full}");
    }

    /// A timeout cut to the ceiling says so; one within it doesn't.
    #[test]
    fn a_cut_timeout_says_so() {
        let cut = moved_message(MAX_TIMEOUT_SECS, Some(900), 7, None);
        assert!(cut.contains("within its 600s timeout"), "{cut}");
        assert!(cut.contains("900s was asked for"), "{cut}");
        let within = moved_message(30, Some(30), 7, None);
        assert!(!within.contains("asked for"), "{within}");
    }

    /// Only the main thread's model is told of an exit; a sub-agent has to
    /// wait for it.
    #[test]
    fn a_sub_agent_is_told_to_wait_for_a_moved_command() {
        let main = moved_message(120, None, 7, None);
        assert!(main.contains("You'll be told when it exits"), "{main}");
        let sub_agent = moved_message(120, None, 7, Some(1));
        assert!(!sub_agent.contains("told when it exits"), "{sub_agent}");
        assert!(
            sub_agent.contains("wait for it with WriteStdin{pid: 7"),
            "{sub_agent}"
        );
    }

    /// A limit that ran out while the user was asked would take the command
    /// from its question.
    #[tokio::test(start_paused = true)]
    async fn the_time_limit_stands_still_while_the_user_is_asked() {
        use std::time::Duration;
        let asking = tokio::sync::watch::Sender::new(0);
        let start = tokio::time::Instant::now();
        let limit = tokio::spawn(time_up(Duration::from_secs(120), Some(asking.subscribe())));
        tokio::time::sleep(Duration::from_secs(100)).await;
        asking.send_replace(1);
        tokio::time::sleep(Duration::from_secs(3_600)).await;
        assert!(!limit.is_finished());
        asking.send_replace(0);
        limit.await.unwrap();
        assert_eq!(start.elapsed().as_secs(), 3_720);
    }

    #[test]
    fn a_moved_command_gets_the_limit_or_what_is_left_of_its_timeout() {
        let limit = |asked| {
            moved_limit(
                std::time::Duration::from_secs(1800),
                asked,
                MAX_TIMEOUT_SECS,
            )
            .as_secs()
        };
        for (asked, expected) in [
            (None, 1800),
            (Some(900), 1800),
            (Some(3600), 3000),
            (Some(100_000), MAX_BACKGROUND_LIMIT.as_secs()),
        ] {
            assert_eq!(limit(asked), expected, "asked for {asked:?}");
        }
    }

    #[test]
    fn test_timeout_capped_at_max() {
        // Mirrors the precedence formula in `run_shell_command` so a
        // refactor here forces a refactor there (and vice versa).
        let args = serde_json::json!({"command": "echo hi", "timeout": 99999});
        let policy = koda_sandbox::SandboxPolicy::strict_default();
        let t = args["timeout"]
            .as_u64()
            .or(policy.limits.wall_time_secs)
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .min(MAX_TIMEOUT_SECS);
        assert_eq!(t, MAX_TIMEOUT_SECS);
    }

    // Phase 5 PR-3 of #934: timeout precedence is
    //   arg > policy.limits.wall_time_secs > DEFAULT_TIMEOUT_SECS
    // Each rung is pinned by its own test so a regression in one
    // (e.g. swapping arg and policy precedence — letting a per-agent
    // policy override an explicit per-call deadline) names the bug.

    #[test]
    fn timeout_precedence_arg_beats_policy() {
        let args = serde_json::json!({"command": "x", "timeout": 42});
        let mut policy = koda_sandbox::SandboxPolicy::strict_default();
        policy.limits.wall_time_secs = Some(120);
        let t = args["timeout"]
            .as_u64()
            .or(policy.limits.wall_time_secs)
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .min(MAX_TIMEOUT_SECS);
        assert_eq!(
            t, 42,
            "explicit per-call timeout must win over policy default"
        );
    }

    #[test]
    fn timeout_precedence_policy_beats_legacy_default() {
        let args = serde_json::json!({"command": "x"}); // no timeout arg
        let mut policy = koda_sandbox::SandboxPolicy::strict_default();
        policy.limits.wall_time_secs = Some(45);
        let t = args["timeout"]
            .as_u64()
            .or(policy.limits.wall_time_secs)
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .min(MAX_TIMEOUT_SECS);
        assert_eq!(
            t, 45,
            "policy-supplied wall_time_secs must beat the legacy DEFAULT_TIMEOUT_SECS const"
        );
    }

    #[test]
    fn timeout_precedence_legacy_default_when_arg_and_policy_absent() {
        let args = serde_json::json!({"command": "x"});
        let policy = koda_sandbox::SandboxPolicy::strict_default(); // wall_time_secs = None
        let t = args["timeout"]
            .as_u64()
            .or(policy.limits.wall_time_secs)
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .min(MAX_TIMEOUT_SECS);
        assert_eq!(t, DEFAULT_TIMEOUT_SECS, "fallback chain bottom rung");
    }

    #[test]
    fn timeout_max_ceiling_clamps_policy_too() {
        // Defense against "sub-agent gets a generous wall_time policy
        // and bypasses the global DoS ceiling". The ceiling must clamp
        // *all* sources, not just user-supplied args.
        let args = serde_json::json!({"command": "x"});
        let mut policy = koda_sandbox::SandboxPolicy::strict_default();
        policy.limits.wall_time_secs = Some(99_999);
        let t = args["timeout"]
            .as_u64()
            .or(policy.limits.wall_time_secs)
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .min(MAX_TIMEOUT_SECS);
        assert_eq!(
            t, MAX_TIMEOUT_SECS,
            "policy can't widen its own deadline past the hard DoS ceiling"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn streaming_emits_lines_to_sink() {
        use std::sync::{Arc, Mutex};

        /// Collects ToolOutputLine events for testing.
        #[derive(Debug, Default)]
        struct CaptureSink {
            lines: Mutex<Vec<(String, bool)>>,
        }
        impl crate::engine::EngineSink for CaptureSink {
            fn emit(&self, event: EngineEvent) {
                if let EngineEvent::ToolOutputLine {
                    line, is_stderr, ..
                } = event
                {
                    self.lines.lock().unwrap().push((line, is_stderr));
                }
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let sink = Arc::new(CaptureSink::default());
        let args = serde_json::json!({
            "command": "echo alpha && echo bravo && echo charlie >&2"
        });
        let result = run_shell_command(
            tmp.path(),
            &args,
            256,
            &bg(),
            Some((sink.as_ref(), "test_id")),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            None,
            false,
            None,
        )
        .await
        .unwrap();

        // Summary should contain the output
        assert!(result.summary.contains("alpha"));
        assert!(result.summary.contains("bravo"));
        assert!(result.summary.contains("charlie"));

        // Full output should contain everything
        let full = result.full_output.unwrap();
        assert!(full.contains("alpha"));
        assert!(full.contains("bravo"));
        assert!(full.contains("charlie"));

        // Streaming lines should have been emitted
        let lines = sink.lines.lock().unwrap();
        assert!(
            lines.len() >= 3,
            "Expected at least 3 streamed lines, got {}: {lines:?}",
            lines.len()
        );

        // At least one stdout and one stderr line
        assert!(lines.iter().any(|(_, is_stderr)| !is_stderr));
        assert!(lines.iter().any(|(_, is_stderr)| *is_stderr));
    }

    // ── What the model is told of a refusal ──────────────────────────────

    /// The hints a command that wrote `output` gets, to stdout or to stderr
    /// alike.
    #[track_caller]
    fn hints(exit_code: i32, output: &str, approvable: bool) -> Vec<String> {
        let lines: Vec<String> = output.lines().map(String::from).collect();
        let mut to_stdout = Captured {
            stdout: lines.clone().into(),
            ..Captured::default()
        };
        let mut to_stderr = Captured {
            stderr: lines.clone().into(),
            ..Captured::default()
        };
        hint_at_refusal(exit_code, &mut to_stdout, approvable);
        hint_at_refusal(exit_code, &mut to_stderr, approvable);
        let added = to_stderr.stderr.lines.split_off(lines.len());
        assert_eq!(to_stdout.stderr.lines, added, "{output}");
        added
    }

    /// A refusal is followed by the way out of the sandbox where someone can
    /// approve it, and by what to do instead where nobody can. A command that
    /// succeeded, or failed for another reason, gets no hint.
    #[test]
    fn a_refusal_is_followed_by_what_the_model_can_do() {
        let ssh = "ssh: connect to host 192.168.10.50 port 2222: Operation not permitted";
        let node = "Error: connect EPERM 192.168.10.50:2222 - Local (0.0.0.0:0)";
        let git = "open .git/HEAD.lock: '.git/HEAD.lock': operation not permitted";
        let busy = "error: could not write config file .git/config: Device or resource busy";
        let gone = "bwrap: Can't bind mount /oldroot/p/x/.git on /newroot/p/x/.git: Unable to \
                    remount destination: No such file or directory";
        let find = "find: /root: Permission denied";
        for (exit_code, output, approvable, hint) in [
            (128, ssh, true, &[OUTSIDE_SANDBOX_HINT][..]),
            (128, ssh, false, &[NO_WAY_OUT_HINT]),
            (1, node, true, &[OUTSIDE_SANDBOX_HINT]),
            (1, git, true, &[OUTSIDE_SANDBOX_HINT, GIT_READ_ONLY_HINT]),
            (4, busy, true, &[OUTSIDE_SANDBOX_HINT, GIT_READ_ONLY_HINT]),
            (1, gone, true, &[NOT_STARTED_HINT]),
            (1, &format!("running\n{gone}"), true, &[]),
            (0, find, true, &[]),
            (101, "error[E0308]: mismatched types", true, &[]),
        ] {
            assert_eq!(hints(exit_code, output, approvable), hint, "{output}");
        }
    }

    /// Leaving the sandbox gives a command no terminal, so a refusal of
    /// `/dev/tty` names what does, unless something else was refused too.
    #[test]
    fn a_refused_terminal_points_to_tty() {
        let refused = "sh: line 1: /dev/tty: Operation not permitted";
        assert_eq!(hints(1, refused, true), [NO_TERMINAL_HINT]);
        let both = format!("{refused}\ntouch: /etc/passwd: Operation not permitted");
        assert_eq!(hints(1, &both, true), [OUTSIDE_SANDBOX_HINT]);
    }

    /// An approved `outside_sandbox` call runs without the sandbox's proxy,
    /// so it reaches what the user's own shell would, with the environment
    /// still scrubbed; the same command in the sandbox gets the proxy
    /// variables.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn outside_sandbox_runs_without_the_proxy() {
        use serde_json::json;
        let project = tempfile::tempdir().unwrap();
        let run = |outside: bool| {
            let project = project.path().to_path_buf();
            async move {
                run_shell_command(
                    &project,
                    &json!({
                        "command": "echo \"proxy=[$HTTPS_PROXY][$ALL_PROXY] env=[$CARGO_MANIFEST_DIR]\"",
                        "outside_sandbox": outside,
                    }),
                    500,
                    &bg(),
                    None,
                    &crate::trust::TrustMode::Auto,
                    &koda_sandbox::SandboxPolicy::strict_default(),
                    crate::sandbox::stand_in_proxy(31415),
                    Some(31416),
                    None,
                    false,
 None,
                )
                .await
                .unwrap()
                .summary
            }
        };
        let outside = run(true).await;
        assert!(outside.contains("proxy=[][]"), "{outside}");
        // The environment scrub still applies outside the sandbox: cargo
        // sets this for the test process, and it isn't on the allowlist.
        assert!(outside.contains("env=[]"), "{outside}");
        let inside = run(false).await;
        let inside = crate::sandbox::with_proxy_port(inside.as_bytes(), 31415);
        assert!(inside.contains("127.0.0.1:31415"), "{inside}");
    }

    /// The project directory the helpers below run commands in. It lives as
    /// long as the test process, because a background command needs it after
    /// the call that starts it returns: on Linux the command is
    /// `bwrap --bind <project> <project> …`, and bwrap mounts the directory
    /// only after `spawn` has returned. A directory made for the one call,
    /// `tempdir().unwrap().path()`, is deleted when that statement ends, and
    /// now and then bwrap found it gone, exited 1 ("Can't bind mount …: No
    /// such file or directory"), and a `sleep 60` read as not running.
    fn project() -> &'static Path {
        static PROJECT: std::sync::LazyLock<tempfile::TempDir> =
            std::sync::LazyLock::new(|| tempfile::tempdir().unwrap());
        PROJECT.path()
    }

    /// Run `command` the way the model would, with a proxy port set so the
    /// proxied profile (the one that restricts loopback) is in force.
    async fn proxied(registry: &BgRegistry, command: &str, background: bool) -> ShellOutput {
        run_shell_command(
            project(),
            &serde_json::json!({"command": command, "background": background}),
            256,
            registry,
            None,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            crate::sandbox::stand_in_proxy(9),
            None,
            None,
            false,
            None,
        )
        .await
        .unwrap()
    }

    /// A dev server Koda starts in the background is reachable from a later
    /// sandboxed command; a server Koda didn't start, on another localhost
    /// port, still isn't. Before, both were refused.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_sandboxed_command_reaches_only_koda_s_own_background_server() {
        if !crate::sandbox::is_available()
            || std::process::Command::new("python3")
                .arg("--version")
                .output()
                .is_err()
        {
            koda_sandbox::skip_test(format_args!("needs the seatbelt backend and python3"));
            return;
        }
        let registry = BgRegistry::new();
        let theirs = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let their_port = theirs.local_addr().unwrap().port();

        // Port 0: the server picks a free port and says which, so no other
        // test can take it between a check and the bind. `-u` writes that
        // line to the log at once instead of when a buffer fills.
        // socketserver's TCPServer rather than `python3 -m http.server`,
        // whose HTTPServer looks up the host's name (socket.getfqdn) before
        // it prints: a reverse DNS lookup that has stalled past this test's
        // 30 s on CI's macOS runners.
        let started = proxied(
            &registry,
            "python3 -u -c 'import http.server as h, socketserver as s; \
             srv = s.TCPServer((\"127.0.0.1\", 0), h.SimpleHTTPRequestHandler); \
             print(\"Serving HTTP on 127.0.0.1 port\", srv.server_address[1], flush=True); \
             srv.serve_forever()'",
            true,
        )
        .await;
        let pid = started_pid(&started).unwrap_or_else(|| panic!("no PID in {}", started.summary));
        // A busy CI runner can take a while to start Python in the sandbox.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let port = loop {
            let text = registry.transcript(pid).unwrap_or_default();
            let announced = text
                .split("port ")
                .nth(1)
                .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
                .and_then(|n| n.parse::<u16>().ok());
            if let Some(port) = announced
                && registry.listening_ports().await.contains(&port)
            {
                break port;
            }
            if std::time::Instant::now() >= deadline {
                let lsof_started = std::time::Instant::now();
                let ports = registry.listening_ports().await;
                panic!(
                    "server never seen listening. Log:\n{text}\nprocesses: {:?}\n\
                     listening ports {ports:?}, found in {:?}",
                    registry
                        .snapshot()
                        .iter()
                        .map(|s| (s.pid, s.status))
                        .collect::<Vec<_>>(),
                    lsof_started.elapsed(),
                );
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        };
        assert!(!registry.listening_ports().await.contains(&their_port));

        let reach = |port: u16| {
            format!(
                "curl -s --noproxy '*' -o /dev/null -w 'code=%{{http_code}}' http://127.0.0.1:{port}/"
            )
        };
        let own = proxied(&registry, &reach(port), false).await;
        assert!(own.summary.contains("code=200"), "{}", own.summary);
        let other = proxied(&registry, &reach(their_port), false).await;
        assert!(other.summary.contains("code=000"), "{}", other.summary);

        let pid = registry.snapshot()[0].pid;
        registry.kill(pid);
    }

    /// A background command leads its own process group, so stopping it
    /// stops what it started too, not just the shell.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stopping_a_background_command_stops_its_children() {
        let registry = BgRegistry::new();
        // 71 and 72 s: no other test sleeps that long, so pgrep finds only these.
        // Anchored, so it finds the sleeps and not the shell that runs them.
        let started = proxied(&registry, "sleep 71 & sleep 72; wait", true).await;
        let running = || {
            std::process::Command::new("pgrep")
                .args(["-f", "^sleep 7[12]$"])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).lines().count())
                .unwrap_or(0)
        };
        let alive = || running() > 0;
        // Both children started, so the stop comes after the shell's forks.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while running() < 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "never started\n{}",
                background_report(&registry, &started)
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let pid = registry.snapshot()[0].pid;
        let stop = bash(&registry, &format!("kill {pid}")).await;
        assert!(
            stop.summary.contains("Stopped background process"),
            "{}",
            stop.summary
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while alive() {
            assert!(
                std::time::Instant::now() < deadline,
                "a child outlived the stop"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    /// The commands the description gives for finding a process work where
    /// the model runs them, on a process outside the sandbox: `pgrep`, which
    /// it once named, stopped working when the profile's list of system
    /// services was cut.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_description_s_ways_to_find_a_process_work_in_the_sandbox() {
        if !crate::sandbox::is_available() {
            koda_sandbox::skip_test(format_args!("kernel sandbox not available on this host"));
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let sleeper = tokio::process::Command::new("sleep")
            .arg("600")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let registry = BgRegistry::new();
        for (command, placeholder, value, pid) in [
            (
                "lsof -nP -iTCP:PORT -sTCP:LISTEN",
                "PORT",
                port.as_str(),
                std::process::id(),
            ),
            (
                "lsof -a -c '/REGEX/i' -d cwd",
                "REGEX",
                "nothing by this name|SLEEP",
                sleeper.id().unwrap(),
            ),
        ] {
            let description = &definitions()[0].description;
            assert!(description.contains(command), "{command}: {description}");
            let found = proxied(&registry, &command.replace(placeholder, value), false).await;
            assert!(
                found
                    .summary
                    .split_whitespace()
                    .any(|word| word == pid.to_string()),
                "`{command}` didn't find {pid}: {}",
                found.summary
            );
        }
    }

    #[test]
    fn a_kill_check_may_carry_literal_echoes() {
        let k = kill_command(r#"kill -0 28992 && echo "alive""#).unwrap();
        assert_eq!(k.kill, PlainKill::Check(vec![28992]));
        assert_eq!(k.on_success.as_deref(), Some("alive"));
        assert_eq!(k.on_failure, None);
        let k = kill_command("kill -0 7 && echo 'up' || echo gone now").unwrap();
        assert_eq!(k.on_success.as_deref(), Some("up"));
        assert_eq!(k.on_failure.as_deref(), Some("gone now"));
        assert_eq!(kill_command("kill 7").unwrap().on_success, None);
        // `&&` inside the echo's quotes doesn't split it.
        let k = kill_command("kill -0 7 && echo 'a && b'").unwrap();
        assert_eq!(k.on_success.as_deref(), Some("a && b"));
        // Anything that would make the shell do more runs as written.
        for not_ours in [
            "kill -0 7 && echo $HOME",
            r#"kill -0 7 && echo "$PID""#,
            "kill -0 7 && echo `id`",
            "kill -0 7 && rm -rf x",
            "kill -0 7 && echo a && echo b",
            "kill -0 7; echo done",
            "kill -0 7 && echo a | tee log",
            "echo hi && kill 7",
        ] {
            assert_eq!(kill_command(not_ours), None, "{not_ours}");
        }
    }

    /// The check models write, `kill -0 PID && echo alive`, is Koda's to run
    /// too: it asked in Auto as a destructive `kill`, and the sandbox refused
    /// the signal.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn koda_runs_a_chained_check_on_its_own_background_process() {
        let registry = BgRegistry::new();
        let (pid, started) = start_in_background(&registry, "sleep 60").await;
        // Why it isn't running, should the check find it so.
        let why = || background_report(&registry, &started);
        let check = format!(r#"kill -0 {pid} && echo "alive" || echo "gone""#);
        let args = serde_json::json!({"command": check});
        assert!(signals_only_own_background(&args, &registry, None));
        let up = bash(&registry, &check).await;
        assert!(up.success, "{}\n{}", up.summary, why());
        assert!(
            up.summary.contains("is running"),
            "{}\n{}",
            up.summary,
            why()
        );
        assert!(up.summary.contains("\nalive"), "{}\n{}", up.summary, why());
        assert!(!up.summary.contains("gone"), "{}\n{}", up.summary, why());

        registry.kill(pid);
        let down = bash(&registry, &check).await;
        assert!(
            down.success,
            "the || echo makes it succeed: {}",
            down.summary
        );
        assert!(down.summary.contains("gone"), "{}", down.summary);
        let bare = bash(&registry, &format!("kill -0 {pid} && echo alive")).await;
        assert!(!bare.success, "{}", bare.summary);
        assert!(!bare.summary.contains("\nalive"), "{}", bare.summary);
    }

    #[test]
    fn plain_kill_reads_only_a_bare_kill_of_pids() {
        use PlainKill::{Check, Send};
        let send = |name: &str, pids: Vec<u32>| {
            Some(Send(process_group::signal_named(name).unwrap(), pids))
        };
        assert_eq!(plain_kill("kill 42"), send("TERM", vec![42]));
        assert_eq!(plain_kill("  kill -9 42 43 "), send("KILL", vec![42, 43]));
        assert_eq!(plain_kill("kill -TERM 42"), send("SIGTERM", vec![42]));
        assert_eq!(plain_kill("kill -s KILL 42"), send("KILL", vec![42]));
        assert_eq!(plain_kill("kill -SIGUSR1 42"), send("USR1", vec![42]));
        assert_eq!(plain_kill("kill -s hup 42"), send("HUP", vec![42]));
        assert_eq!(plain_kill("kill -0 42"), Some(Check(vec![42])));
        assert_eq!(plain_kill("kill -s 0 42"), Some(Check(vec![42])));
        // Anything more is an ordinary command.
        for not_plain in [
            "kill",
            "kill -9",
            "kill -l",
            "kill -l 9",
            "kill -NOSUCH 42",
            "kill 0",
            "kill -- 42",
            "kill %1",
            "kill $PID",
            "kill 42; rm -rf /",
            "kill 42 && echo gone",
            "kill 42 | tee log",
            "pkill python",
            "sudo kill 42",
        ] {
            assert_eq!(plain_kill(not_plain), None, "{not_plain}");
        }
    }

    /// Start `command` in the background: its PID, and the start's result,
    /// which [`background_report`] reads when a check finds it not running.
    async fn start_in_background(registry: &BgRegistry, command: &str) -> (u32, ShellOutput) {
        let args = serde_json::json!({"command": command, "background": true});
        let started = run_shell_command(
            project(),
            &args,
            256,
            registry,
            None,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            None,
            false,
            None,
        )
        .await
        .unwrap();
        (registry.snapshot().last().unwrap().pid, started)
    }

    async fn bash(registry: &BgRegistry, command: &str) -> ShellOutput {
        run_shell_command(
            project(),
            &serde_json::json!({"command": command}),
            256,
            registry,
            None,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
            None,
            false,
            None,
        )
        .await
        .unwrap()
    }

    /// The sandbox can't signal a process an earlier Bash call started, so
    /// `kill PID` of Koda's own background process used to fail and need a
    /// run outside the sandbox. Koda now checks and stops it itself.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn koda_checks_and_stops_its_own_background_process() {
        use crate::tools::bg_process::BgProcessStatus;
        let registry = BgRegistry::new();
        let (pid, started) = start_in_background(&registry, "sleep 60").await;
        // Why it isn't running, should a check find it so.
        let why = || background_report(&registry, &started);

        let args = serde_json::json!({"command": format!("kill {pid}")});
        assert!(signals_only_own_background(&args, &registry, None));
        assert!(!signals_only_own_background(&args, &registry, Some(7)));

        let check = bash(&registry, &format!("kill -0 {pid}")).await;
        assert!(check.success, "{}\n{}", check.summary, why());
        assert!(
            check.summary.contains("is running: sleep 60"),
            "{}\n{}",
            check.summary,
            why()
        );

        let stop = bash(&registry, &format!("kill {pid}")).await;
        assert!(stop.success, "{}\n{}", stop.summary, why());
        assert!(
            stop.summary
                .contains(&format!("Stopped background process {pid}: sleep 60")),
            "{}\n{}",
            stop.summary,
            why()
        );
        assert_ne!(registry.snapshot()[0].status, BgProcessStatus::Running);

        let again = bash(&registry, &format!("kill -0 {pid}")).await;
        assert!(!again.success, "{}", again.summary);
        assert!(
            again.summary.contains("is not running"),
            "{}",
            again.summary
        );
    }

    /// A command gets the signal that was named: it can load its settings
    /// again, and shut down cleanly. It used to be killed at any of them.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_background_command_gets_the_signal_that_was_named() {
        use crate::tools::bg_process::BgProcessStatus;
        let registry = BgRegistry::new();
        registry.set_stop_wait(std::time::Duration::from_secs(30));
        start_in_background(
            &registry,
            "trap 'echo reloaded' USR1; trap 'echo closing; exit 0' TERM; \
             echo ready; while :; do sleep 0.1; done",
        )
        .await;
        let pid = started_group(&registry);
        let printed = || registry.transcript(pid).unwrap_or_default();
        until_or(
            "it traps the signals",
            || printed().contains("ready"),
            printed,
        )
        .await;

        let sent = bash(&registry, &format!("kill -USR1 {pid}")).await;
        assert!(
            sent.summary
                .contains(&format!("Sent SIGUSR1 to background process {pid}: trap")),
            "{}",
            sent.summary
        );
        until_or("it reloads", || printed().contains("reloaded"), printed).await;
        assert_eq!(registry.status(pid), Some(BgProcessStatus::Running));

        let stop = bash(&registry, &format!("kill {pid}")).await;
        assert!(
            stop.summary
                .contains(&format!("Stopped background process {pid}")),
            "{}",
            stop.summary
        );
        assert!(printed().contains("closing"), "{}", printed());
        assert_eq!(registry.status(pid), Some(BgProcessStatus::Killed));
        // The model stopped it: its end is no news.
        assert!(registry.take_exits().is_empty());
    }

    /// A signal reaches the command, not the sandbox around it: on Linux bwrap
    /// would end at this one and take the command's exit code with it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_s_exit_code_is_known_after_a_signal() {
        let registry = BgRegistry::new();
        proxied(
            &registry,
            "trap 'told=1' USR1; echo ready; \
             while [ -z \"$told\" ]; do sleep 0.1; done; sleep 0.3; exit 7",
            true,
        )
        .await;
        let pid = started_group(&registry);
        let printed = || registry.transcript(pid).unwrap_or_default();
        until_or(
            "it traps the signal",
            || printed().contains("ready"),
            printed,
        )
        .await;
        bash(&registry, &format!("kill -USR1 {pid}")).await;
        assert_eq!(first_exit(&registry).await.code, Some(7), "{}", printed());
    }

    /// The shell that started a server isn't ended by a signal the server
    /// waits for: on Linux its end would take the server's network along.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_signal_for_a_server_leaves_its_shell() {
        let registry = BgRegistry::new();
        // The inner shell is the server; the outer one and `cat` would die.
        proxied(
            &registry,
            "sh -c 'trap \"echo reloaded\" USR1; echo ready; \
             while :; do sleep 0.1; done' | cat; echo never",
            true,
        )
        .await;
        let pid = started_group(&registry);
        let printed = || registry.transcript(pid).unwrap_or_default();
        until_or(
            "it traps the signal",
            || printed().contains("ready"),
            printed,
        )
        .await;
        for round in 1..=2 {
            bash(&registry, &format!("kill -USR1 {pid}")).await;
            // The second comes through `cat` only if the first left it alive.
            let reloads = || printed().matches("reloaded").count();
            until_or("it reloads", || reloads() == round, printed).await;
        }
        assert!(!printed().contains("never"), "{}", printed());
    }

    /// What cleans up at TERM is given the time to, in a terminal too.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_in_a_terminal_shuts_down_cleanly() {
        let registry = BgRegistry::new();
        registry.set_stop_wait(std::time::Duration::from_secs(30));
        run_with(
            project(),
            &registry,
            serde_json::json!({
                "command": "trap 'echo closing; sleep 0.5; echo closed; exit 0' TERM; \
                            echo ready; while :; do sleep 0.1; done",
                "tty": true
            }),
        )
        .await;
        let pid = started_group(&registry);
        let printed = || registry.transcript(pid).unwrap_or_default();
        until_or(
            "it traps the signal",
            || printed().contains("ready"),
            printed,
        )
        .await;
        bash(&registry, &format!("kill {pid}")).await;
        until_or("it shuts down", || printed().contains("closed"), printed).await;
    }

    /// An interactive shell ignores TERM, and ends as its terminal closes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_plain_kill_ends_an_interactive_shell() {
        let registry = BgRegistry::new();
        registry.set_stop_wait(std::time::Duration::from_millis(100));
        let started = run_with(
            project(),
            &registry,
            serde_json::json!({"command": "bash --norc -i", "tty": true}),
        )
        .await;
        let pid = started_group(&registry);
        let stop = bash(&registry, &format!("kill {pid}")).await;
        until_or(
            "it ends",
            || registry.status(pid) != Some(crate::tools::bg_process::BgProcessStatus::Running),
            || format!("{}\n{}", stop.summary, started.summary),
        )
        .await;
    }

    /// One that doesn't stop when it is asked to isn't said to have stopped,
    /// and `kill -9` ends it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_that_ignores_a_stop_runs_on() {
        use crate::tools::bg_process::BgProcessStatus;
        let registry = BgRegistry::new();
        registry.set_stop_wait(std::time::Duration::from_millis(100));
        let (pid, _) = start_in_background(
            &registry,
            "trap '' TERM; echo ready; while :; do sleep 0.1; done",
        )
        .await;
        let printed = || registry.transcript(pid).unwrap_or_default();
        until_or(
            "it traps the signal",
            || printed().contains("ready"),
            printed,
        )
        .await;

        let asked = bash(&registry, &format!("kill {pid}")).await;
        assert!(asked.success, "{}", asked.summary);
        assert!(
            asked.summary.contains("which still runs after"),
            "{}",
            asked.summary
        );
        assert_eq!(registry.status(pid), Some(BgProcessStatus::Running));

        let killed = bash(&registry, &format!("kill -9 {pid}")).await;
        assert!(
            killed.summary.contains("Stopped background process"),
            "{}",
            killed.summary
        );
        until("it is gone", || {
            !koda_sandbox::process_group::group_alive(pid)
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_kill_that_names_another_process_runs_as_written() {
        let registry = BgRegistry::new();
        let (pid, _) = start_in_background(&registry, "sleep 60").await;
        // One PID isn't Koda's, so the whole command is left to the shell.
        let args = serde_json::json!({"command": format!("kill {pid} 999999")});
        assert!(!signals_only_own_background(&args, &registry, None));
        let ran = bash(&registry, &format!("kill {pid} 999999")).await;
        assert!(
            !ran.summary.contains("Stopped background process"),
            "{}",
            ran.summary
        );
        // Leaving the sandbox is never Koda's to do on the model's behalf.
        let outside =
            serde_json::json!({"command": format!("kill {pid}"), "outside_sandbox": true});
        assert!(!signals_only_own_background(&outside, &registry, None));
        registry.kill(pid);
    }

    #[test]
    fn classify_outside_sandbox_is_destructive() {
        let tool = BashTool;
        assert_eq!(
            tool.classify(&serde_json::json!({"command": "ls", "outside_sandbox": true})),
            ToolEffect::Destructive
        );
        assert_eq!(
            tool.classify(&serde_json::json!({"command": "ls", "outside_sandbox": false})),
            ToolEffect::LocalMutation
        );
    }

    /// A sandbox denial points to `outside_sandbox` only where someone can
    /// approve it: not for a headless run, whose client answers approvals
    /// itself. A sub-agent asks in the main thread, as Codex's child
    /// inherits its parent's approval policy.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_way_out_is_offered_only_where_someone_can_approve_it() {
        use crate::engine::EngineSink;
        struct Nobody;
        impl EngineSink for Nobody {
            fn emit(&self, _: EngineEvent) {}
            fn can_ask(&self) -> bool {
                false
            }
        }
        struct Someone;
        impl EngineSink for Someone {
            fn emit(&self, _: EngineEvent) {}
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let ssh = format!("{home}/.ssh");
        if !crate::sandbox::is_available() || !std::path::Path::new(&ssh).exists() {
            koda_sandbox::skip_test(format_args!("needs the seatbelt backend and ~/.ssh"));
            return;
        }
        let project = tempfile::tempdir().unwrap();
        let run = |sink: &'static dyn EngineSink, caller: Option<u32>| {
            let project = project.path().to_path_buf();
            let ssh = ssh.clone();
            async move {
                let out = run_shell_command(
                    &project,
                    &serde_json::json!({"command": format!("touch {ssh}/koda_hint_canary")}),
                    500,
                    &bg(),
                    Some((sink, "c1")),
                    &crate::trust::TrustMode::Auto,
                    &koda_sandbox::SandboxPolicy::strict_default(),
                    None,
                    None,
                    caller,
                    false,
                    None,
                )
                .await
                .unwrap();
                out.full_output.unwrap_or(out.summary)
            }
        };
        let tui = run(&Someone, None).await;
        assert!(tui.contains(OUTSIDE_SANDBOX_HINT), "{tui}");
        let canary = format!("{ssh}/koda_hint_canary");
        assert!(
            !std::path::Path::new(&canary).exists(),
            "the sandbox let it write"
        );
        let headless = run(&Nobody, None).await;
        assert!(headless.contains(NO_WAY_OUT_HINT), "{headless}");
        assert!(!headless.contains("outside_sandbox=true"), "{headless}");
        let sub_agent = run(&Someone, Some(7)).await;
        assert!(sub_agent.contains(OUTSIDE_SANDBOX_HINT), "{sub_agent}");
        let headless_sub_agent = run(&Nobody, Some(7)).await;
        assert!(
            headless_sub_agent.contains(NO_WAY_OUT_HINT),
            "{headless_sub_agent}"
        );
    }

    // ── Tool trait invariants (#1265 PR-6) ─────────────────────

    #[test]
    fn bash_tool_metadata_matches_definition() {
        let t = BashTool;
        assert_eq!(t.name(), "Bash");
        assert_eq!(t.definition().name, "Bash");
    }

    /// Per-call classify is the headline feature of PR-6: same
    /// tool, different commands, different effects. Pre-#1265
    /// `tools::classify_tool("Bash")` ignored args entirely and
    /// delegated to `bash_safety::classify_bash_command` via a
    /// separate code path; trait-folded here.
    #[test]
    fn bash_classify_is_input_aware() {
        let t = BashTool;
        // Anything else is a change the sandbox holds.
        assert_eq!(
            t.classify(&serde_json::json!({"command": "echo hi"})),
            ToolEffect::LocalMutation,
        );
        // Plainly destructive → Destructive.
        assert_eq!(
            t.classify(&serde_json::json!({"command": "rm -rf /tmp/somewhere"})),
            ToolEffect::Destructive,
        );
    }

    /// Defensive: if the args don't carry a `command`, classify must
    /// over-gate (Destructive), not under-gate (ReadOnly). Better to
    /// prompt unnecessarily than to skip approval on a malformed call.
    #[test]
    fn bash_classify_defaults_destructive_on_missing_command() {
        let t = BashTool;
        assert_eq!(t.classify(&serde_json::json!({})), ToolEffect::Destructive,);
        assert_eq!(
            t.classify(&serde_json::json!({"command": 42})),
            ToolEffect::Destructive,
        );
    }
}
