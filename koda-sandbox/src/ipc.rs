//! Length-prefixed JSON messages between Koda and its file worker, over the
//! worker's stdin and stdout. The wire format is intentionally boring:
//!
//! ```text
//! ┌──────────────────┬──────────────────────────────────┐
//! │  u32 BE length   │       JSON-serialized payload    │
//! └──────────────────┴──────────────────────────────────┘
//! ```
//!
//! The 4-byte length prefix tells the reader exactly how many JSON bytes
//! to consume — no streaming-parser ambiguity, no newline-delimited
//! foot-guns when payloads embed `\n`. The format was chosen per #934 §8
//! decision 1 ("JSON, length-prefixed. Debuggable, easy, zero new deps.")
//! over msgpack; revisit only if benchmarks show >5% overhead.
//!
//! ## Why not just `serde_json::to_writer` over a pipe?
//!
//! `serde_json::to_writer` doesn't write a separator, so `from_reader`
//! on the receiving end has no idea where one message ends and the next
//! begins. Length prefix is the simplest fix that doesn't constrain
//! payload contents.
//!
//! ## Message envelope
//!
//! - [`Request`] — host → worker: `Ping`, and `Write`. Koda reads and searches
//!   in its own process.
//! - [`Response`] — worker → host. Always either the variant matching
//!   the request kind or `Response::Error`.
//!
//! ## Versioning
//!
//! Wire compatibility is **not** a goal — host + worker ship in the
//! same binary release and re-spawn together. We don't carry a protocol
//! version field; if the request shape changes between releases, the
//! worker that gets spawned matches the host. Cross-version IPC would
//! be a concrete bug, not a feature.

use serde::{Deserialize, Serialize};
use std::io;
use std::path::PathBuf;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Maximum size of a single IPC payload (32 MiB).
///
/// Above this we fail the request rather than allocate unbounded —
/// a hostile or buggy peer must not be able to OOM us by sending a
/// length prefix of `u32::MAX`. Every Write and Edit goes through the
/// worker when the sandbox is on, so a whole file has to fit: file
/// contents travel as base64, which leaves room for files of about
/// 24 MiB. It was 1 MiB while nothing wrote through the worker.
pub const MAX_PAYLOAD_BYTES: usize = 32 << 20;

/// Host → worker message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Request {
    /// Liveness probe. Worker replies [`Response::Pong`] immediately.
    Ping,

    /// Write a file. Worker replies [`Response::Write`].
    Write {
        /// Absolute path to write.
        path: PathBuf,
        /// Bytes to write (overwrites existing file). Base64 on the wire,
        /// as Codex's filesystem helper sends file data: a JSON array of
        /// numbers would take four times the bytes.
        #[serde(with = "base64_bytes")]
        content: Vec<u8>,
    },

    /// [`crate::fs::FileSystem::glob`]. Worker replies [`Response::Paths`].
    Glob {
        /// The pattern.
        pattern: String,
        /// The folder to search.
        root: PathBuf,
    },

    /// [`crate::fs::FileSystem::grep`]. Worker replies [`Response::Matches`].
    Grep {
        /// The regular expression.
        pattern: String,
        /// The folder or file to search.
        root: PathBuf,
        /// Only files whose name this pattern matches.
        include: Option<String>,
    },

    /// [`crate::fs::FileSystem::list`]. Worker replies [`Response::Entries`].
    List {
        /// The folder.
        path: PathBuf,
        /// Also what is below it.
        recursive: bool,
        /// At most so many entries.
        most: usize,
    },
}

/// Worker → host message. Always matches the kind of the originating
/// request, or `Error` on any failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    /// Reply to [`Request::Ping`].
    Pong,

    /// Reply to [`Request::Write`].
    Write {
        /// Bytes successfully written to disk.
        bytes_written: usize,
    },

    /// Reply to [`Request::Glob`].
    Paths {
        /// The paths that match.
        paths: Vec<PathBuf>,
    },

    /// Reply to [`Request::Grep`].
    Matches {
        /// The lines that match.
        matches: Vec<crate::fs::GrepMatch>,
    },

    /// Reply to [`Request::List`].
    Entries {
        /// What is in the folder.
        entries: Vec<crate::fs::Entry>,
    },

    /// Anything that didn't go right — policy denial, IO error, malformed
    /// input. The host turns this into a Rust `Err` and the calling tool
    /// decides what to do.
    Error {
        /// Coarse classification (see [`ErrorCode`]).
        code: ErrorCode,
        /// Human-readable detail (logged + surfaced to the LLM).
        message: String,
    },
}

