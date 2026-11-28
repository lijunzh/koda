use super::*;
use crate::events::Outgoing;
use crate::host::session_archive::tests::{Bench, cli, says, user};
use koda_core::config::ProviderType;
use koda_core::memory::redact::REDACTED;
use koda_protocol::ServerNotification;
use koda_protocol::session::SessionStartParams;
use koda_state::session_store::{Role, SessionOrigin};
use koda_test_utils::network::{FakeLlmServer, ResponseTemplate};
use koda_test_utils::openai::{chat_requests, text};
use serde_json::{Value, json};
use std::collections::VecDeque;

const WAIT: Duration = Duration::from_secs(30);

/// How an extraction request's system prompt begins: what tells it from a
/// turn's request, and what a gate holds it by.
const EXTRACTS: &str = "You are one step of Koda's memory system";

/// A model's answer to an extraction request.
fn summary(summary: &str, slug: &str) -> ResponseTemplate {
    text(&json!({"session_summary": summary, "session_slug": slug}).to_string())
}

/// A model server: a turn's request is answered "Done.", and each
/// extraction request with the next of `extractions`, then with a summary
/// that says so.
async fn model(extractions: Vec<ResponseTemplate>) -> FakeLlmServer {
    let server = FakeLlmServer::spawn().await;
    let queue = std::sync::Mutex::new(VecDeque::from(extractions));
    server
        .mount_fn("POST", r".*/chat/completions$", move |request| {
            if String::from_utf8_lossy(&request.body).contains(EXTRACTS) {
                let next = queue.lock().unwrap().pop_front();
                next.unwrap_or_else(|| summary("(no more summaries)", "none"))
            } else {
                text("Done.")
            }
        })
        .await;
    server
}

/// The extraction requests `server` has received, in order.
async fn extractions(server: &FakeLlmServer) -> Vec<Value> {
    let asks = |request: &Value| {
        let system = request["messages"][0]["content"].as_str();
        system.is_some_and(|system| system.starts_with(EXTRACTS))
    };
    let requests = chat_requests(server).await;
    requests.into_iter().filter(asks).collect()
}

/// The session's rows as an extraction `request` carried them.
fn rows_sent(request: &Value) -> &str {
    request["messages"][1]["content"].as_str().unwrap()
}

