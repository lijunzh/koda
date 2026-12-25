//! Whose API key goes to an address: the provider's own, or one named with
//! it. Checked on the requests that leave the `koda` binary.
//!
//! The stub stands in as the HTTP proxy, so it sees what is sent to a host
//! that doesn't exist. The keys are made up.

use koda_test_utils::network::{FakeLlmServer, ResponseTemplate};
use koda_test_utils::openai::{model, text};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

const GATEWAY: &str = "http://gateway.invalid/v1";

/// `koda exec <args>` with `server` as its proxy: whether it succeeded, and
/// what it printed.
async fn exec(server: &FakeLlmServer, home: &Path, args: &[&str]) -> (bool, String) {
    let proxy = server.url();
    let proxy = proxy.trim_end_matches("/v1");
    let output = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_koda"))
            .arg("exec")
            .args(args)
            .arg("--project-root")
            .arg(home)
            .env("XDG_CONFIG_HOME", home)
            .env("HTTP_PROXY", proxy)
            .env("http_proxy", proxy)
            // Anthropic's model list is asked for at start: not for real.
            .env("HTTPS_PROXY", proxy)
            .env("https_proxy", proxy)
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .env_remove("KODA_API_KEY")
            .env("OPENAI_API_KEY", "made-up-openai")
            .env("ANTHROPIC_API_KEY", "made-up-anthropic")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("koda hung")
    .expect("failed to run koda");
    let said = String::from_utf8_lossy(&output.stderr).to_string()
        + &String::from_utf8_lossy(&output.stdout);
    (output.status.success(), said)
}

/// The keys sent since the last look, and how many requests there were.
async fn keys(server: &FakeLlmServer, seen: &mut usize) -> (Vec<String>, usize) {
    let requests = server.received_requests().await;
    let new = &requests[*seen..];
    *seen = requests.len();
    let mut keys: Vec<String> = new
        .iter()
        .flat_map(|r| [r.headers.get("authorization"), r.headers.get("x-api-key")])
        .flatten()
        .map(|key| key.to_str().unwrap().to_string())
        .collect();
    keys.dedup();
    (keys, new.len())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_address_gets_no_key_unless_its_provider_is_named() {
    let server = model(vec![text("ok"); 4]).await;
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let mut seen = 0;

    let args = ["hi", "--model", "stub", "--base-url", GATEWAY];
    let (ok, said) = exec(&server, home, &args).await;
    assert!(ok, "{said}");
    let (sent, requests) = keys(&server, &mut seen).await;
    assert!(requests > 0, "nothing reached the stub: {said}");
    assert!(sent.is_empty(), "{sent:?}");

    // An alias doesn't name the provider for an address.
    let args = ["hi", "--model", "claude-haiku", "--base-url", GATEWAY];
    let (ok, said) = exec(&server, home, &args).await;
    assert!(!ok && said.contains("--provider anthropic"), "{said}");
    assert!(keys(&server, &mut seen).await.0.is_empty());

    let mut args = vec!["hi", "--model", "stub", "--base-url", GATEWAY];
    args.extend(["--provider", "openai", "--json"]);
    let (ok, said) = exec(&server, home, &args).await;
    assert!(ok, "{said}");
    assert_eq!(keys(&server, &mut seen).await.0, ["Bearer made-up-openai"]);
    let id = said
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find_map(|line| Some(line["params"]["session"]["id"].as_str()?.to_string()))
        .expect("no session in the output");

    // That session goes on where it ran, not at another address.
    let other = "http://other.invalid/v1";
    let args = ["resume", "--last", "hi", "--base-url", other];
    let (ok, said) = exec(&server, home, &args).await;
    assert!(!ok && said.contains("--provider openai"), "{said}");
    assert!(keys(&server, &mut seen).await.0.is_empty());
    let (ok, said) = exec(&server, home, &["resume", "--last", "hi"]).await;
    assert!(ok, "{said}");
    assert_eq!(keys(&server, &mut seen).await.0, ["Bearer made-up-openai"]);

    // Nor does a copy of it, unless the provider is named; the model stays.
    let mut args = vec!["fork", &id, "hi", "--base-url", other];
    let (ok, said) = exec(&server, home, &args).await;
    assert!(!ok && said.contains("--provider openai"), "{said}");
    assert!(keys(&server, &mut seen).await.0.is_empty());
    args.extend(["--provider", "openai"]);
    let (ok, said) = exec(&server, home, &args).await;
    assert!(ok, "{said}");
    assert_eq!(keys(&server, &mut seen).await.0, ["Bearer made-up-openai"]);
    let requests = server.received_requests().await;
    let last = requests
        .iter()
        .rfind(|r| r.method.as_str() == "POST" && r.url.path().ends_with("/chat/completions"));
    let body = String::from_utf8_lossy(&last.unwrap().body).to_string();
    assert!(body.contains(r#""model":"stub""#), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_that_wants_a_key_says_how_to_send_one() {
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", |_| {
            ResponseTemplate::new(401).set_body_string("no key")
        })
        .await;
    let home = tempfile::tempdir().unwrap();
    let args = ["hi", "--model", "stub", "--base-url", GATEWAY];
    let (ok, said) = exec(&server, home.path(), &args).await;
    assert!(
        !ok && said.contains("--provider openai --base-url"),
        "{said}"
    );
}
