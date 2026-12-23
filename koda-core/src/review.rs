//! Code review (`review/start`), as Codex's review task runs one
//! (`core/src/tasks/review.rs`, `core/src/session/review.rs`).
//!
//! A review is a turn of the session. It says what it reviews
//! ([`crate::engine::EngineEvent::ReviewEntered`]), runs a reviewer on the sub-agent
//! machinery (`sub_agent_dispatch::run_reviewer`, the main inference loop)
//! with Codex's rubric as its instructions and the request for the target as
//! its prompt, then records the outcome in the session's history in Codex's
//! words: a user message saying a review ran, with its findings, and an
//! assistant message with the review as text, which the turn's clients see
//! as its answer. The next turn's request carries both, so "fix the P1"
//! works, as in Codex.
//!
//! The reviewer runs on `review_model` from the config file when it names
//! one, else on the session's model (the host resolves which), in Plan trust
//! with nothing that asks. Codex gives its reviewer the approval policy
//! `Never`; Koda's equivalent is Plan with no approver: commands run in the
//! read-only sandbox, so `git diff` and `rg` work, edits are refused, and a
//! call that would need a yes is declined without asking anyone. Codex turns
//! off web search and multi-agent tools for it; Koda takes away `WebSearch`,
//! `WebFetch` (the rest of its web access) and the agent tools, and, as for
//! every sub-agent, `AskUser`.
//!
//! The reviewer's tool calls reach the turn's clients as a sub-agent's do,
//! under the `enteredReviewMode` item; its own text doesn't, as Codex hides
//! the reviewer's agent messages: the review arrives as the parsed result.
//!
//! # Provenance
//!
//! `review_prompts/rubric.md` is Codex's `prompts/templates/review/rubric.md`
//! verbatim (at openai/codex `05ae1b0fdd5ab412d24248acc76c5d9f6f275440`,
//! unchanged at `8e5955ebab`). `review_prompts/exit_success.xml` and
//! `exit_interrupted.xml` are Codex's `prompts/templates/review/` files
//! verbatim, and the request texts ([`review_prompt`](crate::review::review_prompt)), the findings block
//! ([`format_review_findings_block`](crate::review::format_review_findings_block), [`render_review_output_text`](crate::review::render_review_output_text)) and the
//! interrupted answer are Codex's (`prompts/src/review_request.rs`,
//! `protocol/src/review_format.rs`, `core/src/tasks/review.rs`), at
//! `8e5955ebab2f6a9d8a7d531cd2791d478d44b5ac`, under the Apache License 2.0
//! (see `NOTICE`).

use std::path::Path;

use koda_protocol::review::ReviewTarget;
use koda_state::db::{Database, Role};
use koda_state::session_store::SessionStore as _;

use crate::engine::{EngineEvent, EngineSink};

/// Codex's review rubric, verbatim: the reviewer's instructions.
pub const REVIEW_RUBRIC: &str = include_str!("review_prompts/rubric.md");

/// What the session's history records after a review that finished.
const EXIT_SUCCESS: &str = include_str!("review_prompts/exit_success.xml");

/// What it records after one that was interrupted or failed.
const EXIT_INTERRUPTED: &str = include_str!("review_prompts/exit_interrupted.xml");

pub use koda_protocol::review::REVIEW_FALLBACK_MESSAGE;

/// The assistant's message after a review that didn't finish, Codex's.
const INTERRUPTED_ANSWER: &str =
    "Review was interrupted. Please re-run /review and wait for it to complete.";

/// The name the reviewer runs under, as a sub-agent's.
pub(crate) const REVIEWER: &str = "review";

/// Tools the reviewer doesn't get beyond what no sub-agent gets: the web,
/// as Codex turns web search off for its reviewer, and the agent list,
/// with the agent tools Codex's collab features would give.
const REVIEWER_DENIED: &[&str] = &["WebSearch", "WebFetch", "ListAgents"];

/// The reviewer's config: `base` (the session's, on the review model) with
/// the rubric as its instructions, Plan trust and no web.
pub(crate) fn reviewer_config(base: &crate::config::KodaConfig) -> crate::config::KodaConfig {
    let mut config = base.clone();
    config.agent_name = REVIEWER.to_string();
    config.system_prompt = REVIEW_RUBRIC.to_string();
    config.developer_instructions = None;
    config.trust = crate::trust::TrustMode::Plan;
    // Its own tools, not those of the agent the session runs: Codex's
    // reviewer doesn't take over its session's allowlist either. Without
    // `Bash` it couldn't read the diff.
    config.allowed_tools.clear();
    config.disallowed_tools = REVIEWER_DENIED.iter().map(|n| n.to_string()).collect();
    config
}