/// Poll until `done` says so, for 30 s at most.
async fn until(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !done().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{what} within {WAIT:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Start a turn in open session `id`; its turn's id.
async fn start_turn(bench: &Bench, id: &str, prompt: &str) -> String {
    let params = json!({"sessionId": id, "input": [{"type": "text", "text": prompt}]});
    let started = bench.request("turn/start", params).await;
    let started = started.unwrap_or_else(|e| panic!("turn/start: {}", e.message));
    started["turn"]["id"].as_str().unwrap().to_string()
}

/// Wait for session `id`'s running turn to end, completed.
async fn turn_ended(bench: &mut Bench, id: &str) {
    let ended = async {
        loop {
            let message = bench.events.recv().await.expect("the host is running");
            if let Outgoing::Notification(ServerNotification::TurnCompleted(done)) = message
                && done.session_id == id
            {
                return done.turn;
            }
        }
    };
    let turn = tokio::time::timeout(WAIT, ended).await;
    let turn = turn.expect("the turn ends within 30 s");
    assert_eq!(
        turn.status,
        koda_protocol::turn::TurnStatus::Completed,
        "{turn:?}"
    );
}

async fn turn(bench: &mut Bench, id: &str, prompt: &str) {
    start_turn(bench, id, prompt).await;
    turn_ended(bench, id).await;
}

/// Wait until open session `id` has told the host its last turn ended,
/// and that it is idle. The turn's end is said to clients first, so the
/// end alone doesn't show it; two reads of the session do, each answered
/// by the session's own task.
async fn settled(bench: &Bench, id: &str) {
    for _ in 0..2 {
        let read = json!({"sessionId": id, "includeTurns": true});
        bench.request("session/read", read).await.unwrap();
    }
}

/// Wait until no pass runs.
async fn pass_over(bench: &Bench) {
    until("the pass ends", async || !bench.host.memories.is_running()).await;
}

/// Turn memories on, with `more` settings, for sessions opened from now.
fn memories_on(bench: &Bench, more: &str) {
    let config = format!("[memories]\ngenerate_memories = true\n{more}");
    std::fs::write(bench.root.join("config.toml"), config).unwrap();
}

/// What a pass asked for on demand runs with: memories on, on `provider`
/// at `endpoint`.
fn config(provider: ProviderType, endpoint: &str) -> KodaConfig {
    let mut config = KodaConfig::default_for_testing(provider);
    config.base_url = endpoint.to_string();
    config.model = "test-model".to_string();
    config.model_settings.model = "test-model".to_string();
    config.memories.generate_memories = true;
    config
}

/// Set session `id`'s updated time to `ago` before now (SQLite's
/// modifier, such as `-7 hours`).
async fn touch(bench: &Bench, id: &str, ago: &str) {
    sqlx::query("UPDATE sessions SET last_accessed_at = datetime('now', ?) WHERE id = ?")
        .bind(ago)
        .bind(id)
        .execute(bench.db.pool())
        .await
        .unwrap();
}

/// A stored session from `origin` in which the user said `said` and the
/// assistant answered, last used `ago` before now.
async fn past(bench: &Bench, origin: SessionOrigin, said: &str, ago: &str) -> String {
    let turns = [("t1", vec![user("u1", said), says("m1", "Looking into it.")])];
    let id = bench.session(origin, &turns).await;
    // Its first prompt, as a turn stores it: the session's preview.
    bench
        .db
        .insert_message(&id, &Role::User, Some(said), None, None, None)
        .await
        .unwrap();
    touch(bench, &id, ago).await;
    id
}

/// Session `id`'s job: its status, the tries it has left and its last
/// error. `None` without a job.
async fn job(bench: &Bench, id: &str) -> Option<(String, i64, Option<String>)> {
    sqlx::query_as(
        "SELECT status, retry_remaining, last_error FROM memory_jobs
          WHERE kind = 'memory_stage1' AND job_key = ?",
    )
    .bind(id)
    .fetch_optional(bench.db.pool())
    .await
    .unwrap()
}

/// How many jobs there are, of any session.
async fn jobs(bench: &Bench) -> i64 {
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM memory_jobs")
        .fetch_one(bench.db.pool())
        .await
        .unwrap();
    count
}

async fn stored(bench: &Bench, id: &str) -> Option<koda_state::memories::Stage1Output> {
    bench.db.stage1_output(id).await.unwrap()
}

fn from(source: &str) -> SessionOrigin {
    SessionOrigin {
        source: Some(source.to_string()),
        ..Default::default()
    }
}

/// With memories off, which is how Koda starts, a user's turn starts no
/// pass and asks the model for nothing but the turn, and a pass asked for
/// on demand does nothing either. Turned on, the turn's own request is
/// the same, byte for byte, and no file is written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_runs_while_memories_are_off() {
    let mut bench = Bench::new().await;
    let server = model(Vec::new()).await;
    let due = past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let root = bench.root.clone();
    let files = move || {
        let mut files: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        files
    };
    let before = files();

    let off = bench.open_at("openai", &server.url(), &bench.root).await;
    turn(&mut bench, &off, "hello").await;
    settled(&bench, &off).await;
    assert_eq!(bench.host.memories.passes(), 0);
    assert!(!bench.host.memories.is_waiting());
    let requests = chat_requests(&server).await;
    assert_eq!(requests.len(), 1, "the turn's own request and no other");
    assert_eq!(jobs(&bench).await, 0);

    let mut config = config(ProviderType::OpenAI, &server.url());
    config.memories.generate_memories = false;
    let stats = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(stats, PassStats::default());
    assert_eq!(chat_requests(&server).await.len(), 1);
    assert_eq!(jobs(&bench).await, 0);
    assert_eq!(stored(&bench, &due).await, None);
    assert_eq!(files(), before);

    // On: the pass runs, and the turn's request is what it was.
    memories_on(&bench, "");
    let on = bench.open_at("openai", &server.url(), &bench.root).await;
    turn(&mut bench, &on, "hello").await;
    until("the summary is stored", async || {
        stored(&bench, &due).await.is_some()
    })
    .await;
    pass_over(&bench).await;
    assert_eq!(bench.host.memories.passes(), 1);
    let requests = chat_requests(&server).await;
    let turns: Vec<&Value> = requests
        .iter()
        .filter(|request| !request.to_string().contains(EXTRACTS))
        .collect();
    assert_eq!(turns.len(), 2);
    // But for the day in the system prompt, should midnight fall between.
    let undated = |request: &Value| {
        let mut request = request.clone();
        let system = request["messages"][0]["content"].as_str().unwrap();
        let lines = system.lines().filter(|line| !line.starts_with("- Date: "));
        request["messages"][0]["content"] = lines.collect::<Vec<_>>().join("\n").into();
        request
    };
    assert_eq!(
        undated(turns[0]),
        undated(turns[1]),
        "the turn's request is unchanged"
    );
    let mut after = files();
    after.retain(|name| name != "config.toml");
    assert_eq!(after, before, "a pass writes no file");
}

/// On a remote provider a user's turn starts a pass beside it, as Codex's
/// does: while the turn is still waiting for its model, the two sessions
/// most recently used are extracted, each with one request that has no
/// tools, low effort and the answer's schema, and their summaries stored.
/// The session whose turn it is isn't extracted, and the next turn's pass
/// takes the session left over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_users_turn_on_a_remote_provider_starts_a_pass_beside_it() {
    let mut bench = Bench::new().await;
    memories_on(&bench, "");
    let server = model(vec![
        summary("First summary.", "first"),
        summary("Second summary.", ""),
        summary("Third summary.", "third"),
    ])
    .await;
    // Holds the turn's own reply, not the pass's.
    let gate = server.gate("hold this turn").await;
    let newest = past(&bench, cli(), "newest: fix the flaky test", "-7 hours").await;
    let middle = past(
        &bench,
        from(source::APP_SERVER),
        "middle: add a flag",
        "-1 days",
    )
    .await;
    let oldest = past(&bench, cli(), "oldest: rename the crate", "-3 days").await;
    let session = bench.open_at("openai", &gate.url(), &bench.root).await;

    start_turn(&bench, &session, "hold this turn").await;
    until("both summaries are stored", async || {
        stored(&bench, &newest).await.is_some() && stored(&bench, &middle).await.is_some()
    })
    .await;
    pass_over(&bench).await;
    assert_eq!(bench.host.memories.passes(), 1);
    assert_eq!(stored(&bench, &oldest).await, None, "two a pass");
    assert_eq!(job(&bench, &session).await, None, "not the session itself");

    let requests = extractions(&server).await;
    assert_eq!(requests.len(), 2, "one request a session");
    for request in &requests {
        assert_eq!(request["model"], "test-model");
        assert_eq!(request["messages"].as_array().unwrap().len(), 2);
        assert_eq!(request["messages"][0]["role"], "system");
        assert_eq!(request["messages"][0]["content"], extraction::SYSTEM_PROMPT);
        assert_eq!(request["messages"][1]["role"], "user");
        assert!(request.get("tools").is_none_or(|tools| tools == &json!([])));
        assert!(request.get("tool_choice").is_none(), "{request}");
        assert_eq!(request["reasoning_effort"], "low");
        assert_eq!(
            request["response_format"]["json_schema"]["schema"],
            extraction::output_schema()
        );
    }
    // The rows go as untrusted content, under the folder the session ran in.
    let by_session = |said: &str| {
        let sent = requests.iter().map(rows_sent);
        sent.into_iter()
            .find(|rows| rows.contains(said))
            .unwrap_or_else(|| panic!("no request for {said:?}"))
            .to_string()
    };
    let rows = by_session("newest: fix the flaky test");
    assert!(
        rows.contains(&format!(
            "- folder the session ran in (a hint): {}\n",
            bench.root.display()
        )),
        "{rows}"
    );
    assert!(
        rows.contains(koda_core::untrusted::NOTE)
            && rows.contains("source=\"session\">>>\n[human user]\nnewest: fix the flaky test\n[assistant final]\nLooking into it.\n\n<<<END_EXTERNAL_CONTENT"),
        "{rows}"
    );

    // Which answer went to which session is the order the requests came in.
    let first_is_newest = rows_sent(&requests[0]).contains("newest:");
    let (first, second) = if first_is_newest {
        (&newest, &middle)
    } else {
        (&middle, &newest)
    };
    let one = stored(&bench, first).await.unwrap();
    assert_eq!(one.session_summary, "First summary.");
    assert_eq!(one.session_slug.as_deref(), Some("first"));
    let updated = bench.db.get_session(first).await.unwrap().unwrap();
    assert_eq!(one.source_updated_at, updated.updated_unix);
    assert_eq!((one.usage_count, one.last_usage), (None, None));
    let two = stored(&bench, second).await.unwrap();
    assert_eq!(two.session_summary, "Second summary.");
    assert_eq!(two.session_slug, None, "an empty slug is no slug");
    assert_eq!(
        job(&bench, first).await,
        Some(("done".to_string(), 3, None))
    );

    gate.release();
    turn_ended(&mut bench, &session).await;

    // The next turn's pass takes the one left; the one after finds none.
    turn(&mut bench, &session, "and another").await;
    until("the third summary is stored", async || {
        stored(&bench, &oldest).await.is_some()
    })
    .await;
    pass_over(&bench).await;
    turn(&mut bench, &session, "and a last").await;
    pass_over(&bench).await;
    assert_eq!(bench.host.memories.passes(), 3);
    assert_eq!(extractions(&server).await.len(), 3);
    assert_eq!(job(&bench, &session).await, None);
}

