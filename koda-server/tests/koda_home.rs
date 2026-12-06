//! A server reads Koda's folder from its own home, never the environment's.
//!
//! The instruction file, Koda's notes, the user's skills and agents all
//! live in Koda's folder. A server keeps its config file and database in the
//! home it is started with, and reads these from there too, as Codex reads
//! `AGENTS.md`, skills and agents from its config's `codex_home`. Before it
//! did, a server given a scratch home (every test here, an eval run) still
//! read `$XDG_CONFIG_HOME/koda`: the developer's own instructions reached
//! the scripted model's requests, and could change what a test saw.
//!
//! One test in its own file, so its own process under `cargo test` as well
//! as nextest: it moves `XDG_CONFIG_HOME`, which the whole process sees.

use std::path::Path;
use std::time::Duration;

use koda_core::config::{KodaConfig, ProviderType};
use koda_server::stdio::{ServeArgs, serve_with_config};
use koda_test_utils::openai::{chat_requests, model, text};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

const WAIT: Duration = Duration::from_secs(30);

/// What the environment's Koda folder holds; none of it may reach the model.
const ENV_INSTRUCTIONS: &str = "ENVIRONMENT-INSTRUCTIONS-MARKER";
const ENV_NOTE: &str = "ENVIRONMENT-NOTE-MARKER";
const ENV_SKILL: &str = "environment-skill-marker";
const ENV_AGENT: &str = "environment-agent-marker";
/// What the server's own home holds; it reaches the model.
const HOME_INSTRUCTIONS: &str = "HOME-INSTRUCTIONS-MARKER";
const HOME_NOTE: &str = "HOME-NOTE-MARKER";

/// A Koda folder at `dir` with an instruction file, a global note, a skill
/// and an agent, each carrying its own marker.
fn koda_folder(dir: &Path, instructions: &str, note: &str, skill: &str, agent: &str) {
    std::fs::create_dir_all(dir.join("memories")).unwrap();
    std::fs::write(dir.join("AGENTS.md"), format!("{instructions}\n")).unwrap();
    std::fs::write(dir.join("memories/MEMORY.md"), format!("- {note}\n")).unwrap();
    let skill_dir = dir.join("skills").join(skill);
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        format!("---\nname: {skill}\ndescription: {skill} does things.\n---\n\nSteps.\n"),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("agents")).unwrap();
    std::fs::write(
        dir.join("agents").join(format!("{agent}.json")),
        json!({"name": agent, "description": format!("{agent} helps."), "system_prompt": "You help."})
            .to_string(),
    )
    .unwrap();
}

/// One request over `koda serve`'s stdin; its result, the lines before it
/// kept in `seen`.
async fn call(
    input: &mut DuplexStream,
    output: &mut BufReader<DuplexStream>,
    seen: &mut Vec<Value>,
    id: i64,
    method: &str,
    params: Value,
) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    input
        .write_all(format!("{line}\n").as_bytes())
        .await
        .unwrap();
    loop {
        let line = next(output).await;
        if line["id"] == id && line.get("method").is_none() {
            assert!(line.get("error").is_none(), "{method}: {line}");
            return line["result"].clone();
        }
        seen.push(line);
    }
}

async fn next(output: &mut BufReader<DuplexStream>) -> Value {
    let mut line = String::new();
    let read = tokio::time::timeout(WAIT, output.read_line(&mut line))
        .await
        .expect("Koda wrote nothing in time")
        .unwrap();
    assert!(read > 0, "Koda's stdout ended");
    serde_json::from_str(&line).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_reads_koda_s_folder_from_its_home_not_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    // The environment's Koda folder, as a developer's `~/.config/koda`.
    let environment = dir.path().join("xdg");
    koda_folder(
        &environment.join("koda"),
        ENV_INSTRUCTIONS,
        ENV_NOTE,
        ENV_SKILL,
        ENV_AGENT,
    );
    koda_core::runtime_env::set("XDG_CONFIG_HOME", environment.display().to_string());
    // The server's home, with its own files.
    let home = dir.path().join("home");
    koda_folder(
        &home,
        HOME_INSTRUCTIONS,
        HOME_NOTE,
        "home-skill",
        "home-agent",
    );
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();

    let server = model(vec![text("Done.")]).await;
    // The test config, made as every server test makes it: from the
    // environment, which the server must not keep.
    let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
    config.base_url = server.url();
    config.model = "stub".to_string();
    config.model_settings.model = "stub".to_string();

    let (mut input, koda_in) = tokio::io::duplex(64 * 1024);
    let (koda_out, output) = tokio::io::duplex(64 * 1024);
    let mut output = BufReader::new(output);
    let args = ServeArgs {
        config_file: koda_server::ConfigFile::in_dir(&home),
        project_root: project.clone(),
        home: home.clone(),
    };
    let served = tokio::spawn(serve_with_config(
        args,
        config,
        koda_in,
        koda_out,
        std::future::pending(),
    ));

    let mut seen = Vec::new();
    let client = json!({"clientInfo": {"name": "koda-home-test", "version": "0"}});
    call(&mut input, &mut output, &mut seen, 1, "initialize", client).await;
    let started = call(
        &mut input,
        &mut output,
        &mut seen,
        2,
        "session/start",
        json!({}),
    )
    .await;
    let session = started["session"]["id"].as_str().unwrap().to_string();

    // The client is told which instruction file the session reads.
    let sources = loop {
        if let Some(line) = seen.iter().find(|l| l["method"] == "session/started") {
            break line["params"]["session"]["instructionSources"].clone();
        }
        seen.push(next(&mut output).await);
    };
    assert_eq!(
        sources,
        json!([home.join("AGENTS.md").display().to_string()]),
        "the session's instruction file isn't the server's"
    );

    // The skills a client lists are the server's.
    let skills = call(
        &mut input,
        &mut output,
        &mut seen,
        3,
        "skills/list",
        json!({}),
    )
    .await;
    let skills = skills.to_string();
    assert!(skills.contains("home-skill"), "{skills}");
    assert!(!skills.contains(ENV_SKILL), "{skills}");

    // A turn: what the model is sent comes from the server's home alone.
    let turn = json!({"sessionId": session, "input": [{"type": "text", "text": "Hi"}]});
    call(&mut input, &mut output, &mut seen, 4, "turn/start", turn).await;
    while !seen.iter().any(|l| l["method"] == "turn/completed") {
        seen.push(next(&mut output).await);
    }
    let requests = chat_requests(&server).await;
    assert_eq!(requests.len(), 1, "one model call");
    let sent = requests[0].to_string();
    for marker in [HOME_INSTRUCTIONS, HOME_NOTE, "home-skill", "home-agent"] {
        assert!(sent.contains(marker), "{marker} didn't reach the model");
    }
    for marker in [ENV_INSTRUCTIONS, ENV_NOTE, ENV_SKILL, ENV_AGENT] {
        assert!(
            !sent.contains(marker),
            "{marker}, from the environment's Koda folder, reached the model"
        );
    }

    drop(input);
    drop(output);
    tokio::time::timeout(WAIT, served)
        .await
        .expect("koda serve didn't end after EOF")
        .unwrap()
        .unwrap();
    koda_core::runtime_env::remove("XDG_CONFIG_HOME");
}