const UNCOMMITTED_PROMPT: &str = "Review the current code changes (staged, unstaged, and \
untracked files) and provide prioritized findings.";

/// The reviewer's request for `target`, in Codex's words. For a base branch
/// the merge base is found here, in `cwd`, as Codex's `review_prompt` finds
/// it; without one the reviewer is told how to find it.
pub async fn review_prompt(target: &ReviewTarget, cwd: &Path) -> String {
    match target {
        ReviewTarget::UncommittedChanges => UNCOMMITTED_PROMPT.to_string(),
        ReviewTarget::BaseBranch { branch } => match merge_base_with_head(cwd, branch).await {
            Some(sha) => format!(
                "Review the code changes against the base branch '{branch}'. The merge base \
                 commit for this comparison is {sha}. Run `git diff {sha}` to inspect the \
                 changes relative to {branch}. Provide prioritized, actionable findings."
            ),
            None => format!(
                "Review the code changes against the base branch '{branch}'. Start by finding \
                 the merge diff between the current branch and {branch}'s upstream e.g. (`git \
                 merge-base HEAD \"$(git rev-parse --abbrev-ref \"{branch}@{{upstream}}\")\"`), \
                 then run `git diff` against that SHA to see what changes we would merge into \
                 the {branch} branch. Provide prioritized, actionable findings."
            ),
        },
        ReviewTarget::Commit {
            sha,
            title: Some(title),
        } => format!(
            "Review the code changes introduced by commit {sha} (\"{title}\"). Provide \
             prioritized, actionable findings."
        ),
        ReviewTarget::Commit { sha, title: None } => format!(
            "Review the code changes introduced by commit {sha}. Provide prioritized, \
             actionable findings."
        ),
        ReviewTarget::Custom { instructions } => instructions.trim().to_string(),
    }
}

/// One line of git's output in `dir`, if it ran and printed something.
async fn git_line(dir: &Path, args: &[&str]) -> Option<String> {
    let mut command = koda_git::tokio_command(dir, koda_git::Operation::Metadata)
        .await
        .ok()?;
    let output = command.args(args).output().await.ok()?;
    if !output.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!line.is_empty()).then_some(line)
}

/// The merge base of `HEAD` and `branch` in the repository at `cwd`, as
/// Codex's `merge_base_with_head`: against the branch's upstream when that
/// is ahead of it, so a stale local `main` doesn't widen the diff. `None`
/// outside a repository, without a `HEAD`, or when `branch` names nothing.
pub async fn merge_base_with_head(cwd: &Path, branch: &str) -> Option<String> {
    let head = git_line(cwd, &["rev-parse", "--verify", "HEAD"]).await?;
    let branch_ref = git_line(cwd, &["rev-parse", "--verify", branch]).await?;
    let upstream_ahead = async {
        let upstream = git_line(
            cwd,
            &[
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                &format!("{branch}@{{upstream}}"),
            ],
        )
        .await?;
        let counts = git_line(
            cwd,
            &[
                "rev-list",
                "--left-right",
                "--count",
                &format!("{branch}...{upstream}"),
            ],
        )
        .await?;
        let ahead: i64 = counts
            .split_whitespace()
            .nth(1)
            .and_then(|right| right.parse().ok())
            .unwrap_or(0);
        if ahead > 0 {
            git_line(cwd, &["rev-parse", "--verify", &upstream]).await
        } else {
            None
        }
    };
    let preferred = upstream_ahead.await.unwrap_or(branch_ref);
    git_line(cwd, &["merge-base", &head, &preferred]).await
}

/// The review, as the rubric asks for it: Codex's `ReviewOutputEvent`. Read
/// leniently (a finding without a priority or a place still counts), where
/// Codex's falls back to plain text, so the findings a model gave are kept.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
pub struct ReviewOutput {
    /// What it found.
    #[serde(default)]
    pub findings: Vec<ReviewFinding>,
    /// `patch is correct` or `patch is incorrect`.
    #[serde(default)]
    pub overall_correctness: String,
    /// Why, in a few sentences.
    #[serde(default)]
    pub overall_explanation: String,
    /// How sure the reviewer is, 0 to 1.
    #[serde(default)]
    pub overall_confidence_score: f32,
}

