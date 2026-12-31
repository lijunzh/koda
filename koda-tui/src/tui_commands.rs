//! Slash command handler for the TUI event loop.
//!
//! Parses and dispatches `/command` input in a single pass — no intermediate
//! action enum. Each match arm parses its own argument(s) and calls the
//! appropriate handler directly.
//!
//! The table of commands is [`koda_client::protocol::slash_commands`].
//!
//! All output flows through the [`crate::scroll_buffer::ScrollBuffer`] render cache.

use crate::mouse_select::copy_to_clipboard;
use crate::scroll_buffer::ScrollBuffer;
use crate::tui_output;
use crate::tui_render::TuiRenderer;

use crate::tui_context::TuiThread;
use ratatui::text::{Line, Span};

pub enum SlashAction {
    Continue,
    Quit,
    OpenKeyMenu,
    /// `/feedback`: open its picker.
    OpenFeedback,
    /// `/model <name>`: the host changes the thread's model.
    ChangeModel(String),
    /// A prompt made for the command typed: nothing in it is a mention.
    Prompt {
        typed: String,
        message: String,
    },
    /// Compact the thread on the host, as a turn the TUI follows.
    Compact,
    /// `/memory`: the instruction files the thread reads.
    Memory,
    /// `/context`, with what follows it: the host breaks the window down.
    Context(Option<String>),
}

use tui_output::{BOLD, CYAN, DIM};

// ── Main handler ────────────────────────────────────────

