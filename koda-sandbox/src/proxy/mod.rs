//! Koda's egress proxy: the one way out of the sandbox to the network.
//!
//! - [`builtin`] starts the HTTP CONNECT proxy ([`server`]) and
//!   [`builtin_socks5`] the SOCKS5 one ([`socks5`]), both inside Koda's own
//!   process. Each asks [`filter`] whether a host is allowed.
//! - [`mod@env`] is the list of variables (`HTTPS_PROXY`, `SSL_CERT_FILE` and
//!   the rest) that sends well-behaved clients through it.
//! - [`upstream`] chains it to a proxy of the user's own.
//! - [`handle`] is what a caller holds: dropping it stops the proxy.
//!
//! **It fails open.** When a proxy can't start, the caller warns and goes on
//! without it, as Claude Code's `upstreamproxy` does: a broken proxy must
//! never break an otherwise working thread.

/// The pause before accepting again when it failed.
pub(crate) const ACCEPT_RETRY: std::time::Duration = std::time::Duration::from_millis(100);

pub mod builtin;
pub mod builtin_socks5;
pub mod env;
pub mod filter;
pub mod handle;
pub mod relay;
pub mod server;
pub mod socks5;
pub mod upstream;

pub use builtin::BuiltInProxy;
pub use builtin_socks5::BuiltInSocks5Proxy;
pub use env::{DEFAULT_NO_PROXY, ca_bundle_for_policy, proxy_env_vars, socks5_env_vars};
pub use filter::{Filter, HostAsker, NetworkProtocol, is_valid_host};
pub use handle::ProxyHandle;
pub use server::Server;
pub use socks5::Socks5Server;
pub use upstream::UpstreamConfig;