/// Which sessions' turns start a pass: one a person attends, the
/// terminal UI's or another client's. Not a `koda exec` run's, an
/// ephemeral session's or a sub-agent's.
#[test]
fn only_a_session_a_person_attends_starts_a_pass() {
    let stored = |origin: &SessionOrigin| koda_state::session_store::SessionInfo {
        id: "s".into(),
        agent_name: "default".into(),
        created_at: String::new(),
        title: None,
        mode: None,
        created_unix: 0,
        updated_unix: 0,
        preview: None,
        project_root: None,
        provider: None,
        base_url: None,
        model: None,
        source: origin.source.clone(),
        originator: None,
        forked_from_id: None,
        parent_session_id: origin.parent_session_id.clone(),
        ephemeral: origin.ephemeral,
        archived_unix: None,
        confidential: false,
        confidential_brief: None,
        confidential_brief_draft: None,
        sequence: 0,
    };
    let sub_agent = SessionOrigin {
        parent_session_id: Some("parent".into()),
        ..from(source::SUB_AGENT)
    };
    for (opened_by, stored_as, starts) in [
        (cli(), cli(), true),
        (from(source::APP_SERVER), from(source::APP_SERVER), true),
        (from(source::EXEC), from(source::EXEC), false),
        // `koda exec resume` of a session the terminal UI started.
        (from(source::EXEC), cli(), false),
        (SessionOrigin::default(), SessionOrigin::default(), false),
        (
            SessionOrigin {
                ephemeral: true,
                ..cli()
            },
            cli(),
            false,
        ),
        // A side conversation, resumed.
        (
            cli(),
            SessionOrigin {
                ephemeral: true,
                ..cli()
            },
            false,
        ),
        (sub_agent.clone(), sub_agent.clone(), false),
        // A sub-agent's session, opened from the terminal UI.
        (cli(), sub_agent, false),
    ] {
        assert_eq!(
            crate::session::starts_memory_pass(&opened_by, &stored(&stored_as)),
            starts,
            "opened by {opened_by:?}, stored as {stored_as:?}"
        );
    }
}

