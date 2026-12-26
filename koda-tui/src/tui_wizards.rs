//! What `/diff` and `/key` print: the summary of uncommitted changes, and the
//! API keys that are set (masked).
//!
//! All output flows through the [`crate::scroll_buffer::ScrollBuffer`] render cache.

use std::collections::HashSet;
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

/// What a line of git's metadata says, or nothing if it fails.
fn git_line(dir: &Path, args: &[&str]) -> Option<String> {
    let mut git = koda_git::command(dir, koda_git::Operation::Metadata).ok()?;
    let output = git.args(args).output().ok()?;
    let line = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (output.status.success() && !line.is_empty()).then_some(line)
}

/// The changes since the last commit, staged or not, as one list, as Claude
/// Code's `/diff` compares with `HEAD`. Before the first commit they are
/// compared with nothing. A change that is staged and taken back in the file
/// would still be committed, so those files are listed after the rest.
fn uncommitted_stat(dir: &Path) -> Result<String, String> {
    let head = git_line(dir, &["rev-parse", "--verify", "--quiet", "HEAD"]);
    let since = head.or_else(|| git_line(dir, &["hash-object", "-t", "tree", "/dev/null"]));
    let since = since.as_deref().unwrap_or("HEAD");
    let mut stat = diff(dir, &["--stat", since, "--"])?;
    let changed = diff(dir, &["--name-only", "-z", since, "--"])?;
    let changed: HashSet<&str> = changed.split_terminator('\0').collect();
    let staged = diff(dir, &["--name-only", "-z", "--cached", "--"])?;
    let mut args = vec!["--stat", "--cached", "--"];
    let paths: Vec<String> = staged
        .split_terminator('\0')
        .filter(|file| !changed.contains(file))
        .map(|file| format!(":(top,literal){file}"))
        .collect();
    if !paths.is_empty() {
        args.extend(paths.iter().map(String::as_str));
        stat.push_str(&diff(dir, &args)?);
    }
    Ok(stat)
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

pub(crate) fn handle_diff(buffer: &mut ScrollBuffer) {
    let here = Path::new(".");
    let stat = match uncommitted_stat(here) {
        Ok(stat) => stat,
        Err(why) => {
            tui_output::err_msg(buffer, why);
            return;
        }
    };
    // New files git doesn't track yet, as Codex's `/diff` includes them.
    let untracked = koda_git::untracked_files(here);
    if stat.trim().is_empty() && untracked.is_empty() {
        tui_output::dim_msg(buffer, "No uncommitted changes.".into());
        return;
    }
    let stat = format!("{stat}{}", untracked_summary(&untracked));

    tui_output::blank(buffer);
    tui_output::emit_line(buffer, Line::styled("  Uncommitted Changes", BOLD));
    tui_output::blank(buffer);
    for line in stat.lines() {
        tui_output::dim_msg(buffer, line.to_string());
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

    /// Staged and unstaged changes are one list, each file once, also before
    /// the first commit.
    #[test]
    fn staged_and_unstaged_changes_are_one_list() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let write = |file: &str, text: &str| std::fs::write(dir.join(file), text).unwrap();
        let files = || -> Vec<String> {
            let stat = uncommitted_stat(dir).unwrap();
            let lines = stat.lines().filter_map(|l| l.split_once('|'));
            lines.map(|(file, _)| file.trim().to_string()).collect()
        };
        git(dir, &["init", "-q"]);
        assert!(files().is_empty());
        write("staged.txt", "1\n");
        write("both.txt", "1\n");
        git(dir, &["add", "."]);
        write("both.txt", "1\n2\n");
        assert_eq!(files(), ["both.txt", "staged.txt"], "before a commit");

        write("unstaged.txt", "1\n");
        git(dir, &["add", "."]);
        git(dir, &["commit", "-q", "-m", "first"]);
        assert!(files().is_empty());
        write("staged.txt", "2\n");
        write("both.txt", "3\n");
        git(dir, &["add", "."]);
        write("both.txt", "4\n");
        write("unstaged.txt", "2\n");
        assert_eq!(files(), ["both.txt", "staged.txt", "unstaged.txt"]);

        // Staged, and taken back in the file alone: a commit would have it.
        git(dir, &["commit", "-q", "-a", "-m", "second"]);
        write("staged.txt", "3\n");
        git(dir, &["add", "."]);
        write("staged.txt", "2\n");
        assert_eq!(files(), ["staged.txt"]);
        write("both.txt", "5\n");
        assert_eq!(files(), ["both.txt", "staged.txt"]);
    }

    #[test]
    fn outside_a_repository_git_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let why = uncommitted_stat(dir.path()).unwrap_err();
        assert!(why.starts_with("Git error: "), "{why}");
    }
}