#[allow(clippy::too_many_arguments, unused_variables)]
pub async fn handle_slash_command(
    buffer: &mut ScrollBuffer,
    input: &str,
    thread: &mut TuiThread,
    renderer: &mut TuiRenderer,
    project_root: &std::path::Path,
    pending_command: &mut Option<String>,
    menu: &mut crate::tui_types::MenuContent,
    child_activity: &mut crate::child_activity::ChildActivityTracker,
    client: &koda_client::InProcessClient,
) -> SlashAction {
    let parts: Vec<&str> = input.splitn(2, ' ').collect();
    let cmd = parts[0];
    let arg = parts.get(1).map(|s| s.trim());

    match cmd {
        "/exit" | "/quit" => SlashAction::Quit,

        // The host changes the model, within the thread's provider.
        "/model" => match arg {
            Some(model) => SlashAction::ChangeModel(model.to_string()),
            None => SlashAction::Continue, // opens model picker via TUI context
        },

        // Provider picker is opened by the TUI context; /provider with or
        // without an arg just signals Continue and lets the app layer handle it.
        "/provider" => SlashAction::Continue,

        "/help" => {
            show_help(buffer);
            SlashAction::Continue
        }

        "/diff" => {
            match arg {
                Some("review") => {
                    let diff = get_git_diff(std::path::Path::new("."));
                    return SlashAction::Prompt {
                        typed: input.trim().to_string(),
                        message: format!(
                            "Review these uncommitted changes. Point out bugs, \
                         improvements, and concerns:\n\n```diff\n{diff}\n```"
                        ),
                    };
                }
                Some("commit") => {
                    let diff = get_git_diff(std::path::Path::new("."));
                    return SlashAction::Prompt {
                        typed: input.trim().to_string(),
                        message: format!(
                            "Write a conventional commit message for these changes. \
                         Use the format: type: description\n\nInclude a body with \
                         bullet points for each logical change.\n\n```diff\n{diff}\n```"
                        ),
                    };
                }
                _ => crate::tui_wizards::handle_diff(buffer),
            }
            SlashAction::Continue
        }

        "/compact" => SlashAction::Compact,

        "/expand" => {
            let n: usize = arg.and_then(|s| s.parse().ok()).unwrap_or(1);
            handle_expand(buffer, renderer, n);
            SlashAction::Continue
        }

        "/verbose" => {
            // The same switch as Ctrl+O: tool output in full, or folded.
            let full = match arg {
                Some("on") => true,
                Some("off") => false,
                _ => !buffer.is_full(),
            };
            buffer.set_full(full);
            SlashAction::Continue
        }

        "/focus" => {
            // Claude Code's focus view: a finished turn as its prompt, one
            // line and its answer. Kept for the next thread too.
            let on = match arg {
                Some("on") => true,
                Some("off") => false,
                _ => !buffer.turns_folded(),
            };
            buffer.set_turns_folded(on);
            let mode = on.then_some(koda_config::ViewMode::Focus);
            let saved = crate::tui_context::settings::save_view_mode(client, mode).await;
            let text = if on {
                "Focus view on: a finished turn shows as one line between its prompt and answer. /focus again to turn it off."
            } else {
                "Focus view off."
            };
            tui_output::dim_msg(buffer, text.into());
            crate::tui_context::settings::say_unsaved(buffer, saved);
            SlashAction::Continue
        }

        "/agents" => {
            crate::tui_context::background::show_agents(
                &client.request_handle(),
                &thread.id,
                buffer,
            )
            .await;
            SlashAction::Continue
        }

        // Codex's `/stop`, with its `/clean` alias.
        "/stop" | "/clean" => {
            crate::tui_context::background::stop_background(
                &client.request_handle(),
                &thread.id,
                buffer,
            )
            .await;
            SlashAction::Continue
        }

        "/resume" => {
            match arg {
                Some(sub) if sub.starts_with("delete ") => {
                    let id = sub.strip_prefix("delete ").unwrap().trim().to_string();
                    handle_delete_thread(buffer, thread, client, &id).await;
                }
                Some(sub) if sub.starts_with("resume ") => {
                    let id = sub.strip_prefix("resume ").unwrap().trim().to_string();
                    handle_resume_thread(buffer, thread, client, &id, renderer).await;
                }
                // Bare ID shorthand, or a thread's name: /resume <id|name>
                Some(text) if !text.is_empty() => {
                    handle_resume_thread(buffer, thread, client, text, renderer).await;
                }
                _ => {} // bare `/resume`: the thread list is opened by the TUI context
            }
            SlashAction::Continue
        }

        "/memory" => SlashAction::Memory,

        "/context" => SlashAction::Context(arg.map(str::to_string)),

        "/skills" => {
            crate::tui_context::skills::show_skills(
                &client.request_handle(),
                client.project_root(),
                arg,
                buffer,
            )
            .await;
            SlashAction::Continue
        }

        "/schedule" => {
            crate::tui_context::schedule::command(&client.request_handle(), arg, buffer).await;
            SlashAction::Continue
        }

        "/key" | "/keys" => {
            // The key picker prints the providers' key table first.
            SlashAction::OpenKeyMenu
        }

        "/copy" => {
            let n: usize = arg.and_then(|s| s.parse().ok()).unwrap_or(1).max(1);
            handle_copy_response(buffer, renderer.replies(), n);
            SlashAction::Continue
        }

        "/feedback" => SlashAction::OpenFeedback,

        _ => {
            tui_output::warn_msg(buffer, format!("Unknown command: {cmd}. Try /help."));
            SlashAction::Continue
        }
    }
}