/// A `koda exec` run's turn starts no pass, and neither does an
/// ephemeral session's or a sub-agent's session's, with memories on and a
/// session due; the terminal UI's turn then does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_koda_exec_run_never_starts_a_pass() {
    let mut bench = Bench::new().await;
    memories_on(&bench, "");
    let server = model(Vec::new()).await;
    let due = past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let (host, root, endpoint) = (Arc::clone(&bench.host), bench.root.clone(), server.url());
    let open = async |resume: Option<String>, origin: SessionOrigin| {
        let params = SessionStartParams {
            model_provider: Some("openai".to_string()),
            base_url: Some(endpoint.clone()),
            model: Some("test-model".to_string()),
            cwd: Some(root.display().to_string()),
            ..Default::default()
        };
        let started = host.start_session(resume, params, origin).await;
        started.unwrap().session.id
    };

    let exec = open(None, from(source::EXEC)).await;
    let ephemeral = SessionOrigin {
        ephemeral: true,
        ..cli()
    };
    let side = open(None, ephemeral).await;
    let child = SessionOrigin {
        parent_session_id: Some(bench.caller.clone()),
        ..from(source::SUB_AGENT)
    };
    let child = bench.session(child, &[]).await;
    let child = open(Some(child), cli()).await;
    for (what, id) in [
        ("koda exec", &exec),
        ("an ephemeral session", &side),
        ("a sub-agent's session", &child),
    ] {
        turn(&mut bench, id, "hello").await;
        settled(&bench, id).await;
        assert_eq!(bench.host.memories.passes(), 0, "{what}");
        assert!(!bench.host.memories.is_waiting(), "{what}");
    }
    assert!(extractions(&server).await.is_empty());
    assert_eq!(jobs(&bench).await, 0);

    let tui = open(None, cli()).await;
    turn(&mut bench, &tui, "hello").await;
    until("the summary is stored", async || {
        stored(&bench, &due).await.is_some()
    })
    .await;
    assert_eq!(bench.host.memories.passes(), 1);
}

/// Text steered into a running turn starts no pass: only the message
/// that started the turn did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_starts_no_pass() {
    let mut bench = Bench::new().await;
    memories_on(&bench, "");
    let server = model(Vec::new()).await;
    let gate = server.gate("hold this turn").await;
    let session = bench.open_at("openai", &gate.url(), &bench.root).await;

    let turn_id = start_turn(&bench, &session, "hold this turn").await;
    assert_eq!(bench.host.memories.passes(), 1);
    let steer = json!({
        "sessionId": session,
        "expectedTurnId": turn_id,
        "input": [{"type": "text", "text": "and mind the tests"}],
    });
    let steered = bench.request("turn/steer", steer).await;
    steered.unwrap_or_else(|e| panic!("turn/steer: {}", e.message));
    gate.release();
    turn_ended(&mut bench, &session).await;
    settled(&bench, &session).await;
    let requests = chat_requests(&server).await;
    assert!(
        requests
            .iter()
            .any(|request| request.to_string().contains("and mind the tests")),
        "the steer reached the model"
    );
    assert_eq!(bench.host.memories.passes(), 1);
}

/// On a local model a pass doesn't run beside the turn that asked for
/// it, nor as soon as the turn ends: it runs once the host has been
/// without a turn for the quiet time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_a_local_model_a_pass_waits_for_a_quiet_host() {
    let mut bench = Bench::new().await;
    memories_on(&bench, "");
    let server = model(vec![summary("Fixed the flaky test.", "flaky-test")]).await;
    let gate = server.gate("hold this turn").await;
    let due = past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let session = bench.open_at("lm-studio", &gate.url(), &bench.root).await;
    // An hour: nothing starts while the test looks.
    bench
        .host
        .memories
        .set_local_idle(Duration::from_secs(3_600));

    start_turn(&bench, &session, "hold this turn").await;
    // The turn is waiting for its model, and a pass is asked for.
    until("the turn's request is sent", async || {
        !chat_requests(&server).await.is_empty()
    })
    .await;
    assert!(bench.host.memories.is_waiting());
    assert_eq!(bench.host.memories.passes(), 0, "not beside the turn");
    gate.release();
    turn_ended(&mut bench, &session).await;
    settled(&bench, &session).await;
    assert!(bench.host.memories.is_waiting());
    assert_eq!(bench.host.memories.passes(), 0, "not before the quiet time");
    assert!(extractions(&server).await.is_empty());
    assert_eq!(jobs(&bench).await, 0, "nothing is claimed while it waits");

    // A short quiet time, counted from the next turn's end.
    bench
        .host
        .memories
        .set_local_idle(Duration::from_millis(50));
    turn(&mut bench, &session, "and another").await;
    until("the summary is stored", async || {
        stored(&bench, &due).await.is_some()
    })
    .await;
    pass_over(&bench).await;
    assert_eq!(bench.host.memories.passes(), 1);
    assert!(!bench.host.memories.is_waiting());
    let requests = extractions(&server).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(
        stored(&bench, &due).await.unwrap().session_summary,
        "Fixed the flaky test."
    );
}

