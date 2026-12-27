//! `gitDiffToRemote`: what a folder's working tree changes against the
//! closest commit a remote has, for a client's view of everything a thread
//! changed, its commands' and sub-agents' edits included, where
//! `turn/diff/updated` has only Koda's own edits.
//!
//! Codex's method, in its shape (`codex-rs/app-server-protocol`, v1, at
//! upstream commit `b2d7473520`), with two fields more, `baseRef` and
//! `untrackedLeftOut`, and the base found as `koda_git::diff_to_remote` says: the fork point rather than
//! the remote branch's tip, and `HEAD` when no remote branch has a commit in
//! `HEAD`'s history.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `gitDiffToRemote`: what a folder's working tree changes against the
/// closest commit a remote has, the branch's fork point, or against `HEAD`
/// when no remote branch has a commit of its history. It runs no program the
/// repository's config names, and reaches no network.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GitDiffToRemoteParams {
    /// The folder, absolute: its repository is the one compared.
    pub cwd: String,
}

/// The answer to `gitDiffToRemote`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GitDiffToRemoteResponse {
    /// The commit compared against.
    pub sha: String,
    /// A unified diff with `a/` and `b/` paths: the tracked files against
    /// `sha`, then each untracked file that isn't ignored, as added.
    pub diff: String,
    /// The remote branch `sha` is on, such as `origin/main`; absent when
    /// `sha` is `HEAD`, since no remote branch has a commit in its history.
    /// Koda's: Codex answers with the commit alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// How many untracked files `diff` leaves out, when there are more than
    /// 2,000 of them or more than 4 MiB, one alone is larger than that, or one
    /// can't be read. Koda's: Codex has no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untracked_left_out: Option<u32>,
}