/// Get the full git diff (unstaged + staged), capped for context window safety.
fn get_git_diff(folder: &std::path::Path) -> String {
    const MAX_DIFF_CHARS: usize = 30_000;

    // Hardened by `koda_git`: the repository's config can't make it run a
    // program (an external diff, a textconv, a filter, the fsmonitor).
    // Git's own words of what went wrong, in English to be found, not its
    // usage text.
    let why = |stderr: &[u8]| {
        let stderr = String::from_utf8_lossy(stderr);
        let said: Vec<&str> = stderr
            .lines()
            .filter(|line| {
                ["fatal:", "error:", "warning:"]
                    .iter()
                    .any(|p| line.starts_with(p))
            })
            .collect();
        match said.is_empty() {
            true => stderr.lines().next().unwrap_or_default().trim().to_string(),
            false => said.join(" "),
        }
    };
    let git = |operation: koda_git::Operation| {
        let mut git = koda_git::command(folder, operation)?;
        git.env("LC_ALL", "C");
        std::io::Result::Ok(git)
    };
    let run = |operation: koda_git::Operation, args: &[&str]| {
        git(operation)
            .ok()?
            .args(args)
            .args(koda_git::DIFF_ARGS)
            .args(koda_git::PLAIN_DIFF_ARGS)
            .output()
            .ok()
            .map(|o| {
                if o.status.success() {
                    String::from_utf8_lossy(&o.stdout).to_string()
                } else {
                    // Say so rather than show less: in a partial clone a
                    // diff that needs what isn't downloaded fails.
                    format!("# git couldn't show this part: {}\n", why(&o.stderr))
                }
            })
    };

    let top = git(koda_git::Operation::Metadata)
        .and_then(|mut git| git.args(["rev-parse", "--show-toplevel"]).output());
    match top {
        Ok(top) if top.status.success() => {}
        Ok(top) => return format!("# git can't show the changes here: {}", why(&top.stderr)),
        Err(e) => return format!("# git can't show the changes here: {e}"),
    }
    let unstaged = run(koda_git::Operation::WorkingTree, &["diff"]).unwrap_or_default();
    let staged = run(koda_git::Operation::Metadata, &["diff", "--cached"]).unwrap_or_default();

    let mut diff = unstaged;
    if !staged.is_empty() {
        if !diff.is_empty() {
            diff.push_str("\n# --- Staged changes ---\n\n");
        }
        diff.push_str(&staged);
    }
    // New files, each as a diff that adds it, as Codex's `/diff` shows them.
    // The cap below bounds how much of them goes in.
    let room = (MAX_DIFF_CHARS + 1).saturating_sub(diff.len());
    let (added, left_out) = koda_git::untracked(folder).diff(koda_git::MOST_NEW_FILES, room as u64);
    diff.push_str(&added);

    let mut shown = if diff.len() > MAX_DIFF_CHARS {
        let mut end = MAX_DIFF_CHARS;
        while end > 0 && !diff.is_char_boundary(end) {
            end -= 1;
        }
        #[expect(
            clippy::string_slice,
            reason = "end is moved back to a char boundary by the loop above"
        )]
        let shown = &diff[..end];
        format!(
            "{}\n\n[TRUNCATED: diff was {} chars, showing first {}]",
            shown,
            diff.len(),
            MAX_DIFF_CHARS,
        )
    } else {
        diff
    };
    if left_out > 0 {
        shown.push_str(&format!(
            "\n\n[NOT SHOWN: {left_out} more new {}. `git status` lists them.]",
            if left_out == 1 { "file" } else { "files" }
        ));
    }
    shown
}

// ── Sub-handlers ────────────────────────────────────────

/// The project's stored threads, newest first, from the host.
pub(crate) async fn list_threads(
    client: &koda_client::InProcessClient,
    limit: u32,
) -> Result<Vec<koda_client::protocol::thread::Thread>, String> {
    list_project_threads(client, limit, false).await
}

/// The project's threads, the latest first: those in use, or with
/// `archived` those put away.
pub(crate) async fn list_project_threads(
    client: &koda_client::InProcessClient,
    limit: u32,
    archived: bool,
) -> Result<Vec<koda_client::protocol::thread::Thread>, String> {
    use koda_client::protocol::{methods, thread::ThreadListParams};
    client
        .request::<methods::ThreadList>(ThreadListParams {
            cwd: Some(koda_client::protocol::thread::ThreadListCwd::One(
                client.project_root().display().to_string(),
            )),
            limit: Some(limit),
            archived: archived.then_some(true),
            ..Default::default()
        })
        .await
        .map(|listed| listed.data)
        .map_err(|e| e.to_string())
}