/// A turn that starts while a pass is asking a local model stops the
/// pass at once: the request is dropped, the job is given back with its
/// tries, nothing is stored, and the pass waits for the next quiet
/// stretch, when it asks again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_stops_a_pass_on_a_local_model_and_the_job_is_tried_again() {
    let mut bench = Bench::new().await;
    memories_on(&bench, "");
    let server = model(vec![
        summary("Lost with the stopped request.", "lost"),
        summary("Fixed the flaky test.", "flaky-test"),
    ])
    .await;
    // Holds the pass's request, not a turn's.
    let gate = server.gate(EXTRACTS).await;
    let due = past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let session = bench.open_at("lm-studio", &gate.url(), &bench.root).await;
    bench
        .host
        .memories
        .set_local_idle(Duration::from_millis(50));

    turn(&mut bench, &session, "hello").await;
    until("the pass asks the model", async || {
        extractions(&server).await.len() == 1
    })
    .await;
    assert_eq!(
        job(&bench, &due).await,
        Some(("running".to_string(), 3, None))
    );

    // An hour, so the pass doesn't start again while the test looks.
    bench
        .host
        .memories
        .set_local_idle(Duration::from_secs(3_600));
    turn(&mut bench, &session, "back again").await;
    pass_over(&bench).await;
    assert_eq!(
        job(&bench, &due).await,
        Some(("pending".to_string(), 3, None)),
        "given back, with no try used"
    );
    assert_eq!(stored(&bench, &due).await, None);
    assert!(bench.host.memories.is_waiting());
    assert_eq!(bench.host.memories.passes(), 1);

    // The next quiet stretch: the same session, asked again.
    gate.release();
    bench
        .host
        .memories
        .set_local_idle(Duration::from_millis(50));
    turn(&mut bench, &session, "and done").await;
    until("the summary is stored", async || {
        stored(&bench, &due).await.is_some()
    })
    .await;
    pass_over(&bench).await;
    assert_eq!(bench.host.memories.passes(), 2);
    assert_eq!(extractions(&server).await.len(), 2);
    assert_eq!(job(&bench, &due).await, Some(("done".to_string(), 3, None)));
}

/// A pass asked for on demand takes a session used a minute ago, and
/// runs on a local model without waiting for a quiet host. It still
/// leaves out a confidential session, a `koda exec` run, an archived
/// session and the session named as current.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pass_on_demand_skips_the_waits_and_keeps_the_other_gates() {
    let bench = Bench::new().await;
    let server = model(Vec::new()).await;
    let fresh = past(&bench, cli(), "fresh: fix the flaky test", "-1 minutes").await;
    let confidential = past(&bench, cli(), "confidential: the budget", "-7 hours").await;
    bench.mark(&confidential, true).await;
    let exec = past(
        &bench,
        from(source::EXEC),
        "exec: a script's run",
        "-7 hours",
    )
    .await;
    let archived = past(&bench, cli(), "archived: old work", "-7 hours").await;
    bench.db.archive_session(&archived).await.unwrap();
    let current = past(&bench, cli(), "current: this one", "-7 hours").await;
    let mut config = config(ProviderType::LMStudio, &server.url());
    config.memories.max_sessions_per_startup = 64;

    // A scheduled pass would wait six hours for the fresh one.
    let scheduled = bench
        .host
        .extract_pass(&config, Some(&current), false, &CancellationToken::new())
        .await;
    assert_eq!(scheduled, PassStats::default());

    let stats = bench
        .host
        .extract_memories_now(&config, Some(&current))
        .await;
    assert_eq!(
        stats,
        PassStats {
            claimed: 1,
            stored: 1,
            ..Default::default()
        }
    );
    assert!(stored(&bench, &fresh).await.is_some());
    let requests = extractions(&server).await;
    assert_eq!(requests.len(), 1);
    assert!(rows_sent(&requests[0]).contains("fresh: fix the flaky test"));
    for (what, id) in [
        ("confidential", &confidential),
        ("koda exec", &exec),
        ("archived", &archived),
        ("current", &current),
    ] {
        assert_eq!(job(&bench, id).await, None, "{what}");
        assert_eq!(stored(&bench, id).await, None, "{what}");
    }
    assert_eq!(bench.host.memories.passes(), 0, "not the host's own pass");
}

