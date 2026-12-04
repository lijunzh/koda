//! `/review`: a code review of the current changes, as Codex's `/review`
//! runs one.
//!
//! The TUI names the target and the host runs the review as a turn of the
//! session (`review/start`), as Codex's app server runs it: the rubric, the
//! reviewer's model (`review_model`, else the session's) and the merge base
//! are the host's. What `/review` reviews:
//!
//! - `/review`: the uncommitted changes (staged, unstaged, untracked);
//! - `/review <branch>`: the changes against that branch, from the merge
//!   base;
//! - `/review <commit>`: the changes that commit made;
//! - `/review <anything else>`: those words, as the reviewer's instructions.
//!
//! The turn opens with an `enteredReviewMode` item, drawn as the review's
//! banner, with the reviewer's tool calls folded under it as a sub-agent's
//! are; its `exitedReviewMode` item carries the findings, listed here. The
//! session's history then holds them, so "fix the P1" works.

use std::path::Path;

use koda_client::protocol::review::ReviewTarget;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::{CommandOutcome, TuiContext};
use crate::tui_output;

/// Run git in `dir` for one line of output.
fn git_line(dir: &Path, args: &[&str]) -> Option<String> {
    let output = koda_git::command(dir, koda_git::Operation::Metadata)
        .ok()?
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let line = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!line.is_empty()).then_some(line)
}

/// What `/review <arg>` names in the repository at `dir`: a branch first
/// (a branch is a commit too), then a commit, else instructions.
pub(crate) fn resolve_target(dir: &Path, arg: &str) -> ReviewTarget {
    let arg = arg.trim();
    if arg.is_empty() {
        return ReviewTarget::UncommittedChanges;
    }
    let one_word = !arg.contains(char::is_whitespace);
    let is_branch = one_word
        && ["refs/heads/", "refs/remotes/"].iter().any(|prefix| {
            git_line(
                dir,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{prefix}{arg}"),
                ],
            )
            .is_some()
        });
    if is_branch {
        return ReviewTarget::BaseBranch {
            branch: arg.to_string(),
        };
    }
    let commit = one_word
        .then(|| {
            git_line(
                dir,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{arg}^{{commit}}"),
                ],
            )
        })
        .flatten();
    match commit {
        Some(sha) => ReviewTarget::Commit {
            title: git_line(dir, &["log", "-1", "--format=%s", &sha]),
            sha,
        },
        None => ReviewTarget::Custom {
            instructions: arg.to_string(),
        },
    }
}

/// The review's banner, from its `enteredReviewMode` item.
pub(crate) fn banner(review: &str) -> Line<'static> {
    Line::styled(
        format!("  \u{2500}\u{2500}\u{2500} review: {review} \u{2500}\u{2500}\u{2500}"),
        tui_output::DIM,
    )
}

/// The review's findings, from its `exitedReviewMode` item's text, which is
/// Codex's (`render_review_output_text`): the verdict's explanation, then,
/// after `Review comment:` or `Full review comments:`, each finding as
/// `- Title — /path:start-end` with its body indented below. Listed with
/// the title marked and the place relative to `root`; `label` names what
/// was reviewed.
pub(crate) fn findings_lines(label: &str, review: &str, root: &Path) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::default(),
        Line::styled(
            format!("  Review of {label}"),
            Style::default().fg(Color::Cyan),
        ),
    ];
    let mut in_findings = false;
    for line in review.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if !in_findings && matches!(line, "Review comment:" | "Full review comments:") {
            in_findings = true;
            continue;
        }
        if !in_findings {
            lines.push(Line::from(format!("  {line}")));
            continue;
        }
        if let Some(finding) = line.strip_prefix("- ") {
            let (title, place) = match finding.rsplit_once(" \u{2014} ") {
                Some((title, place)) => (title, Some(relative_place(place, root))),
                None => (finding, None),
            };
            let mut spans = vec![Span::styled(
                format!("  \u{2022} {title}"),
                Style::default().fg(Color::Yellow),
            )];
            if let Some(place) = place {
                spans.push(Span::styled(format!("  {place}"), tui_output::DIM));
            }
            lines.push(Line::from(spans));
        } else {
            lines.push(Line::styled(
                format!("    {}", line.trim_start()),
                tui_output::DIM,
            ));
        }
    }
    lines
}