async fn handle_delete_thread(
    buffer: &mut ScrollBuffer,
    thread: &TuiThread,
    client: &koda_client::InProcessClient,
    id: &str,
) {
    use koda_client::protocol::{methods, thread::ThreadDeleteParams};
    let threads = match crate::thread_id::all_threads(client)
        .await
        .map_err(|e| e.to_string())
    {
        Ok(threads) => threads,
        Err(e) => return tui_output::err_msg(buffer, format!("Error: {e}")),
    };
    let known: Vec<&str> = threads.iter().map(|s| s.id.as_str()).collect();
    let full_id = match thread_to_delete(id, &known, &thread.id) {
        Ok(full_id) => full_id,
        Err(why) => return tui_output::err_msg(buffer, why),
    };
    let deleted = client
        .request::<methods::ThreadDelete>(ThreadDeleteParams {
            thread_id: full_id.to_string(),
        })
        .await;
    match deleted {
        Ok(_) => tui_output::ok_msg(
            buffer,
            format!(
                "Deleted thread {}",
                full_id.chars().take(8).collect::<String>()
            ),
        ),
        Err(e) => tui_output::err_msg(buffer, format!("Error: {e}")),
    }
}

/// The thread `id` or an id prefix names, or why it can't be deleted.
///
/// The running thread is checked after the prefix resolves, since `/resume`
/// shows short ids and that's what people type.
fn thread_to_delete<'a>(id: &str, known: &[&'a str], current: &str) -> Result<&'a str, String> {
    let matches: Vec<&'a str> = known
        .iter()
        .copied()
        .filter(|s| s.starts_with(id))
        .collect();
    match matches[..] {
        _ if id == current => Err("Cannot delete the current thread.".into()),
        [] => Err(format!("No thread found matching '{id}'.")),
        [only] if only == current => Err("Cannot delete the current thread.".into()),
        [only] => Ok(only),
        _ => Err(format!(
            "Ambiguous: '{id}' matches {} threads. Be more specific.",
            matches.len()
        )),
    }
}

/// The thread `text` names, or why it can't be resumed: by ID prefix, or,
/// when no ID starts with it, by exact name.
fn thread_to_resume<'a>(
    text: &str,
    threads: &'a [koda_client::protocol::thread::Thread],
) -> Result<&'a koda_client::protocol::thread::Thread, String> {
    let by_id: Vec<_> = threads.iter().filter(|s| s.id.starts_with(text)).collect();
    if !by_id.is_empty() {
        return match by_id[..] {
            [only] => Ok(only),
            _ => Err(format!(
                "Ambiguous: '{text}' matches {} threads. Be more specific.",
                by_id.len()
            )),
        };
    }
    let by_name: Vec<_> = threads
        .iter()
        .filter(|s| s.name.as_deref() == Some(text))
        .collect();
    match by_name[..] {
        [] => Err(format!("No thread found matching '{text}'.")),
        [only] => Ok(only),
        _ => Err(format!(
            "Ambiguous: {} threads are named '{text}'. Resume one by its ID instead.",
            by_name.len()
        )),
    }
}

async fn handle_resume_thread(
    buffer: &mut ScrollBuffer,
    thread: &mut TuiThread,
    client: &koda_client::InProcessClient,
    text: &str,
    renderer: &mut TuiRenderer,
) {
    use tui_output::GREEN;
    // An ID already in view needs no list; the current thread is never looked up.
    let id_like = text.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if id_like && thread.id.starts_with(text) {
        tui_output::dim_msg(buffer, "Already in this thread.".into());
        return;
    }
    match crate::thread_id::all_threads(client)
        .await
        .map_err(|e| e.to_string())
    {
        Ok(threads) => match thread_to_resume(text, &threads) {
            Err(why) => tui_output::err_msg(buffer, why),
            Ok(target) if target.id == thread.id => {
                tui_output::dim_msg(buffer, "Already in this thread.".into());
            }
            Ok(target) => {
                // The TUI opens it on the host once the command is done.
                thread.id = target.id.clone();
                let short_id = target.id.chars().take(8).collect::<String>();
                let title_part = target
                    .name
                    .as_deref()
                    .map(|t| format!(" — {}", t.chars().take(40).collect::<String>()))
                    .unwrap_or_default();
                let detail = format!(
                    "{title_part}  {}",
                    crate::util::unix_minutes(target.updated_at)
                );
                tui_output::emit_line(
                    buffer,
                    Line::from(vec![
                        Span::styled("  \u{2713} ", GREEN),
                        Span::raw("Resumed thread "),
                        Span::styled(short_id, CYAN),
                        Span::styled(detail, DIM),
                    ]),
                );
                // Its earlier turns, as they were drawn live.
                crate::tui_context::show_earlier_turns(client, &target.id, renderer, buffer).await;
            }
        },
        Err(e) => tui_output::err_msg(buffer, format!("Error: {e}")),
    }
}

