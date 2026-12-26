//! `WriteStdin`: read what a background command printed, and type into one
//! started with a terminal, as Codex's `write_stdin` does for an
//! `exec_command` session.
//!
//! Every background command's output is kept in memory
//! ([`crate::tools::bg_output`]); `WriteStdin` finds it by the command's PID.
//! Empty `chars` types nothing and only waits for more output. Typing needs
//! the terminal `Bash` gives a command with `tty: true`; without one, as in
//! Codex, only Ctrl+C goes through, as SIGINT to the command's group, and
//! anything else is refused.
//!
//! Waiting follows Codex: after typing, 250 ms by default and at most 30 s;
//! an empty poll, 5 s by default and from 5 s to 5 minutes. The wait ends
//! early when the command exits.
//!
//! Typing is a mutation and reading isn't: in Plan mode only polls run, and
//! Auto types without asking, as Codex does by default, since the command runs
//! in the sandbox it started in.

use crate::providers::ToolDefinition;
use crate::tools::bg_output::Output;
use crate::tools::bg_process::OutputLookup;
use crate::tools::{Tool, ToolEffect, ToolExecCtx, ToolResult};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::time::Duration;

/// Codex's `MIN_YIELD_TIME_MS`: the default and least wait after typing.
const TYPED_WAIT_MS: (u64, u64) = (250, 30_000);
/// Codex's `MIN_EMPTY_YIELD_TIME_MS` and its background terminal timeout:
/// the default and least, and the most, an empty poll waits.
const POLL_WAIT_MS: (u64, u64) = (5_000, 300_000);

/// Ctrl+C: the one thing a command without a terminal can be sent, as in
/// Codex.
const INTERRUPT: &str = "\u{3}";

/// `WriteStdin` — read a background command's output, and type into its
/// terminal.
pub struct WriteStdinTool;

pub(crate) fn chars(args: &Value) -> &str {
    args.get("chars").and_then(Value::as_str).unwrap_or("")
}

/// How often a read looks whether its command has ended, while it waits.
const LOOK_AGAIN: Duration = Duration::from_millis(500);

/// How long to wait for output: what was asked, within Codex's bounds for a
/// write or a poll, or the least of them by default.
fn wait_for(args: &Value) -> Duration {
    let (least, most) = if chars(args).is_empty() {
        POLL_WAIT_MS
    } else {
        TYPED_WAIT_MS
    };
    let asked = args
        .get("yield_time_ms")
        .and_then(Value::as_u64)
        .unwrap_or(least);
    Duration::from_millis(asked.clamp(least, most))
}