/// One finding, Codex's `ReviewFinding`.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct ReviewFinding {
    /// What is wrong, tagged with its priority (`[P1] ...`).
    pub title: String,
    /// Why, in a paragraph.
    #[serde(default)]
    pub body: String,
    /// How sure the reviewer is, 0 to 1.
    #[serde(default)]
    pub confidence_score: f32,
    /// 0 (P0) to 3 (P3), when given.
    #[serde(default)]
    pub priority: Option<i32>,
    /// Where it is, when given.
    #[serde(default)]
    pub code_location: Option<ReviewCodeLocation>,
}

/// Where a finding is, Codex's `ReviewCodeLocation`.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct ReviewCodeLocation {
    /// The file.
    pub absolute_file_path: String,
    /// Its lines.
    pub line_range: ReviewLineRange,
}

/// Lines of a file, both ends included, Codex's `ReviewLineRange`.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct ReviewLineRange {
    /// The first line.
    pub start: u32,
    /// The last line.
    pub end: u32,
}

/// The review in the reviewer's reply, as Codex's
/// `parse_review_output_event` reads it: the reply as JSON, else the JSON
/// object inside it (fenced, say), else the reply as the explanation.
pub fn parse_review_output(text: &str) -> ReviewOutput {
    let parse = |json: &str| {
        serde_json::from_str::<ReviewOutput>(json)
            .ok()
            .filter(|output| {
                // An object that isn't a review (`{}`) is not one.
                !output.findings.is_empty()
                    || !output.overall_explanation.trim().is_empty()
                    || !output.overall_correctness.trim().is_empty()
            })
    };
    if let Some(output) = parse(text) {
        return output;
    }
    if let (Some(start), Some(end)) = (text.find('{'), text.rfind('}'))
        && start < end
        && let Some(output) = text.get(start..=end).and_then(parse)
    {
        return output;
    }
    ReviewOutput {
        overall_explanation: text.to_string(),
        ..Default::default()
    }
}

/// The findings as plain lines, Codex's `format_review_findings_block`
/// without its selection marks: a heading, then `- Title — path:start-end`
/// with the body indented below, each after a blank line.
pub fn format_review_findings_block(findings: &[ReviewFinding]) -> String {
    let mut lines = vec![String::new()];
    lines.push(if findings.len() > 1 {
        "Full review comments:".to_string()
    } else {
        "Review comment:".to_string()
    });
    for finding in findings {
        lines.push(String::new());
        // Codex's finding always has a place; Koda's may not.
        match &finding.code_location {
            Some(location) => lines.push(format!(
                "- {} \u{2014} {}:{}-{}",
                finding.title,
                location.absolute_file_path,
                location.line_range.start,
                location.line_range.end
            )),
            None => lines.push(format!("- {}", finding.title)),
        }
        for body in finding.body.lines() {
            lines.push(format!("  {body}"));
        }
    }
    lines.join("\n")
}

/// The review as text for a person, Codex's `render_review_output_text`:
/// the explanation, then the findings, or [`REVIEW_FALLBACK_MESSAGE`].
pub fn render_review_output_text(output: &ReviewOutput) -> String {
    let mut sections = Vec::new();
    let explanation = output.overall_explanation.trim();
    if !explanation.is_empty() {
        sections.push(explanation.to_string());
    }
    if !output.findings.is_empty() {
        let findings = format_review_findings_block(&output.findings);
        let findings = findings.trim();
        if !findings.is_empty() {
            sections.push(findings.to_string());
        }
    }
    if sections.is_empty() {
        REVIEW_FALLBACK_MESSAGE.to_string()
    } else {
        sections.join("\n\n")
    }
}

/// The `exitedReviewMode` item's text, as Codex's `review_output_text`.
pub fn review_output_text(output: Option<&ReviewOutput>) -> String {
    output
        .map(render_review_output_text)
        .unwrap_or_else(|| REVIEW_FALLBACK_MESSAGE.to_string())
}