/// Print help output generated from the slash-command table both clients
/// share (`koda_protocol::slash_commands`), which also drives the `/` menu
/// and Tab completion.
///
/// Sections:
/// 1. Commands — the slash commands the TUI runs
/// 2. Input — text entry and file attachment
/// 3. Navigation — scroll and history search
/// 4. Thread control — cancel, quit, clipboard
/// 5. Approval — keys shown when the engine requests tool approval
fn show_help(buffer: &mut ScrollBuffer) {
    use crate::composer::slash_popup::{described, terminal_commands};

    let commands = terminal_commands();
    let label = |c: &koda_client::protocol::slash_commands::SlashCommand| match &c.argument_hint {
        Some(hint) => format!("/{} {hint}", c.name),
        None => format!("/{}", c.name),
    };
    // Column width: longest command label + padding
    let max_cmd_len = commands.iter().map(|c| label(c).len()).max().unwrap_or(10);
    let col = max_cmd_len.max(16) + 4; // at least 20 chars wide

    // ── Commands ───────────────────────────────────────────────
    tui_output::blank(buffer);
    tui_output::emit_line(buffer, Line::styled("  Commands", BOLD));
    tui_output::blank(buffer);
    for command in commands {
        let label = label(command);
        tui_output::emit_line(
            buffer,
            Line::from(vec![
                Span::styled(format!("  {label:<col$}"), CYAN),
                Span::styled(described(command), DIM),
            ]),
        );
    }

    // ── Input ──────────────────────────────────────────────────
    tui_output::blank(buffer);
    tui_output::emit_line(buffer, Line::styled("  Input", BOLD));
    tui_output::blank(buffer);
    let input_keys: &[(&str, &str)] = &[
        ("Enter", "Send message"),
        ("Alt+Enter", "Insert newline (multi-line input)"),
        ("@file.rs", "Attach file context to your message"),
        ("@image.png", "Attach image (vision-capable models)"),
        (
            "drag & drop",
            "Drop an image into the terminal to attach it",
        ),
        ("↑ / ↓", "Cycle through input history"),
        ("Ctrl+R", "Reverse history search"),
        ("Tab", "Autocomplete @file path or /command"),
        ("Shift+Tab", "Switch the mode: Auto, Plan"),
    ];
    for (key, desc) in input_keys {
        tui_output::emit_line(
            buffer,
            Line::from(vec![
                Span::styled(format!("  {key:<col$}"), CYAN),
                Span::styled(*desc, DIM),
            ]),
        );
    }

    // ── Navigation ─────────────────────────────────────────────
    tui_output::blank(buffer);
    tui_output::emit_line(buffer, Line::styled("  Navigation", BOLD));
    tui_output::blank(buffer);
    let nav_keys: &[(&str, &str)] = &[
        ("PgUp / PgDn", "Scroll history up / down one page"),
        ("Home", "Jump to top of history"),
        ("End", "Jump to bottom (latest output)"),
        ("Mouse scroll", "Scroll history"),
    ];
    for (key, desc) in nav_keys {
        tui_output::emit_line(
            buffer,
            Line::from(vec![
                Span::styled(format!("  {key:<col$}"), CYAN),
                Span::styled(*desc, DIM),
            ]),
        );
    }

    // ── Thread control ────────────────────────────────────────
    tui_output::blank(buffer);
    tui_output::emit_line(buffer, Line::styled("  Thread control", BOLD));
    tui_output::blank(buffer);
    let thread_keys: &[(&str, &str)] = &[
        ("Esc / Ctrl+C", "Cancel running inference"),
        ("Ctrl+D", "Quit koda"),
    ];
    for (key, desc) in thread_keys {
        tui_output::emit_line(
            buffer,
            Line::from(vec![
                Span::styled(format!("  {key:<col$}"), CYAN),
                Span::styled(*desc, DIM),
            ]),
        );
    }

    tui_output::blank(buffer);
}