/// An empty answer stores nothing and settles the session until it
/// changes. A session used again is extracted again and its row replaced;
/// when the answer is then empty, the row it had goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_answer_stores_nothing_and_a_resumed_session_is_extracted_again() {
    let bench = Bench::new().await;
    let server = model(vec![
        summary("", ""),
        summary("Fixed the flaky test.", "flaky-test"),
        summary("Fixed it, then renamed the crate.", "flaky-test-rename"),
        summary(" \n", "nothing"),
    ])
    .await;
    let config = config(ProviderType::OpenAI, &server.url());
    let id = past(&bench, cli(), "fix the flaky test", "-3 days").await;
    let pass = async || bench.host.extract_memories_now(&config, None).await;
    let empty = PassStats {
        claimed: 1,
        empty: 1,
        ..Default::default()
    };
    let kept = PassStats {
        claimed: 1,
        stored: 1,
        ..Default::default()
    };

    assert_eq!(pass().await, empty);
    assert_eq!(stored(&bench, &id).await, None);
    assert_eq!(job(&bench, &id).await, Some(("done".to_string(), 3, None)));
    // Not asked about again while it is unchanged.
    assert_eq!(pass().await, PassStats::default());
    assert_eq!(extractions(&server).await.len(), 1);

    // Used again two days ago.
    touch(&bench, &id, "-2 days").await;
    assert_eq!(pass().await, kept);
    let first = stored(&bench, &id).await.unwrap();
    assert_eq!(first.session_summary, "Fixed the flaky test.");
    assert_eq!(pass().await, PassStats::default());

    // Resumed yesterday, with more said.
    bench
        .say(&id, &[("t2", vec![user("u2", "now rename the crate")])])
        .await;
    touch(&bench, &id, "-1 days").await;
    assert_eq!(pass().await, kept);
    let second = stored(&bench, &id).await.unwrap();
    assert_eq!(second.session_summary, "Fixed it, then renamed the crate.");
    assert_eq!(second.session_slug.as_deref(), Some("flaky-test-rename"));
    assert!(second.source_updated_at > first.source_updated_at);
    let requests = extractions(&server).await;
    assert_eq!(requests.len(), 3);
    assert!(rows_sent(&requests[2]).contains("[human user]\nnow rename the crate\n"));

    // And again, with nothing worth keeping this time.
    touch(&bench, &id, "-1 hours").await;
    assert_eq!(pass().await, empty);
    assert_eq!(stored(&bench, &id).await, None, "the earlier row goes");
    assert_eq!(pass().await, PassStats::default());
    assert_eq!(extractions(&server).await.len(), 4);
}

/// Secrets in a session don't reach the extraction model, and a secret
/// in its answer isn't stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn secrets_are_redacted_on_the_way_in_and_on_the_way_out() {
    let bench = Bench::new().await;
    let key = "sk-abcdefghijklmnopqrstuvwxyz012345";
    let server = model(vec![summary(
        &format!("Set OPENAI_API_KEY to {key} and ran the tests."),
        "set-key",
    )])
    .await;
    let said = format!("my key is {key}, put it in .env");
    let id = past(&bench, cli(), &said, "-7 hours").await;
    let ran = json!({
        "type": "toolCall", "id": "c1", "tool": "Bash", "status": "completed",
        "arguments": {"command": "curl -H 'Authorization: Bearer abcdefghijklmnop1234' x"},
        "output": "DB_PASSWORD=correcthorsebattery",
    });
    bench.say(&id, &[("t2", vec![ran])]).await;
    touch(&bench, &id, "-7 hours").await;

    let config = config(ProviderType::OpenAI, &server.url());
    let stats = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(stats.stored, 1, "{stats:?}");
    let requests = extractions(&server).await;
    let sent = requests[0].to_string();
    for secret in [key, "abcdefghijklmnop1234", "correcthorsebattery"] {
        assert!(!sent.contains(secret), "{secret} was sent");
    }
    let rows = rows_sent(&requests[0]);
    assert!(
        rows.contains(&format!("my key is {REDACTED}, put it in .env"))
            && rows.contains(&format!("Bearer {REDACTED}"))
            && rows.contains(&format!("DB_PASSWORD={REDACTED}")),
        "{rows}"
    );
    assert_eq!(
        stored(&bench, &id).await.unwrap().session_summary,
        format!("Set OPENAI_API_KEY to {REDACTED} and ran the tests.")
    );
}