#[async_trait]
impl Tool for WriteStdinTool {
    fn name(&self) -> &'static str {
        "WriteStdin"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "WriteStdin".to_string(),
            description: "Read what a background command started with Bash printed since \
                the last read, and type into one started with Bash{tty: true}. With no chars, \
                types nothing and waits for more output; for something slow, ask for a longer \
                yield_time_ms rather than polling again and again. Typing needs tty: end a line \
                with \"\\n\" to send it; \"\\u0003\" is Ctrl+C (it also interrupts a command \
                without tty) and \"\\u0004\" is Ctrl+D. The result ends with whether the command \
                is still running."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pid": {
                        "type": "integer",
                        "description": "The PID that Bash returned for the background command."
                    },
                    "chars": {
                        "type": "string",
                        "description": "What to type, exactly as typed. Empty or omitted: type \
                            nothing, only wait for output."
                    },
                    "yield_time_ms": {
                        "type": "integer",
                        "description": "How long to wait for output, in ms; less if the command \
                            exits. After typing: 250 by default, at most 30000. With no chars: \
                            5000 by default, from 5000 to 300000."
                    }
                },
                "required": ["pid"]
            }),
        }
    }

    /// Reading changes nothing; typing can do anything the command can.
    fn classify(&self, args: &Value) -> ToolEffect {
        if chars(args).is_empty() {
            ToolEffect::ReadOnly
        } else {
            ToolEffect::LocalMutation
        }
    }

    async fn execute(&self, ctx: &ToolExecCtx<'_>, args: &Value) -> ToolResult {
        let fail = |output: String| ToolResult {
            output,
            success: false,
            full_output: None,
            images: Vec::new(),
            exit_code: None,
        };
        let Some(pid) = args
            .get("pid")
            .and_then(Value::as_u64)
            .and_then(|p| u32::try_from(p).ok())
        else {
            return fail("Error: pid is required: the PID that Bash returned".into());
        };
        let (output, terminal) = match ctx.bg_registry.output_as_caller(pid, ctx.caller_spawner) {
            Ok(found) => found,
            Err(OutputLookup::NotFound) => {
                return fail(format!("Error: no background process has PID {pid}"));
            }
            Err(OutputLookup::Forbidden) => {
                return fail(format!(
                    "Error: PID {pid} was started by another agent; only it can read or type there"
                ));
            }
            Err(OutputLookup::NoOutput) => {
                return fail(format!(
                    "Error: PID {pid} was left running by a foreground command, whose result \
                     had its output; there is nothing more to read"
                ));
            }
            Err(OutputLookup::Monitor) => {
                return fail(format!(
                    "Error: PID {pid} is a monitor: each line it prints reaches you as an event"
                ));
            }
        };
        let text = chars(args);
        let mut out = String::new();
        if text.is_empty() {
            out.push_str(&format!("Waited for output from PID {pid}."));
        } else if output.closed() {
            out.push_str(&format!("PID {pid} has exited, so nothing was typed."));
        } else if let Some(terminal) = terminal {
            let count = text.chars().count();
            match terminal.write(text.as_bytes(), wait_for(args)).await {
                Ok(true) => out.push_str(&format!("Typed {count} characters into PID {pid}.")),
                // Behind text the program isn't reading it would never arrive.
                Ok(false) if text == INTERRUPT => {
                    koda_sandbox::process_group::interrupt_group(pid);
                    out.push_str(&format!("Interrupted PID {pid} (Ctrl+C)."));
                }
                Ok(false) => out.push_str(&format!(
                    "Typing {count} characters into PID {pid}: it isn't reading its input now, \
                     and gets the rest when it does. Don't type them again."
                )),
                Err(e) => return fail(format!("Error: couldn't type into PID {pid}: {e}")),
            }
        } else if text == INTERRUPT {
            koda_sandbox::process_group::interrupt_group(pid);
            out.push_str(&format!("Interrupted PID {pid} (Ctrl+C)."));
        } else {
            // Codex's `StdinClosed`.
            return fail(format!(
                "Error: stdin is closed for PID {pid}; start the command again with \
                 Bash{{tty: true}} to type into it"
            ));
        }
        // In steps: a command can end with its output still held open, and a
        // time limit stops it only when the registry looks.
        let deadline = tokio::time::Instant::now() + wait_for(args);
        while ctx.bg_registry.ending(pid).is_none() && !output.closed() {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                break;
            }
            output.wait(left.min(LOOK_AGAIN)).await;
        }
        let closed = output.closed();
        let status = crate::tools::shell::settled_status(ctx.bg_registry, pid, closed).await;
        // Taken last: a call that a stop cuts off leaves it to the next.
        let output = Output {
            closed,
            ..output.take()
        };
        let ending = ctx.bg_registry.ending(pid);
        out.push_str(&crate::tools::shell::terminal_report(
            &output,
            status,
            ending.as_deref(),
        ));
        ToolResult {
            output: out,
            success: true,
            full_output: None,
            images: Vec::new(),
            exit_code: None,
        }
    }
}