fn handle_expand(buffer: &mut ScrollBuffer, renderer: &TuiRenderer, n: usize) {
    match renderer.tool_history.get(n) {
        Some(record) => {
            tui_output::blank(buffer);
            tui_output::emit_line(
                buffer,
                Line::from(vec![
                    Span::styled(format!("  \u{1f50d} Expand: {}", record.tool_name), BOLD),
                    Span::styled(format!(" ({} lines)", record.output.lines().count()), DIM),
                ]),
            );
            for line in record.output.lines() {
                tui_output::emit_line(
                    buffer,
                    Line::from(vec![
                        Span::styled("  \u{2502} ", DIM),
                        Span::raw(line.to_string()),
                    ]),
                );
            }
            tui_output::blank(buffer);
        }
        None => {
            let total = renderer.tool_history.len();
            if total == 0 {
                tui_output::dim_msg(buffer, "No tool outputs recorded yet.".into());
            } else {
                tui_output::warn_msg(
                    buffer,
                    format!(
                        "No tool output #{n}. Have {total} recorded (use /expand 1\u{2013}{total})."
                    ),
                );
            }
        }
    }
}

// ── /copy ────────────────────────────────────────────────

/// `/copy [n]`: copy the Nth-most-recent reply of the thread's own to the
/// clipboard (1 = most recent). The replies are the ones the TUI was sent,
/// live or with the thread's earlier turns, as Codex's `/copy` copies its
/// last agent message: the clipboard is the client's.
fn handle_copy_response(buffer: &mut ScrollBuffer, replies: &[String], n: usize) {
    let responses: Vec<&str> = replies.iter().map(String::as_str).collect();
    let total = responses.len();
    if total == 0 {
        tui_output::dim_msg(buffer, "No assistant responses to copy.".into());
        return;
    }
    if n > total {
        tui_output::err_msg(
            buffer,
            format!(
                "Only {total} response{} in this thread.",
                if total == 1 { "" } else { "s" }
            ),
        );
        return;
    }

    // responses is oldest-first; Nth-last = index (total - n)
    let content = responses[total - n];
    let label = if n == 1 {
        "last response".to_string()
    } else {
        format!("response #{n} from end")
    };

    match copy_to_clipboard(content) {
        Ok(msg) => {
            let preview: String = content.chars().take(60).collect();
            let preview = preview.replace('\n', " ");
            tui_output::ok_msg(buffer, format!("Copied {label} {msg} — {preview}\u{2026}"));
        }
        Err(e) => tui_output::err_msg(buffer, e),
    }
}

#[cfg(test)]
mod git_diff_tests {
    use super::get_git_diff;
    use std::path::Path;

