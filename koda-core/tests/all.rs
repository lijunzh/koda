// Single integration test binary for koda-core; the tests live in `suite/`.

#![allow(
    clippy::string_slice,
    reason = "tests slice ASCII literals and output they build themselves"
)]

mod suite;