/// What the session's history records after a review, Codex's
/// `exit_review_mode`: the user's message (the review's findings, or that it
/// was interrupted) and the assistant's.
fn exit_messages(output: Option<&ReviewOutput>) -> (String, String) {
    let Some(output) = output else {
        return (EXIT_INTERRUPTED.to_string(), INTERRUPTED_ANSWER.to_string());
    };
    let mut findings = String::new();
    let explanation = output.overall_explanation.trim();
    if !explanation.is_empty() {
        findings.push_str(explanation);
    }
    if !output.findings.is_empty() {
        findings.push('\n');
        findings.push_str(&format_review_findings_block(&output.findings));
    }
    (
        EXIT_SUCCESS.replace("{{results}}", &findings),
        render_review_output_text(output),
    )
}

/// End the review, as Codex's `exit_review_mode` does: record the user's
/// message in the session's history, say the review ended
/// ([`EngineEvent::ReviewExited`]), then record the assistant's message and
/// send it as the turn's answer. `output` is `None` when the review was
/// interrupted or failed.
pub(crate) async fn exit_review_mode(
    db: &Database,
    session_id: &str,
    output: Option<&ReviewOutput>,
    sink: &dyn EngineSink,
) -> anyhow::Result<()> {
    let (user, assistant) = exit_messages(output);
    db.insert_message(session_id, &Role::User, Some(&user), None, None, None)
        .await?;
    sink.emit(EngineEvent::ReviewExited {
        id: uuid::Uuid::new_v4().to_string(),
        review: review_output_text(output),
    });
    let id = db
        .insert_message(
            session_id,
            &Role::Assistant,
            Some(&assistant),
            None,
            None,
            None,
        )
        .await?;
    db.mark_message_complete(id).await?;
    sink.emit(EngineEvent::ResponseStart);
    sink.emit(EngineEvent::TextDelta { text: assistant });
    sink.emit(EngineEvent::TextDone {
        tools_follow: Some(false),
    });
    Ok(())
}

/// What the reviewer's run sends to the turn: everything a sub-agent's
/// does, under the `enteredReviewMode` item, except its own text, which
/// Codex hides too (`process_review_events`): the review arrives parsed.
/// Nobody answers for it ([`EngineSink::can_ask`]), so its prompt doesn't
/// point it at ways out of the sandbox it can't take.
pub(crate) struct ReviewerSink<'a> {
    inner: &'a dyn EngineSink,
    /// The `enteredReviewMode` item.
    parent: String,
}

impl<'a> ReviewerSink<'a> {
    pub(crate) fn new(inner: &'a dyn EngineSink, parent: String) -> Self {
        Self { inner, parent }
    }
}