/// An answer that isn't the JSON object, and a request the provider
/// refuses, fail the job: it has one try fewer, says why, and isn't
/// asked about again until its retry time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_answer_or_a_refused_request_fails_the_job() {
    let bench = Bench::new().await;
    let refuses = ResponseTemplate::new(400).set_body_string(r#"{"error": {"message": "no"}}"#);
    let server = model(vec![text("Here is a summary: it went well."), refuses]).await;
    let config = config(ProviderType::OpenAI, &server.url());
    let bad_answer = past(&bench, cli(), "newer: fix the flaky test", "-7 hours").await;
    let refused = past(&bench, cli(), "older: rename the crate", "-2 days").await;
    let failed = PassStats {
        claimed: 1,
        failed: 1,
        ..Default::default()
    };
    let mut one = config.clone();
    one.memories.max_sessions_per_startup = 1;

    assert_eq!(bench.host.extract_memories_now(&one, None).await, failed);
    let (status, tries, why) = job(&bench, &bad_answer).await.unwrap();
    assert_eq!((status.as_str(), tries), ("error", 2));
    let why = why.unwrap();
    assert!(
        why.starts_with("the answer isn't the JSON object asked for"),
        "{why}"
    );
    assert_eq!(stored(&bench, &bad_answer).await, None);

    assert_eq!(bench.host.extract_memories_now(&one, None).await, failed);
    let (status, tries, why) = job(&bench, &refused).await.unwrap();
    assert_eq!((status.as_str(), tries), ("error", 2));
    assert!(why.unwrap().contains("400"));

    // Both wait for their retry time: a pass now asks nothing.
    let stats = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(stats, PassStats::default());
    assert_eq!(extractions(&server).await.len(), 2);
}

/// A session marked confidential while its request is with the model
/// keeps nothing: the answer is dropped, and no job is left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_for_a_session_marked_confidential_meanwhile_is_dropped() {
    let bench = Bench::new().await;
    let server = model(vec![summary("The household budget.", "budget")]).await;
    let gate = server.gate(EXTRACTS).await;
    let id = past(&bench, cli(), "plan the household budget", "-7 hours").await;
    let config = config(ProviderType::OpenAI, &gate.url());

    let pass = bench.host.extract_memories_now(&config, None);
    let mark = async {
        until("the request is sent", async || {
            extractions(&server).await.len() == 1
        })
        .await;
        bench.mark(&id, true).await;
        gate.release();
    };
    let (stats, ()) = tokio::join!(pass, mark);
    assert_eq!(
        stats,
        PassStats {
            claimed: 1,
            released: 1,
            ..Default::default()
        }
    );
    assert_eq!(stored(&bench, &id).await, None);
    assert_eq!(job(&bench, &id).await, None);

    // Marking a session that was extracted takes its summary; unmarking
    // doesn't bring it back, and deleting takes it too.
    let extracted = past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let stats = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(stats.stored, 1, "{stats:?}");
    assert!(stored(&bench, &extracted).await.is_some());
    bench.mark(&extracted, true).await;
    assert_eq!(stored(&bench, &extracted).await, None);
    assert_eq!(job(&bench, &extracted).await, None);
    let other = past(&bench, cli(), "rename the crate", "-7 hours").await;
    let stats = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(stats.stored, 1, "{stats:?}");
    let delete = bench.request("session/delete", json!({"sessionId": other}));
    delete.await.unwrap();
    assert_eq!(stored(&bench, &other).await, None);
    assert_eq!(job(&bench, &other).await, None);
}

/// Two passes at once, as two Kodas on one store run them, never ask
/// about the same session twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_passes_at_once_extract_each_session_once() {
    let bench = Bench::new().await;
    let server = model(Vec::new()).await;
    let config = config(ProviderType::OpenAI, &server.url());
    let mut ids = Vec::new();
    for (n, ago) in ["-7 hours", "-8 hours", "-9 hours"].iter().enumerate() {
        ids.push(past(&bench, cli(), &format!("task number {n}"), ago).await);
    }
    let (a, b) = tokio::join!(
        bench.host.extract_memories_now(&config, None),
        bench.host.extract_memories_now(&config, None)
    );
    assert_eq!(a.stored + b.stored, a.claimed + b.claimed, "{a:?} {b:?}");
    // Whatever the two left, a third takes.
    let c = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(a.stored + b.stored + c.stored, 3, "{a:?} {b:?} {c:?}");
    let requests = extractions(&server).await;
    assert_eq!(requests.len(), 3);
    for n in 0..3 {
        let asked = requests
            .iter()
            .filter(|request| rows_sent(request).contains(&format!("task number {n}")))
            .count();
        assert_eq!(asked, 1, "task number {n}");
    }
}

