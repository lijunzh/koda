//! The file worker: what `Write` and `Edit` write, it writes, inside the kernel
//! sandbox, and in a thread with closed folders it searches for `Grep`, `Glob`
//! and `List`.
//!
//! It reads a [`Request`] from its stdin, does it with [`LocalFileSystem`] and
//! answers with a [`Response`] on its stdout, until Koda closes the pipe.
//! [`crate::worker_client::WorkerClient`] starts it and holds the other end.
//! The kernel is what refuses a path outside the writable roots, or in a closed
//! folder.

use crate::fs::{FileSystem, FsError, LocalFileSystem};
use crate::ipc::{ErrorCode, Request, Response, read_message, write_message};
use crate::path_defense::is_dangerous_system_path;
use crate::policy_check::is_fully_denied;
use anyhow::Result;
use std::path::Path;
use tokio::io::{AsyncRead, AsyncWrite};
use tracing::{debug, warn};

// ── Dispatch loop ─────────────────────────────────────────────────────────

/// Serve requests from `reader` until it ends. Returns `Err(...)` only for
/// genuine transport errors.
pub async fn run<R, W>(reader: &mut R, writer: &mut W) -> Result<()>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let fs = LocalFileSystem::new();
    loop {
        let req = match read_message::<R, Request>(reader).await {
            Ok(Some(r)) => r,
            Ok(None) => {
                debug!("worker: peer closed transport, exiting cleanly");
                return Ok(());
            }
            Err(e) => {
                warn!("worker: transport read error: {e}");
                let _ = write_message(
                    writer,
                    &Response::Error {
                        code: ErrorCode::Protocol,
                        message: format!("read error: {e}"),
                    },
                )
                .await;
                return Err(e.into());
            }
        };

        let resp = handle(&fs, req).await;
        match write_message(writer, &resp).await {
            // Refused before any of it was written.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                let too_large = Response::Error {
                    code: ErrorCode::Io,
                    message: "that matches too much to give back; search for less".into(),
                };
                write_message(writer, &too_large).await?;
            }
            written => written?,
        }
    }
}

// ── Request handlers ──────────────────────────────────────────────────────

/// Refuse a write to Koda's own key database or over a system folder itself
/// (`/etc`, `/usr`), whatever the sandbox allows.
fn check_write_path(path: &Path) -> Result<(), FsError> {
    let what = if is_fully_denied(path) {
        "a fully-protected path"
    } else if is_dangerous_system_path(path) {
        "a critical system path"
    } else {
        return Ok(());
    };
    Err(FsError::PolicyDenied {
        message: format!("write denied: '{}' is {what}", path.display()),
    })
}

async fn handle(fs: &LocalFileSystem, req: Request) -> Response {
    let done = match req {
        Request::Ping => Ok(Response::Pong),
        Request::Write { path, content } => match check_write_path(&path) {
            Ok(()) => fs
                .write(&path, &content)
                .await
                .map(|bytes_written| Response::Write { bytes_written }),
            Err(refused) => Err(refused),
        },
        Request::Glob { pattern, root } => fs
            .glob(&pattern, &root)
            .await
            .map(|paths| Response::Paths { paths }),
        Request::Grep {
            pattern,
            root,
            include,
        } => fs
            .grep(&pattern, &root, include.as_deref())
            .await
            .map(|matches| Response::Matches { matches }),
        Request::List {
            path,
            recursive,
            most,
        } => fs
            .list(&path, recursive, most)
            .await
            .map(|entries| Response::Entries { entries }),
    };
    done.unwrap_or_else(fs_err_to_resp)
}

fn fs_err_to_resp(e: FsError) -> Response {
    let (code, message) = match e {
        // What the sandbox refuses comes back as EPERM or EACCES (Seatbelt)
        // or EROFS (bwrap's read-only binds), or as EBUSY where such a bind is
        // on the file itself, which a rename can't replace; the host needs to
        // know it was refused rather than failed.
        FsError::Io(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::PermissionDenied
                    | std::io::ErrorKind::ReadOnlyFilesystem
                    | std::io::ErrorKind::ResourceBusy
            ) =>
        {
            (ErrorCode::PermissionDenied, e.to_string())
        }
        FsError::Io(e) => (ErrorCode::Io, e.to_string()),
        FsError::PolicyDenied { message } => (ErrorCode::PolicyDenied, message),
        FsError::InvalidPattern { message } => (ErrorCode::InvalidPattern, message),
        other => (ErrorCode::Io, other.to_string()),
    };
    Response::Error { code, message }
}

// ── Transport entry points ────────────────────────────────────────────────

/// Run the dispatch loop against process stdin/stdout.
///
/// As Codex's filesystem helper, the worker talks over its pipes.
pub async fn run_stdio() -> Result<()> {
    let mut stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    run(&mut stdin, &mut stdout).await
}

/// First argument that makes a binary which calls
/// [`crate::dispatch_helpers`] (`koda`) run as the filesystem worker on its
/// stdin and stdout, as Codex's binary runs its filesystem helper when given
/// `--codex-run-as-fs-helper`. The release archives carry only `koda`, so the
/// sandboxed worker is `koda` itself.
pub const FS_WORKER_ARG1: &str = "--koda-run-as-fs-worker";

