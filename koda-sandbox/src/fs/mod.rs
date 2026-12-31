//! The file system as the file tools (Read, Write, Edit, Glob, Grep — in
//! `koda-core::tools`) see it: the [`FileSystem`] trait.
//!
//! - [`LocalFileSystem`] — direct `tokio::fs`, no policy enforcement. Every
//!   read goes through it, in Koda's process, and so do writes on a machine
//!   with no sandbox.
//! - [`SandboxedFileSystem`] — writes and searches, through a worker inside the
//!   kernel sandbox, which refuses what the policy doesn't allow. koda-core's
//!   `write_sandbox` puts the two behind the trait for each call.
//!
//! ## Why not put this in `koda-core::tools`?
//!
//! The worker writes with [`LocalFileSystem`], and koda-core depends on this
//! crate, not the other way round.
//!
//! ## Error model
//!
//! [`FsError`] is intentionally coarse — fine-grained classification
//! belongs at the calling tool's level (e.g. "path not found" → user
//! message vs. "policy denied" → "this path is outside your write
//! permissions").

use async_trait::async_trait;
use std::path::{Path, PathBuf};

pub mod local;
pub mod policy;
#[cfg(unix)]
pub mod sandboxed;

pub use local::LocalFileSystem;
pub use policy::verify_mutation_safe;
#[cfg(unix)]
pub use sandboxed::{SandboxedFileSystem, is_refused};

/// Abstraction over filesystem operations needed by the file tools.
///
/// All methods are `async`: a write may round-trip to a worker process.
///
/// `Send + Sync` are required because the file tools are dispatched
/// by an async runtime that may move the future across threads.
#[async_trait]
pub trait FileSystem: Send + Sync {
    /// Read file contents.
    ///
    /// `max_bytes` caps the returned buffer; `None` reads the whole
    /// file. Tools should pass a tighter cap when the LLM asks for a
    /// head/tail slice.
    async fn read(&self, path: &Path, max_bytes: Option<usize>) -> FsResult<Vec<u8>>;

    /// Overwrite a file with `content`. Creates parent directories if
    /// they don't exist (matches the `Write` tool's current contract).
    /// Returns the number of bytes written.
    async fn write(&self, path: &Path, content: &[u8]) -> FsResult<usize>;

    /// Replace the first occurrence (or all occurrences if `all = true`)
    /// of `old_string` with `new_string` in the file. Returns how many
    /// substitutions happened.
    ///
    /// Errors with [`FsError::EditNotFound`] if `old_string` doesn't
    /// appear in the file — matches the existing `Edit` tool semantics
    /// in `koda-core::tools::file_tools` (LLMs are surprisingly bad at
    /// asserting their own context, so a hard fail beats a silent no-op).
    async fn edit(
        &self,
        path: &Path,
        old_string: &str,
        new_string: &str,
        all: bool,
    ) -> FsResult<usize>;

    /// Expand a glob pattern relative to `root`. Returns matches in
    /// deterministic (sorted) order.
    ///
    /// Honors `.gitignore` / `.ignore` and skips `.git`. Hidden files
    /// match. Directories the pattern or `root` names are searched even
    /// if ignored.
    async fn glob(&self, pattern: &str, root: &Path) -> FsResult<Vec<PathBuf>>;

    /// Recursive regex grep starting at `root`. `include` is an
    /// optional file-glob filter (e.g. `*.rs`).
    ///
    /// Honors `.gitignore` / `.ignore` (via the `ignore` crate's
    /// default walker config) so we don't drown the LLM in matches
    /// from `node_modules/`.
    async fn grep(
        &self,
        pattern: &str,
        root: &Path,
        include: Option<&str>,
    ) -> FsResult<Vec<GrepMatch>>;

    /// What is in the folder `path`, at most `most` entries, in no order. With
    /// `recursive` also what is below it, without
    /// hidden, ignored and build folders. The paths are full ones.
    async fn list(&self, path: &Path, recursive: bool, most: usize) -> FsResult<Vec<Entry>>;

    /// `stat`-like metadata fetch. Follows symlinks (use the
    /// `is_symlink` field on the result to detect when the original
    /// path *was* a link).
    async fn stat(&self, path: &Path) -> FsResult<Metadata>;
}

/// One entry of [`FileSystem::list`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    /// Its full path.
    pub path: PathBuf,
    /// Whether it is a folder.
    pub is_dir: bool,
}

/// One hit of [`FileSystem::grep`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GrepMatch {
    /// File the hit lives in.
    pub path: PathBuf,
    /// 1-based line number (matches `rg`/`grep` convention).
    pub line: usize,
    /// The full matching line, with no trailing newline.
    pub text: String,
}