/// `/path/file.rs:10-12` with the path relative to `root`, and a single
/// line as one number.
fn relative_place(place: &str, root: &Path) -> String {
    let (path, range) = match place.rsplit_once(':') {
        Some((path, range)) if range.chars().all(|c| c.is_ascii_digit() || c == '-') => {
            (path, Some(range))
        }
        _ => (place, None),
    };
    let path = Path::new(path);
    let path = path
        .strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string();
    match range.map(|range| range.split_once('-').unwrap_or((range, range))) {
        Some((start, end)) if start == end => format!("{path}:{start}"),
        Some((start, end)) => format!("{path}:{start}-{end}"),
        None => path,
    }
}

impl TuiContext {
    /// `/review [target]`: what to review, for the host to review as a turn.
    pub(crate) async fn enter_review(&mut self, arg: &str) -> CommandOutcome {
        if self.side.is_some() {
            tui_output::warn_msg(
                &mut self.scroll_buffer,
                "Finish the side conversation first: Ctrl+C on an empty prompt returns."
                    .to_string(),
            );
            return CommandOutcome::Handled;
        }
        CommandOutcome::Review(resolve_target(&self.project_root, arg))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(status.status.success(), "git {args:?}: {status:?}");
    }

    #[test]
    fn a_target_is_a_branch_then_a_commit_then_instructions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join("a.txt"), "a").unwrap();
        git(root, &["add", "a.txt"]);
        git(root, &["commit", "-q", "-m", "first commit"]);
        git(root, &["checkout", "-q", "-b", "topic"]);
        std::fs::write(root.join("a.txt"), "b").unwrap();
        git(root, &["commit", "-q", "-am", "second commit"]);

        assert_eq!(resolve_target(root, "  "), ReviewTarget::UncommittedChanges);
        assert_eq!(
            resolve_target(root, "main"),
            ReviewTarget::BaseBranch {
                branch: "main".into()
            }
        );
        let ReviewTarget::Commit { sha, title } = resolve_target(root, "HEAD") else {
            panic!("HEAD is a commit");
        };
        assert_eq!(sha.len(), 40, "{sha}");
        assert_eq!(title.as_deref(), Some("second commit"));
        assert_eq!(
            resolve_target(root, "look at error handling"),
            ReviewTarget::Custom {
                instructions: "look at error handling".into()
            }
        );
    }

    /// The host's review text (Codex's words) is listed as the findings:
    /// titles marked, places relative to the project.
    #[test]
    fn findings_are_listed_from_the_reviews_text() {
        let review = "It drops data.\n\nFull review comments:\n\n\
                      - [P1] Off by one in the loop \u{2014} /repo/src/lib.rs:10-12\n  \
                      The loop skips the last item.\n\n\
                      - [P3] Name it better \u{2014} /repo/src/a.rs:4-4\n  Nit.";
        let text: Vec<String> = findings_lines("current changes", review, Path::new("/repo"))
            .iter()
            .map(|l| l.to_string())
            .collect();
        assert_eq!(text[1], "  Review of current changes");
        assert_eq!(text[2], "  It drops data.");
        assert_eq!(
            text[3],
            "  \u{2022} [P1] Off by one in the loop  src/lib.rs:10-12"
        );
        assert_eq!(text[4], "    The loop skips the last item.");
        assert_eq!(text[5], "  \u{2022} [P3] Name it better  src/a.rs:4");
        let none: Vec<String> = findings_lines("x", "Looks right.", Path::new("/"))
            .iter()
            .map(|l| l.to_string())
            .collect();
        assert_eq!(none[2..], ["  Looks right."]);
    }
}