impl EngineSink for ReviewerSink<'_> {
    fn can_ask(&self) -> bool {
        false
    }

    fn turn_budget(&self) -> Option<&crate::budget::TurnBudget> {
        self.inner.turn_budget()
    }

    fn emit(&self, event: EngineEvent) {
        match event {
            EngineEvent::ResponseStart
            | EngineEvent::TextDelta { .. }
            | EngineEvent::TextDone { .. } => {}
            event => self.inner.emit_child(&self.parent, event),
        }
    }

    fn emit_child(&self, parent_id: &str, event: EngineEvent) {
        self.inner.emit_child(parent_id, event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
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
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    fn stdout(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// The reviewer has its own tools, whatever the session's agent has: one
    /// without `Bash` couldn't read the diff.
    #[test]
    fn the_reviewer_does_not_take_the_agents_lists() {
        let names = |list: &[&str]| -> Vec<String> { list.iter().map(|n| n.to_string()).collect() };
        for (allowed, denied) in [
            (names(&["Read", "WebSearch"]), vec![]),
            (vec![], names(&["Bash"])),
        ] {
            let mut session = crate::config::KodaConfig::default_for_testing(
                crate::config::ProviderType::LMStudio,
            );
            session.allowed_tools = allowed;
            session.disallowed_tools = denied;
            let config = reviewer_config(&session);
            assert!(
                config.allowed_tools.is_empty(),
                "{:?}",
                config.allowed_tools
            );
            assert_eq!(config.disallowed_tools, names(REVIEWER_DENIED));
        }
    }

    /// A base branch's request names the merge base Koda found, against
    /// the branch's upstream when that is ahead, as Codex's does; without a
    /// merge base the reviewer is told how to find one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_base_branch_review_names_the_merge_base() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join("a.txt"), "a").unwrap();
        git(root, &["add", "a.txt"]);
        git(root, &["commit", "-q", "-m", "first"]);
        let first = stdout(root, &["rev-parse", "HEAD"]);
        git(root, &["checkout", "-q", "-b", "topic"]);
        std::fs::write(root.join("a.txt"), "b").unwrap();
        git(root, &["commit", "-q", "-am", "second"]);

        let branch = |branch: &str| ReviewTarget::BaseBranch {
            branch: branch.into(),
        };
        let prompt = review_prompt(&branch("main"), root).await;
        assert!(prompt.contains(&format!("git diff {first}")), "{prompt}");
        let prompt = review_prompt(&branch("nowhere"), root).await;
        assert!(
            prompt.contains("Start by finding the merge diff"),
            "{prompt}"
        );

        // `main`'s upstream has moved on: the merge base is with it.
        git(root, &["checkout", "-q", "-b", "upstream", "main"]);
        std::fs::write(root.join("b.txt"), "b").unwrap();
        git(root, &["add", "b.txt"]);
        git(root, &["commit", "-q", "-m", "upstream work"]);
        git(root, &["checkout", "-q", "topic"]);
        git(root, &["merge", "-q", "--no-edit", "upstream"]);
        let upstream = stdout(root, &["rev-parse", "upstream"]);
        git(
            root,
            &["branch", "-q", "--set-upstream-to=upstream", "main"],
        );
        assert_eq!(
            merge_base_with_head(root, "main").await.as_deref(),
            Some(upstream.as_str())
        );
    }

    #[test]
    fn the_review_is_read_from_the_reply_as_codex_reads_it() {
        let json = r#"{"findings": [{"title": "[P1] Off by one", "body": "Skips the last.",
            "confidence_score": 0.9, "priority": 1,
            "code_location": {"absolute_file_path": "/r/src/lib.rs",
                              "line_range": {"start": 10, "end": 12}}}],
            "overall_correctness": "patch is incorrect", "overall_explanation": "It drops data.",
            "overall_confidence_score": 0.8}"#;
        let fenced = format!("Here it is:\n```json\n{json}\n```");
        let cases = [
            (json.to_string(), 1, "It drops data."),
            (fenced, 1, "It drops data."),
            ("Looks fine to me.".to_string(), 0, "Looks fine to me."),
            ("{}".to_string(), 0, "{}"),
        ];
        for (reply, findings, explanation) in cases {
            let output = parse_review_output(&reply);
            assert_eq!(output.findings.len(), findings, "{reply}");
            assert_eq!(output.overall_explanation, explanation, "{reply}");
        }
    }

    #[test]
    fn the_history_records_the_review_in_codexs_words() {
        let output = parse_review_output(
            r#"{"findings": [{"title": "[P1] Off by one", "body": "Skips the last.",
                "code_location": {"absolute_file_path": "/r/src/lib.rs",
                                  "line_range": {"start": 10, "end": 12}}}],
                "overall_explanation": "It drops data."}"#,
        );
        let (user, assistant) = exit_messages(Some(&output));
        assert!(user.starts_with("<user_action>\n  <context>User initiated a review task."));
        assert!(
            user.contains(
                "<results>\n  It drops data.\n\nReview comment:\n\n\
                 - [P1] Off by one \u{2014} /r/src/lib.rs:10-12\n  Skips the last.\n  </results>"
            ),
            "{user}"
        );
        assert_eq!(
            assistant,
            "It drops data.\n\nReview comment:\n\n\
             - [P1] Off by one \u{2014} /r/src/lib.rs:10-12\n  Skips the last."
        );
        assert_eq!(review_output_text(Some(&output)), assistant);

        let (user, assistant) = exit_messages(None);
        assert!(user.contains("but was interrupted"), "{user}");
        assert!(assistant.starts_with("Review was interrupted."));
        assert_eq!(review_output_text(None), REVIEW_FALLBACK_MESSAGE);
        assert_eq!(
            render_review_output_text(&ReviewOutput::default()),
            REVIEW_FALLBACK_MESSAGE
        );
        assert!(REVIEW_RUBRIC.starts_with("# Review guidelines:"));
    }
}