/// Subset of `std::fs::Metadata` we care about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    /// File size in bytes (0 for directories).
    pub size: u64,
    /// True if the path is a directory.
    pub is_dir: bool,
    /// True if the path itself is a symlink (not its target).
    pub is_symlink: bool,
}

/// Result alias used by every [`FileSystem`] method.
pub type FsResult<T> = Result<T, FsError>;

/// Errors a [`FileSystem`] call can return.
///
/// Coarse on purpose — the file tools translate these into user-facing
/// messages.
#[derive(Debug)]
pub enum FsError {
    /// Underlying IO error (file not found, permission denied, …).
    Io(std::io::Error),
    /// Sandbox policy refused the operation. Only a write through
    /// [`SandboxedFileSystem`] returns this; [`LocalFileSystem`] never does.
    PolicyDenied {
        /// Human-readable explanation suitable for showing the LLM.
        message: String,
    },
    /// `Edit` couldn't find `old_string` in the file.
    EditNotFound {
        /// Path the substring was looked for in.
        path: PathBuf,
    },
    /// Invalid glob/regex/etc. supplied by the caller.
    InvalidPattern {
        /// Human-readable explanation of what was wrong.
        message: String,
    },
    /// Worker process / IPC transport blew up
    /// (`SandboxedFileSystem` only).
    Transport {
        /// Detail describing the transport failure.
        message: String,
    },
}

impl std::fmt::Display for FsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FsError::Io(e) => write!(f, "io error: {e}"),
            FsError::PolicyDenied { message } => write!(f, "policy denied: {message}"),
            FsError::EditNotFound { path } => {
                write!(f, "old_string not found in {}", path.display())
            }
            FsError::InvalidPattern { message } => write!(f, "invalid pattern: {message}"),
            FsError::Transport { message } => write!(f, "fs worker transport: {message}"),
        }
    }
}

impl std::error::Error for FsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FsError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for FsError {
    fn from(e: std::io::Error) -> Self {
        FsError::Io(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _; // for .source()

    // ── Display ──────────────────────────────────────────────────────────
    // Pin the exact wire strings so a message change during refactor
    // gets caught here rather than silently reaching the LLM.

    #[test]
    fn display_io() {
        let e = FsError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, "nope"));
        assert_eq!(e.to_string(), "io error: nope");
    }

    #[test]
    fn display_policy_denied() {
        let e = FsError::PolicyDenied {
            message: "outside write root".into(),
        };
        assert_eq!(e.to_string(), "policy denied: outside write root");
    }

    #[test]
    fn display_edit_not_found() {
        let e = FsError::EditNotFound {
            path: PathBuf::from("/tmp/foo.rs"),
        };
        assert_eq!(e.to_string(), "old_string not found in /tmp/foo.rs");
    }

    #[test]
    fn display_invalid_pattern() {
        let e = FsError::InvalidPattern {
            message: "unclosed bracket".into(),
        };
        assert_eq!(e.to_string(), "invalid pattern: unclosed bracket");
    }

    #[test]
    fn display_transport() {
        let e = FsError::Transport {
            message: "broken pipe".into(),
        };
        assert_eq!(e.to_string(), "fs worker transport: broken pipe");
    }

    // ── source() ─────────────────────────────────────────────────────────
    // Only the Io variant chains to an underlying cause; all others are
    // leaf errors.

    #[test]
    fn source_io_returns_some() {
        let inner = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");
        let e = FsError::Io(inner);
        assert!(e.source().is_some());
    }

    #[test]
    fn source_non_io_variants_return_none() {
        let variants: &[FsError] = &[
            FsError::PolicyDenied {
                message: "x".into(),
            },
            FsError::EditNotFound {
                path: PathBuf::from("/x"),
            },
            FsError::InvalidPattern {
                message: "x".into(),
            },
            FsError::Transport {
                message: "x".into(),
            },
        ];
        for v in variants {
            assert!(v.source().is_none(), "{v} should have no source");
        }
    }

    // ── From<io::Error> ──────────────────────────────────────────────────

    #[test]
    fn from_io_error_wraps_in_io_variant() {
        let io_err = std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out");
        let fs_err: FsError = io_err.into();
        // Display must chain through — if the variant is wrong, the
        // message won't contain the io error text.
        assert!(fs_err.to_string().contains("timed out"), "got: {fs_err}");
        assert!(fs_err.source().is_some(), "Io variant must chain source");
    }
}