    fn repository() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let done = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(folder.path())
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {done:?}");
        };
        git(&["init", "-q"]);
        write(folder.path(), "a.txt", "one\n");
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "first"]);
        folder
    }

    fn write(folder: &Path, name: &str, content: &str) {
        let path = folder.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    /// What the model reviews says what is missing: files past the cap, and one
    /// too large to show at all.
    #[test]
    fn what_is_left_out_is_said() {
        let folder = repository();
        write(folder.path(), "dump.log", &"x".repeat(5 << 20));
        let diff = get_git_diff(folder.path());
        assert!(diff.contains("[NOT SHOWN: 1 more new file."), "{diff}");

        for i in 0..4 {
            write(
                folder.path(),
                &format!("new{i}.txt"),
                &"line\n".repeat(4_000),
            );
        }
        let diff = get_git_diff(folder.path());
        assert!(diff.contains("b/new0.txt") && diff.contains("b/new1.txt"));
        assert!(!diff.contains("b/new3.txt"));
        assert!(diff.contains("[TRUNCATED: "), "the cap is said");
        assert!(diff.ends_with("[NOT SHOWN: 3 more new files. `git status` lists them.]"));
    }

    /// Outside a repository it says so, not git's usage text.
    #[test]
    fn outside_a_repository_it_says_so() {
        let folder = tempfile::tempdir().unwrap();
        let diff = get_git_diff(folder.path());
        let said = "# git can't show the changes here: fatal: not a git repository";
        assert!(diff.starts_with(said), "{diff}");
        assert!(!diff.contains("usage"), "{diff}");
    }

    /// What git couldn't show is named by git's own error, not left out.
    #[test]
    fn a_part_git_cant_show_is_named() {
        let folder = repository();
        write(folder.path(), "a.txt", "changed\n");
        // A broken index makes both diffs fail.
        std::fs::write(folder.path().join(".git/index"), "not an index").unwrap();
        let diff = get_git_diff(folder.path());
        assert!(diff.contains("# git couldn't show this part: "), "{diff}");
        assert!(diff.contains("fatal:") || diff.contains("error:"), "{diff}");
        assert!(!diff.contains("usage:"), "{diff}");
    }

    /// From a folder in the repository it is still all of it, from its top.
    #[test]
    fn a_subfolder_shows_the_whole_repository() {
        let folder = repository();
        write(folder.path(), "sub/new.txt", "x\n");
        write(folder.path(), "other.txt", "y\n");
        write(folder.path(), "a.txt", "changed\n");
        let diff = get_git_diff(&folder.path().join("sub"));
        for file in ["a.txt", "other.txt", "sub/new.txt"] {
            assert!(diff.contains(&format!("+++ b/{file}\n")), "{file}: {diff}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::thread_to_delete;

    const CURRENT: &str = "aaaa1111-running";
    const OTHER: &str = "bbbb2222-finished";
    const NEIGHBOUR: &str = "bbbb3333-finished";

    fn resolve(id: &str) -> Result<&'static str, String> {
        thread_to_delete(id, &[CURRENT, OTHER, NEIGHBOUR], CURRENT)
    }

    #[test]
    fn the_running_thread_is_refused_by_full_id_or_prefix() {
        for id in [CURRENT, "aaaa1111", "aaaa"] {
            let refused = resolve(id).unwrap_err();
            assert!(refused.contains("current thread"), "{id}: {refused}");
        }
    }

    #[test]
    fn another_thread_resolves_from_a_prefix() {
        assert_eq!(resolve("bbbb2222"), Ok(OTHER));
        assert_eq!(resolve(OTHER), Ok(OTHER));
    }

    #[test]
    fn an_unknown_or_ambiguous_prefix_deletes_nothing() {
        assert!(resolve("cccc").unwrap_err().contains("No thread"));
        assert!(resolve("bbbb").unwrap_err().contains("Ambiguous"));
        assert!(resolve("").unwrap_err().contains("Ambiguous"));
    }
}

#[cfg(test)]
mod table_tests {
    /// Every name and alias the shared table gives the TUI has a handler:
    /// the dispatch here or in `tui_context/mod.rs` names it. A text check,
    /// since running each command would quit, archive or fork.
    #[test]
    fn every_command_in_the_table_is_dispatched() {
        let dispatch = [
            include_str!("tui_commands.rs"),
            include_str!("tui_context/mod.rs"),
        ]
        .concat();
        for command in crate::composer::slash_popup::terminal_commands() {
            for name in std::iter::once(&command.name).chain(&command.aliases) {
                assert!(
                    dispatch.contains(&format!("\"/{name}\"")),
                    "/{name} is in the table but nothing runs it"
                );
            }
        }
    }
}