/// Error taxonomy for `Response::Error`. Coarse on purpose — fine-grained
/// classification belongs at the calling tool's level, not the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Sandbox policy refused the operation.
    PolicyDenied,
    /// `std::io::Error` flavor (file not found, …).
    Io,
    /// The operating system refused the operation: permission denied, or a
    /// read-only file system. In a worker that runs inside the kernel
    /// sandbox, that is the sandbox refusing a path outside its writable
    /// roots, which the host tells apart from other IO errors.
    PermissionDenied,
    /// Payload exceeded [`MAX_PAYLOAD_BYTES`] or otherwise malformed.
    Protocol,
    /// A glob or regular expression that isn't one.
    InvalidPattern,
}

/// Serde for file contents as a base64 string.
mod base64_bytes {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        STANDARD.decode(text).map_err(serde::de::Error::custom)
    }
}

// ── Framing ──────────────────────────────────────────────────────────────

/// Read a single length-prefixed JSON message from `reader`.
///
/// Returns `Ok(None)` on clean EOF before any bytes are read — the
/// peer closed the transport without sending anything, which the host
/// uses to detect worker death and the worker uses to detect parent
/// hangup.
///
/// # Errors
///
/// - `io::ErrorKind::UnexpectedEof` if EOF arrives mid-frame
///   (length-prefix partial, or payload shorter than declared).
/// - `io::ErrorKind::InvalidData` if the declared length exceeds
///   [`MAX_PAYLOAD_BYTES`] or the payload is not valid JSON-of-`T`.
pub async fn read_message<R, T>(reader: &mut R) -> io::Result<Option<T>>
where
    R: AsyncRead + Unpin + Send,
    T: serde::de::DeserializeOwned + Send,
{
    // Read the 4-byte length prefix manually so we can distinguish the
    // two flavors of EOF: clean (0 bytes read — peer hung up between
    // messages) versus mid-prefix truncation (1–3 bytes — protocol error).
    let mut len_buf = [0u8; 4];
    let mut read_so_far = 0usize;
    while read_so_far < 4 {
        let n = reader.read(&mut len_buf[read_so_far..]).await?;
        if n == 0 {
            return if read_so_far == 0 {
                Ok(None) // clean peer close — not an error
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("EOF after {read_so_far} of 4 length-prefix bytes"),
                ))
            };
        }
        read_so_far += n;
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_PAYLOAD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("payload size {len} exceeds max {MAX_PAYLOAD_BYTES}"),
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    let parsed = serde_json::from_slice::<T>(&payload).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("malformed JSON payload: {e}"),
        )
    })?;
    Ok(Some(parsed))
}

