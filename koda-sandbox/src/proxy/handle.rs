//! What holds a running proxy, and stops it.

#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};
use tokio::task::JoinHandle;

/// A live proxy. Dropping it stops the proxy.
///
/// Cloning is intentionally not supported: only one owner shuts down the
/// underlying resource.
#[derive(Debug)]
pub struct ProxyHandle {
    /// Port the proxy is listening on (`127.0.0.1:port`).
    pub port: u16,
    /// The task that serves it.
    task: JoinHandle<()>,
    /// Linux-only side-channel: the UDS path of a tokio task that
    /// bridges Unix-socket accepts to the proxy's TCP port. Spawned
    /// alongside the TCP listener by
    /// [`crate::proxy::BuiltInProxy::spawn`] so the bwrap kernel-enforced
    /// egress path (Phase 3c.1) has something the sandbox can
    /// `connect()` through after `--unshare-net` strips all networking.
    ///
    /// `None` when the bridge failed to bind, and for the SOCKS5 proxy.
    ///
    /// `Drop` removes the file (best-effort) and aborts the task.
    #[cfg(target_os = "linux")]
    uds_bridge: Option<UdsBridge>,
}

/// Linux-only bridge bookkeeping. Kept inline (not its own module) since
/// it's a tiny pair of fields and only used here.
#[cfg(target_os = "linux")]
#[derive(Debug)]
struct UdsBridge {
    path: PathBuf,
    task: JoinHandle<()>,
}

impl ProxyHandle {
    /// Construct from the task that serves the proxy on `port`.
    pub(crate) fn from_task(port: u16, task: JoinHandle<()>) -> Self {
        Self {
            port,
            task,
            #[cfg(target_os = "linux")]
            uds_bridge: None,
        }
    }

    /// Attach a Linux-only UDS bridge spawned by
    /// [`crate::bwrap_proxy::spawn_uds_bridge`]. The handle takes
    /// ownership of the task + path, abort-and-unlinks them on drop.
    ///
    /// Crate-private — only `BuiltInProxy::spawn` is meant to call
    /// this, immediately after spawning both the TCP listener and the
    /// bridge.
    #[cfg(target_os = "linux")]
    pub(crate) fn with_uds_bridge(mut self, path: PathBuf, task: JoinHandle<()>) -> Self {
        self.uds_bridge = Some(UdsBridge { path, task });
        self
    }

    /// Path of the UDS bridge if one was attached. Used by
    /// [`crate::BwrapRuntime`] (Phase 3c.1.d) to know what to bind-mount
    /// into the sandbox.
    #[cfg(target_os = "linux")]
    pub fn uds_path(&self) -> Option<&Path> {
        self.uds_bridge.as_ref().map(|b| b.path.as_path())
    }
}

impl Drop for ProxyHandle {
    fn drop(&mut self) {
        self.task.abort();
        // Order doesn't matter: if a sandboxed client is mid-CONNECT through
        // the bridge, both halves dying at once yields a clean EOF.
        #[cfg(target_os = "linux")]
        if let Some(bridge) = self.uds_bridge.take() {
            bridge.task.abort();
            crate::bwrap_proxy::cleanup_uds_path(&bridge.path);
        }
    }
}
