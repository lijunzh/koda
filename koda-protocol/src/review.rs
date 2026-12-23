//! Code review: `review/start` runs a review of the session's changes as a
//! turn of the session, Codex's `review/start`
//! (`app-server-protocol/src/protocol/v2/review.rs`).
//!
//! The turn opens with an `enteredReviewMode` item naming what is reviewed,
//! carries the reviewer's tool calls under that item, and ends with an
//! `exitedReviewMode` item holding the review as text, followed by the same
//! text as the turn's `agentMessage`. The session's history then holds the
//! review, so the next prompt can ask to fix a finding.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The `exitedReviewMode` item's text when the review produced none (it was
/// interrupted or failed), Codex's `REVIEW_FALLBACK_MESSAGE`.
pub const REVIEW_FALLBACK_MESSAGE: &str = "Reviewer failed to output a response.";

/// Where a review runs, as Codex's `ReviewDelivery`: only on the session
/// named, as Codex now runs every review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ReviewDelivery {
    /// On the session named, as one of its turns.
    Inline,
}

/// `review/start`: have a reviewer look at the session's changes, as a turn
/// of the session. The reviewer runs on `review_model` (else the session's
/// model) in Plan, without the session's conversation, and asks nothing. The
/// turn opens with an `enteredReviewMode` item and ends with an
/// `exitedReviewMode` item and an `agentMessage`, which both hold the findings;
/// the session's history keeps them, so a next turn can ask to fix one. It can
/// be interrupted, not steered. Refused while a turn runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewStartParams {
    /// The session the review runs in.
    pub session_id: String,
    /// What to review.
    pub target: ReviewTarget,
    /// Reviews run inline on the session named. Omit it or pass `inline`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<ReviewDelivery>,
}

/// The answer to `review/start`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewStartResponse {
    /// The review's turn, in progress. Its items come as notifications,
    /// as a `turn/start` turn's do.
    pub turn: crate::turn::Turn,
    /// The session the review runs in: the one `review/start` named.
    pub review_session_id: String,
}

/// What a review looks at, as Codex's `ReviewTarget`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ReviewTarget {
    /// The working tree: staged, unstaged and untracked files.
    UncommittedChanges,
    /// The changes between the current branch and `branch`, from their
    /// merge base, which Koda finds.
    #[serde(rename_all = "camelCase")]
    BaseBranch {
        /// The branch to compare with.
        branch: String,
    },
    /// The changes one commit made.
    #[serde(rename_all = "camelCase")]
    Commit {
        /// The commit.
        sha: String,
        /// Its subject, for the reviewer's request and for clients.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// The reviewer's instructions, as the user wrote them.
    #[serde(rename_all = "camelCase")]
    Custom {
        /// The instructions.
        instructions: String,
    },
}