/// Write a length-prefixed JSON message to `writer`.
///
/// # Errors
///
/// - `io::ErrorKind::InvalidData` if the serialized payload exceeds
///   [`MAX_PAYLOAD_BYTES`] (host-side bug — refuse to send so the peer
///   doesn't have to defend against it).
/// - Any IO error from the underlying transport.
pub async fn write_message<W, T>(writer: &mut W, msg: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin + Send,
    T: serde::Serialize + Sync,
{
    let payload = serde_json::to_vec(msg)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("serialize: {e}")))?;
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "outgoing payload size {} exceeds max {}",
                payload.len(),
                MAX_PAYLOAD_BYTES
            ),
        ));
    }
    let len = (payload.len() as u32).to_be_bytes();
    writer.write_all(&len).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tokio::io::duplex;

    // ── Roundtrip: every message kind must serialize and parse back ──

    #[tokio::test]
    async fn ping_roundtrips_through_framing() {
        let (mut a, mut b) = duplex(64);
        write_message(&mut a, &Request::Ping).await.unwrap();
        let got: Request = read_message(&mut b).await.unwrap().unwrap();
        assert_eq!(got, Request::Ping);
    }

    #[tokio::test]
    async fn pong_roundtrips_through_framing() {
        let (mut a, mut b) = duplex(64);
        write_message(&mut a, &Response::Pong).await.unwrap();
        let got: Response = read_message(&mut b).await.unwrap().unwrap();
        assert_eq!(got, Response::Pong);
    }

    #[tokio::test]
    async fn error_response_roundtrips() {
        let (mut a, mut b) = duplex(256);
        let msg = Response::Error {
            code: ErrorCode::PolicyDenied,
            message: "deny file-write* /etc/passwd".into(),
        };
        write_message(&mut a, &msg).await.unwrap();
        let got: Response = read_message(&mut b).await.unwrap().unwrap();
        assert_eq!(got, msg);
    }

    #[tokio::test]
    async fn multiple_messages_back_to_back_parse_correctly() {
        // Length-prefix correctness: two messages on the wire must not
        // bleed into each other. Streaming JSON parsers fail this test.
        let (mut a, mut b) = duplex(1024);
        let write = Request::Write {
            path: "/a".into(),
            content: b"two\nlines\xff".to_vec(),
        };
        write_message(&mut a, &Request::Ping).await.unwrap();
        write_message(&mut a, &write).await.unwrap();
        let m1: Request = read_message(&mut b).await.unwrap().unwrap();
        let m2: Request = read_message(&mut b).await.unwrap().unwrap();
        assert_eq!(m1, Request::Ping);
        assert_eq!(m2, write);
    }

    // ── EOF / error paths ────────────────────────────────────────────

    #[tokio::test]
    async fn clean_eof_before_any_bytes_returns_none() {
        // The peer dropped the transport without sending. Host uses
        // this to detect worker exit; worker uses it to detect parent
        // hangup. Must NOT be an error.
        let mut empty = Cursor::new(Vec::<u8>::new());
        let got: Option<Request> = read_message(&mut empty).await.unwrap();
        assert!(got.is_none());
    }

    #[tokio::test]
    async fn eof_mid_length_prefix_is_unexpected_eof() {
        // 2 bytes of length, then EOF. Must error, not silently truncate.
        let mut partial = Cursor::new(vec![0u8, 0u8]);
        let err = read_message::<_, Request>(&mut partial).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test]
    async fn eof_mid_payload_is_unexpected_eof() {
        // Length says 100 bytes, transport has 4. Must error.
        let mut buf = Vec::new();
        buf.extend_from_slice(&100u32.to_be_bytes());
        buf.extend_from_slice(b"abcd");
        let mut cur = Cursor::new(buf);
        let err = read_message::<_, Request>(&mut cur).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test]
    async fn payload_size_above_cap_is_rejected() {
        // Hostile peer claiming a huge length must not let us allocate
        // unbounded. We reject *before* the malloc.
        let oversize = (MAX_PAYLOAD_BYTES as u32 + 1).to_be_bytes();
        let mut cur = Cursor::new(oversize.to_vec());
        let err = read_message::<_, Request>(&mut cur).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("exceeds max"));
    }

    #[tokio::test]
    async fn malformed_json_payload_is_invalid_data() {
        let mut buf = Vec::new();
        let body = b"this is not json";
        buf.extend_from_slice(&(body.len() as u32).to_be_bytes());
        buf.extend_from_slice(body);
        let mut cur = Cursor::new(buf);
        let err = read_message::<_, Request>(&mut cur).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("malformed JSON"));
    }

    #[tokio::test]
    async fn write_rejects_oversize_payload_locally() {
        // We refuse to *send* something the peer would refuse to *read*
        // — symmetric defense, fail fast in this process so the bug
        // doesn't show up as a confusing remote error.
        let huge = "x".repeat(MAX_PAYLOAD_BYTES + 100);
        let req = Request::Write {
            path: "/a".into(),
            content: huge.into_bytes(),
        };
        let (mut a, _b) = duplex(MAX_PAYLOAD_BYTES * 2);
        let err = write_message(&mut a, &req).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
