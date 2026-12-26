//! What `/diff` and `/key` print: the summary of uncommitted changes, and the
//! API keys that are set (masked).
//!
//! All output flows through the [`crate::scroll_buffer::ScrollBuffer`] render cache.

use std::path::Path;

use crate::scroll_buffer::ScrollBuffer;
use crate::tui_output;

use ratatui::text::{Line, Span};

use tui_output::{BOLD, DIM};

// ── Diff (native TUI) ───────────────────────────────

/// `git diff` in `dir` with `args`, hardened by [`koda_git`]: the
/// repository's config can't make `/diff` run a program. `Err` says why not.
fn diff(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = koda_git::command(dir, koda_git::Operation::WorkingTree)
        .and_then(|mut git| {
            git.arg("diff")
                .args(koda_git::DIFF_ARGS)
                .args(args)
                .output()
        })
        .map_err(|e| format!("Failed to run git: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        let err = String::from_utf8_lossy(&output.stderr);
        Err(format!("Git error: {err}"))
    }
}

/// The untracked files as `/diff` lists them: one line each, at most
/// [`UNTRACKED_SHOWN`], then how many more.
const UNTRACKED_SHOWN: usize = 20;

fn untracked_summary(files: &[String]) -> String {
    if files.is_empty() {
        return String::new();
    }
    let mut text = format!(" {} untracked:\n", files.len());
    for file in files.iter().take(UNTRACKED_SHOWN) {
        text.push_str(&format!("   {file}\n"));
    }
    if files.len() > UNTRACKED_SHOWN {
        text.push_str(&format!(
            "   … and {} more\n",
            files.len() - UNTRACKED_SHOWN
        ));
    }
    text
}

/// What `/diff` lists, each part under its heading: what is staged apart from
/// the rest, as in Codex, or, with nothing staged, all of it under none. A file
/// with changes of both kinds is in both.
fn uncommitted(dir: &Path) -> Result<Vec<(Option<&'static str>, String)>, String> {
    let mut rest = diff(dir, &["--stat"])?;
    let staged = diff(dir, &["--stat", "--cached"])?;
    rest.push_str(&untracked_summary(&koda_git::untracked_files(dir)));
    let mut parts = Vec::new();
    let mut heading = None;
    if !staged.trim().is_empty() {
        parts.push((Some("Staged"), staged));
        heading = Some("Unstaged and untracked");
    }
    if !rest.trim().is_empty() {
        parts.push((heading, rest));
    }
    Ok(parts)
}

pub(crate) fn handle_diff(buffer: &mut ScrollBuffer) {
    let parts = match uncommitted(Path::new(".")) {
        Ok(parts) => parts,
        Err(why) => {
            tui_output::err_msg(buffer, why);
            return;
        }
    };
    if parts.is_empty() {
        tui_output::dim_msg(buffer, "No uncommitted changes.".into());
        return;
    }

    tui_output::blank(buffer);
    tui_output::emit_line(buffer, Line::styled("  Uncommitted Changes", BOLD));
    for (heading, stat) in parts {
        tui_output::blank(buffer);
        if let Some(heading) = heading {
            tui_output::emit_line(buffer, Line::styled(format!("  {heading}"), BOLD));
        }
        for line in stat.lines() {
            tui_output::dim_msg(buffer, line.to_string());
        }
    }
    tui_output::blank(buffer);
    tui_output::dim_msg(
        buffer,
        "/diff review   \u{2014} ask Koda to review the changes".into(),
    );
    tui_output::dim_msg(
        buffer,
        "/diff commit   \u{2014} generate a commit message".into(),
    );
}

// ── API key management (/key) ─────────────────────────

/// `/key`'s table: each provider that takes a key, its variable, and
/// whether the host has a key for it (`modelProvider/list`), then Brave
/// Search's for `WebSearch` (`webSearch/apiKey/read`).
pub(crate) fn handle_keys(
    buffer: &mut ScrollBuffer,
    providers: &crate::providers::Providers,
    web_search: Option<&koda_client::protocol::config::WebSearchApiKeyReadResponse>,
) {
    tui_output::emit_line(buffer, Line::styled("  \u{1f511} API Keys", BOLD));
    tui_output::blank(buffer);

    let providers = providers
        .all()
        .iter()
        .filter(|p| p.requires_api_key)
        .map(|p| (&p.name, &p.env_key, p.has_api_key));
    let web_search = web_search.map(|k| (&k.name, &k.env_key, k.has_api_key));
    for (name, env_var, is_set) in providers.chain(web_search) {
        let status = if is_set {
            Span::styled("\u{2714} set", tui_output::GREEN)
        } else {
            Span::styled("  not set", DIM)
        };
        tui_output::emit_line(
            buffer,
            Line::from(vec![
                Span::raw(format!("  {name:<16}")),
                Span::styled(format!("{env_var:<24}"), DIM),
                status,
            ]),
        );
    }

    tui_output::blank(buffer);
    tui_output::dim_msg(
        buffer,
        "Pick one below to set or update its key. Brave Search is for WebSearch on models \
         other than Claude."
            .into(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untracked_files_are_listed_up_to_the_cap() {
        assert_eq!(untracked_summary(&[]), "");
        let two = untracked_summary(&["a.rs".into(), "b.rs".into()]);
        assert_eq!(two, " 2 untracked:\n   a.rs\n   b.rs\n");
        let many: Vec<String> = (0..25).map(|i| format!("f{i}")).collect();
        let shown = untracked_summary(&many);
        assert!(shown.starts_with(" 25 untracked:\n"), "{shown}");
        assert!(
            shown.contains("   f19\n") && !shown.contains("   f20\n"),
            "{shown}"
        );
        assert!(shown.ends_with("   … and 5 more\n"), "{shown}");
    }

    fn git(dir: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    /// What is staged is listed apart, also before the first commit; with
    /// nothing staged there is one list under no heading.
    #[test]
    fn staged_changes_are_listed_apart() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let write = |file: &str, text: &str| std::fs::write(dir.join(file), text).unwrap();
        let listed = || -> Vec<(Option<&str>, Vec<String>)> {
            let files = |stat: &str| {
                let names = stat.lines().filter_map(|line| {
                    let changed = line.split_once('|').map(|(file, _)| file);
                    changed.or(line.strip_prefix("   "))
                });
                names.map(|name| name.trim().to_string()).collect()
            };
            let parts = uncommitted(dir).unwrap();
            parts.iter().map(|(of, stat)| (*of, files(stat))).collect()
        };
        let part = |of: Option<&'static str>, files: &[&str]| {
            (of, files.iter().map(|f| f.to_string()).collect::<Vec<_>>())
        };
        let (staged, rest) = (Some("Staged"), Some("Unstaged and untracked"));
        git(dir, &["init", "-q"]);
        assert!(listed().is_empty());
        write("both.txt", "1\n");
        write("lib.txt", "1\n");
        git(dir, &["add", "."]);
        assert_eq!(listed(), [part(staged, &["both.txt", "lib.txt"])]);
        write("both.txt", "1\n2\n");
        assert_eq!(
            listed(),
            [
                part(staged, &["both.txt", "lib.txt"]),
                part(rest, &["both.txt"])
            ]
        );

        git(dir, &["commit", "-q", "-a", "-m", "first"]);
        assert!(listed().is_empty());
        write("lib.txt", "2\n");
        write("new.txt", "1\n");
        assert_eq!(listed(), [part(None, &["lib.txt", "new.txt"])]);
        git(dir, &["add", "lib.txt"]);
        assert_eq!(
            listed(),
            [part(staged, &["lib.txt"]), part(rest, &["new.txt"])]
        );
    }

    #[test]
    fn outside_a_repository_git_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let why = uncommitted(dir.path()).unwrap_err();
        assert!(why.starts_with("Git error: "), "{why}");
    }
}