impl ReviewTarget {
    /// The target with its words trimmed, or why it can't be reviewed: an
    /// empty branch, commit or instructions, as Codex refuses them. An
    /// empty title is dropped.
    pub fn validated(self) -> Result<Self, &'static str> {
        let trimmed = |text: String| text.trim().to_string();
        match self {
            Self::UncommittedChanges => Ok(Self::UncommittedChanges),
            Self::BaseBranch { branch } => match trimmed(branch) {
                branch if branch.is_empty() => Err("branch must not be empty"),
                branch => Ok(Self::BaseBranch { branch }),
            },
            Self::Commit { sha, title } => match trimmed(sha) {
                sha if sha.is_empty() => Err("sha must not be empty"),
                sha => Ok(Self::Commit {
                    sha,
                    title: title.map(trimmed).filter(|title| !title.is_empty()),
                }),
            },
            Self::Custom { instructions } => match trimmed(instructions) {
                instructions if instructions.is_empty() => Err("instructions must not be empty"),
                instructions => Ok(Self::Custom { instructions }),
            },
        }
    }

    /// What the review is of, in a few words, as Codex's
    /// `user_facing_hint`: the `enteredReviewMode` item's `review`.
    pub fn hint(&self) -> String {
        match self {
            Self::UncommittedChanges => "current changes".to_string(),
            Self::BaseBranch { branch } => format!("changes against '{branch}'"),
            Self::Commit { sha, title } => {
                let short: String = sha.chars().take(7).collect();
                match title {
                    Some(title) => format!("commit {short}: {title}"),
                    None => format!("commit {short}"),
                }
            }
            Self::Custom { instructions } => instructions.trim().to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `review/start` goes on the wire as Codex's, with session for thread.
    #[test]
    fn review_start_is_on_the_wire_as_codexs() {
        let cases = [
            (
                json!({"sessionId": "s", "target": {"type": "uncommittedChanges"}}),
                ReviewTarget::UncommittedChanges,
            ),
            (
                json!({"sessionId": "s", "target": {"type": "baseBranch", "branch": "main"},
                       "delivery": "inline"}),
                ReviewTarget::BaseBranch {
                    branch: "main".into(),
                },
            ),
            (
                json!({"sessionId": "s",
                       "target": {"type": "commit", "sha": "abc1234", "title": "Fix it"}}),
                ReviewTarget::Commit {
                    sha: "abc1234".into(),
                    title: Some("Fix it".into()),
                },
            ),
            (
                json!({"sessionId": "s",
                       "target": {"type": "custom", "instructions": "look at errors"}}),
                ReviewTarget::Custom {
                    instructions: "look at errors".into(),
                },
            ),
        ];
        for (wire, target) in cases {
            let params: ReviewStartParams = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(params.target, target, "{wire}");
            assert_eq!(serde_json::to_value(&params).unwrap(), wire);
        }
        assert!(
            serde_json::from_value::<ReviewStartParams>(json!({
                "sessionId": "s", "target": {"type": "uncommittedChanges"}, "delivery": "detached"
            }))
            .is_err(),
            "only inline delivery"
        );
        let answer: ReviewStartResponse = serde_json::from_value(json!({
            "turn": {"id": "t", "status": "inProgress", "error": null, "usage": null,
                     "durationMs": null},
            "reviewSessionId": "s",
        }))
        .unwrap();
        assert_eq!(answer.review_session_id, "s");
    }

    #[test]
    fn a_target_without_its_words_is_refused_as_codex_refuses_it() {
        let cases = [
            (
                ReviewTarget::BaseBranch { branch: " ".into() },
                Err("branch must not be empty"),
            ),
            (
                ReviewTarget::Commit {
                    sha: "".into(),
                    title: None,
                },
                Err("sha must not be empty"),
            ),
            (
                ReviewTarget::Custom {
                    instructions: "\n".into(),
                },
                Err("instructions must not be empty"),
            ),
            (
                ReviewTarget::Commit {
                    sha: " abc ".into(),
                    title: Some(" ".into()),
                },
                Ok(ReviewTarget::Commit {
                    sha: "abc".into(),
                    title: None,
                }),
            ),
        ];
        for (target, expected) in cases {
            assert_eq!(target.clone().validated(), expected, "{target:?}");
        }
    }

    #[test]
    fn the_hint_names_the_target_as_codexs_does() {
        let cases = [
            (ReviewTarget::UncommittedChanges, "current changes"),
            (
                ReviewTarget::BaseBranch {
                    branch: "main".into(),
                },
                "changes against 'main'",
            ),
            (
                ReviewTarget::Commit {
                    sha: "0123456789".into(),
                    title: Some("Fix it".into()),
                },
                "commit 0123456: Fix it",
            ),
            (
                ReviewTarget::Commit {
                    sha: "0123456789".into(),
                    title: None,
                },
                "commit 0123456",
            ),
            (
                ReviewTarget::Custom {
                    instructions: " look at errors ".into(),
                },
                "look at errors",
            ),
        ];
        for (target, hint) in cases {
            assert_eq!(target.hint(), hint, "{target:?}");
        }
    }
}
