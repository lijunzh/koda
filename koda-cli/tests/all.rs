// Single integration test binary for koda-cli; the tests live in `suite/`,
// as koda-core's and Codex's are laid out.

#![allow(
    clippy::string_slice,
    reason = "tests slice ASCII literals and output they build themselves"
)]

mod suite;