/// The approval line for a `WriteStdin` call: the PID and what would be
/// typed, with control characters shown (`\n`, `^C`).
pub(crate) fn describe(args: &Value) -> String {
    let pid = args.get("pid").and_then(Value::as_u64).unwrap_or(0);
    let shown: String = chars(args)
        .chars()
        .flat_map(|c| match c {
            '\n' => vec!['\\', 'n'],
            '\r' => vec!['\\', 'r'],
            '\t' => vec!['\\', 't'],
            c if (c as u32) < 0x20 => vec!['^', char::from(b'@' + c as u8)],
            c => vec![c],
        })
        .collect();
    let shown = if shown.chars().count() > 60 {
        format!("{}…", shown.chars().take(57).collect::<String>())
    } else {
        shown
    };
    format!("Type into PID {pid}: {shown}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_follow_codex_bounds() {
        assert_eq!(
            wait_for(&json!({"pid": 1, "chars": "x"})),
            Duration::from_millis(250)
        );
        assert_eq!(wait_for(&json!({"pid": 1})), Duration::from_millis(5_000));
        assert_eq!(
            wait_for(&json!({"pid": 1, "chars": "x", "yield_time_ms": 99_999})),
            Duration::from_millis(30_000)
        );
        assert_eq!(
            wait_for(&json!({"pid": 1, "chars": "", "yield_time_ms": 10})),
            Duration::from_millis(5_000)
        );
        assert_eq!(
            wait_for(&json!({"pid": 1, "yield_time_ms": 900_000})),
            Duration::from_millis(300_000)
        );
    }

    /// A sub-agent isn't told of an exit, so its read says how a moved command
    /// ended, though what it left running holds its output open.
    #[tokio::test]
    async fn a_read_ends_with_a_moved_command_that_left_a_process_running() {
        let tools = crate::tools::ToolRegistry::new(std::env::temp_dir(), 100_000);
        let mut command = tokio::process::Command::new("sh");
        command.args(["-c", "sleep 600 & exit 4"]);
        koda_sandbox::process_group::isolate(&mut command);
        let child = command.spawn().unwrap();
        let pid = child.id().unwrap();
        let bg = &tools.bg_registry;
        let output = crate::tools::bg_output::BgOutput::new(1);
        let ran = Duration::from_secs(1);
        bg.insert_moved(pid, "serve & test".into(), child, None, ran, output);

        let args = json!({ "pid": pid, "yield_time_ms": 300_000 }).to_string();
        let read = tools.execute("WriteStdin", &args, None, None);
        let read = tokio::time::timeout(Duration::from_secs(30), read)
            .await
            .expect("the read waited for the process left running");
        assert!(
            read.output.contains("[exited with code 4"),
            "{}",
            read.output
        );
        // So does a check, for a sub-agent that has only Bash.
        let args = json!({ "command": format!("kill -0 {pid}") }).to_string();
        let check = tools.execute("Bash", &args, None, None).await;
        assert!(
            check.output.contains("is not running (exited with code 4"),
            "{}",
            check.output
        );
    }

    /// A read that a stop cuts off while it waits for the command to exit takes
    /// nothing: the next one gets the output.
    #[tokio::test]
    async fn a_read_that_is_cut_off_leaves_the_output() {
        let tools = crate::tools::ToolRegistry::new(std::env::temp_dir(), 100_000);
        let mut command = tokio::process::Command::new("sleep");
        let child = command
            .arg("600")
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        // It has closed its output and runs on.
        let output = crate::tools::bg_output::BgOutput::new(1);
        output.drain(&b"last words\n"[..]).unwrap();
        output.wait(Duration::from_secs(30)).await;
        assert!(output.closed());
        let bg = &tools.bg_registry;
        bg.insert(pid, "sleep 600".into(), child, None);
        bg.set_output(pid, output);

        let args = json!({ "pid": pid }).to_string();
        {
            let cut_off = std::pin::pin!(tools.execute("WriteStdin", &args, None, None));
            assert!(futures_util::poll!(cut_off).is_pending());
        }
        let read = tools.execute("WriteStdin", &args, None, None).await;

        assert!(read.output.contains("last words"), "{}", read.output);
    }

    #[test]
    fn typing_is_a_mutation_and_polling_is_not() {
        let tool = WriteStdinTool;
        assert_eq!(tool.classify(&json!({"pid": 1})), ToolEffect::ReadOnly);
        assert_eq!(
            tool.classify(&json!({"pid": 1, "chars": ""})),
            ToolEffect::ReadOnly
        );
        assert_eq!(
            tool.classify(&json!({"pid": 1, "chars": "y\n"})),
            ToolEffect::LocalMutation
        );
    }

    #[test]
    fn the_approval_line_shows_control_characters() {
        assert_eq!(
            describe(&json!({"pid": 42, "chars": "y\n\u{3}"})),
            "Type into PID 42: y\\n^C"
        );
    }
}