/// The worker's `main` for [`FS_WORKER_ARG1`]: serve stdin and stdout until
/// the host closes them, then exit.
pub(crate) fn main_stdio() -> ! {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let result = match runtime {
        Ok(runtime) => runtime.block_on(run_stdio()),
        Err(e) => Err(e.into()),
    };
    match result {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            eprintln!("koda fs worker: {e:#}");
            std::process::exit(1)
        }
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::{Request, Response};
    use tempfile::TempDir;
    use tokio::io::duplex;

    fn spawn_worker() -> (tokio::io::DuplexStream, tokio::task::JoinHandle<Result<()>>) {
        let (host, worker) = duplex(65536);
        let (mut wr, mut ww) = tokio::io::split(worker);
        let join = tokio::spawn(async move { run(&mut wr, &mut ww).await });
        (host, join)
    }

    // ── Protocol mechanics ───────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ping_returns_pong() {
        let (mut host, _join) = spawn_worker();
        write_message(&mut host, &Request::Ping).await.unwrap();
        let resp: Response = read_message(&mut host).await.unwrap().unwrap();
        assert_eq!(resp, Response::Pong);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn peer_eof_exits_loop_cleanly() {
        let (host, join) = spawn_worker();
        drop(host);
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), join)
            .await
            .expect("worker must exit within 2s of EOF")
            .expect("join error");
        assert!(result.is_ok());
    }

    /// A message that isn't a request is answered, and ends the worker: what
    /// follows it on the wire can't be trusted.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_message_that_is_no_request_ends_the_worker() {
        let (mut host, join) = spawn_worker();
        write_message(&mut host, &"not a request").await.unwrap();
        let resp: Response = read_message(&mut host).await.unwrap().unwrap();
        let Response::Error { code, message } = resp else {
            panic!("{resp:?}");
        };
        assert_eq!(code, ErrorCode::Protocol);
        assert!(message.contains("malformed JSON"), "{message}");
        assert!(join.await.unwrap().is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn worker_loops_for_multiple_requests() {
        let (mut host, _join) = spawn_worker();
        for _ in 0..5 {
            write_message(&mut host, &Request::Ping).await.unwrap();
            let resp: Response = read_message(&mut host).await.unwrap().unwrap();
            assert_eq!(resp, Response::Pong);
        }
    }

    // ── FS handlers ──────────────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn write_handler_creates_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("out.txt");

        let (mut host, _join) = spawn_worker();
        write_message(
            &mut host,
            &Request::Write {
                path: path.clone(),
                content: b"written".to_vec(),
            },
        )
        .await
        .unwrap();
        let resp: Response = read_message(&mut host).await.unwrap().unwrap();
        assert_eq!(resp, Response::Write { bytes_written: 7 });
        assert_eq!(std::fs::read(&path).unwrap(), b"written");
    }

    /// `Glob`, `Grep` and `List`, which the worker does in a thread with closed
    /// folders; and a pattern that is none.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn it_searches_and_lists() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(root.join("b.md"), "two\n").unwrap();
        let (mut host, _join) = spawn_worker();
        let glob = Request::Glob {
            pattern: "*.txt".into(),
            root: root.clone(),
        };
        let grep = |pattern: &str| Request::Grep {
            pattern: pattern.into(),
            root: root.clone(),
            include: Some("*.txt".into()),
        };
        let list = Request::List {
            path: root.clone(),
            recursive: false,
            most: 10,
        };
        let mut answers = Vec::new();
        for request in [glob, grep("two"), list, grep("(")] {
            write_message(&mut host, &request).await.unwrap();
            let answer: Response = read_message(&mut host).await.unwrap().unwrap();
            answers.push(answer);
        }
        let [found, matched, listed, refused] = answers.try_into().unwrap();
        let a = root.join("a.txt");
        let paths = vec![a.clone()];
        assert_eq!(found, Response::Paths { paths });
        let Response::Matches { matches } = matched else {
            panic!("{matched:?}");
        };
        assert!(matches.len() == 1 && matches[0].path == a, "{matches:?}");
        let Response::Entries { entries } = listed else {
            panic!("{listed:?}");
        };
        assert_eq!(entries.len(), 2, "{entries:?}");
        let code = ErrorCode::InvalidPattern;
        assert!(
            matches!(&refused, Response::Error { code: found, .. } if *found == code),
            "{refused:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_system_path_is_refused() {
        let (mut host, _join) = spawn_worker();
        let write = Request::Write {
            path: "/etc".into(),
            content: b"evil".to_vec(),
        };
        write_message(&mut host, &write).await.unwrap();
        let resp: Response = read_message(&mut host).await.unwrap().unwrap();
        let refused = matches!(
            resp,
            Response::Error {
                code: ErrorCode::PolicyDenied,
                ..
            }
        );
        assert!(refused, "{resp:?}");
    }
}