/// What a session's items are to extraction: the user's words and an
/// answered question are the user's, the assistant's text is a final
/// answer unless it was a note on the way, a sub-agent's words are
/// another agent's, and the rest are tool rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rows_are_labelled_by_whose_words_they_are() {
    let bench = Bench::new().await;
    let call = |id: &str, tool: &str, arguments: Value, output: &str| {
        json!({
            "type": "toolCall", "id": id, "tool": tool, "arguments": arguments,
            "status": "completed", "output": output,
        })
    };
    let mut note = says("m1", "Let me look.");
    note["phase"] = json!("commentary");
    let mut answer = says("m2", "It is fixed.");
    answer["phase"] = json!("final_answer");
    let mut agent_said = says("m3", "The explorer found two callers.");
    agent_said["parentItemId"] = json!("c3");
    let mut agent_ran = call("c4", "Bash", json!({"command": "ls"}), "a.rs");
    agent_ran["parentItemId"] = json!("c3");
    let unanswered = call(
        "c5",
        "AskUser",
        json!({"question": "Ship it?"}),
        koda_core::tools::ask_user::NO_ANSWER,
    );
    let id = bench
        .session(
            cli(),
            &[(
                "t1",
                vec![
                    user("u1", "fix the flaky test"),
                    note,
                    call("c1", "Bash", json!({"command": "cargo test"}), "1 failed"),
                    call(
                        "c2",
                        "AskUser",
                        json!({"question": "Which test?", "options": ["a", "b"]}),
                        "the second",
                    ),
                    call(
                        "c3",
                        "InvokeAgent",
                        json!({"agent": "explore"}),
                        "Two callers.",
                    ),
                    agent_said,
                    agent_ran,
                    unanswered,
                    answer,
                    says("m4", "No phase recorded."),
                ],
            )],
        )
        .await;
    let turns = bench.host.session_turns(&id).await.unwrap();
    let rows: Vec<(EvidenceKind, String)> = evidence(&turns)
        .into_iter()
        .map(|row| (row.kind, row.text))
        .collect();
    use EvidenceKind::*;
    let expected = [
        (Human, "fix the flaky test"),
        (AssistantCommentary, "Let me look."),
        (ToolCall, "Bash\ncommand\tcargo test"),
        (ToolOutput, "1 failed"),
        (
            Human,
            "Assistant question: AskUser\noptions\ta\noptions\tb\nquestion\tWhich test?\n\
             Human reply: the second",
        ),
        (ToolCall, "InvokeAgent\nagent\texplore"),
        (ToolOutput, "Two callers."),
        (OtherAgent, "The explorer found two callers."),
        (ToolCall, "Bash\ncommand\tls"),
        (ToolOutput, "a.rs"),
        (ToolCall, "AskUser\nquestion\tShip it?"),
        (ToolOutput, koda_core::tools::ask_user::NO_ANSWER),
        (AssistantFinal, "It is fixed."),
        (AssistantFinal, "No phase recorded."),
    ];
    let expected: Vec<(EvidenceKind, String)> = expected
        .into_iter()
        .map(|(kind, text)| (kind, text.to_string()))
        .collect();
    assert_eq!(rows, expected);
}

/// A session larger than the model's window is cut to 70% of it, the
/// user's words kept and tool output dropped first; and the request
/// names `extract_model` when one is set.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_request_fits_the_extraction_models_window() {
    let bench = Bench::new().await;
    let server = model(Vec::new()).await;
    let id = past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let mut noisy = Vec::new();
    for n in 0..20 {
        noisy.push(json!({
            "type": "toolCall", "id": format!("c{n}"), "tool": "Bash", "status": "completed",
            "arguments": {"command": format!("cat file{n}.log")},
            "output": format!("log {n} {}", "x".repeat(3_000)),
        }));
    }
    noisy.push(user("u9", "that is enough logs"));
    bench.say(&id, &[("t2", noisy)]).await;
    touch(&bench, &id, "-7 hours").await;

    let mut config = config(ProviderType::OpenAI, &server.url());
    config.max_context_tokens = 4_000;
    config.model_settings.max_context_tokens = 4_000;
    config.context_override = Some(4_000);
    config.memories.extract_model = Some("small-model".to_string());
    let stats = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(stats.stored, 1, "{stats:?}");
    let requests = extractions(&server).await;
    assert_eq!(requests[0]["model"], "small-model");
    let rows = rows_sent(&requests[0]);
    let (_, rows) = rows.split_once(">>>\n").unwrap();
    let (rows, _) = rows.split_once("\n<<<END_EXTERNAL_CONTENT").unwrap();
    // 70% of 4,000 tokens, at four bytes a token.
    assert!(rows.len() <= 11_200, "{} bytes", rows.len());
    assert!(
        rows.len() > 8_000,
        "the window is used: {} bytes",
        rows.len()
    );
    assert!(
        rows.starts_with("[human user]\nfix the flaky test\n[assistant final]\nLooking into it.\n"),
        "{}",
        &rows[..200]
    );
    assert!(rows.contains("[human user]\nthat is enough logs\n"));
    assert!(rows.contains(extraction::OMITTED));
    // The newest tool rows stay, the oldest go.
    assert!(rows.contains("cat file19.log") && !rows.contains("cat file0.log"));
}

/// An `extract_model` the session's provider can't run stops the pass
/// before it claims anything, so no session loses a try to a setting.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_of_another_provider_stops_the_pass_before_it_claims() {
    let bench = Bench::new().await;
    let server = model(Vec::new()).await;
    let id = past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let mut config = config(ProviderType::OpenAI, &server.url());
    config.memories.extract_model = Some("claude-haiku".to_string());
    let stats = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(stats, PassStats::default());
    assert_eq!(job(&bench, &id).await, None);
    assert!(chat_requests(&server).await.is_empty());
}
