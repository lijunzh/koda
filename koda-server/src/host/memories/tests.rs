use super::*;
use crate::events::Outgoing;
use crate::host::thread_archive::tests::{Bench, cli, says, user};
use koda_core::config::ProviderType;
use koda_core::memory::redact::REDACTED;
use koda_protocol::ServerNotification;
use koda_protocol::thread::ThreadStartParams;
use koda_state::memories::Stage1ClaimParams;
use koda_state::thread_store::{Role, ThreadOrigin};
use koda_test_utils::network::{FakeLlmServer, ResponseTemplate};
use koda_test_utils::openai::{chat_requests, text};
use serde_json::{Value, json};
use std::collections::VecDeque;

const WAIT: Duration = Duration::from_secs(30);

/// How an extraction request's system prompt begins: what tells it from a
/// turn's request, and what a gate holds it by.
const EXTRACTS: &str = "You are one step of Koda's memory system";

/// An extraction the provider declines partway is no answer, even with
/// what reads as a whole one: memories read from it would be a fragment's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_extraction_declined_partway_is_an_error() {
    use koda_test_utils::mock::{MockProvider, MockResponse};
    let whole = json!({"thread_summary": "partial", "thread_slug": "p"}).to_string();
    let extraction = Extraction {
        provider: Box::new(MockProvider::new(vec![MockResponse::Declined {
            partial_text: whole,
            calls: vec![],
            refusal: koda_core::providers::Refusal {
                category: Some("cyber".into()),
                explanation: None,
            },
        }])),
        settings: koda_core::config::ModelSettings::defaults_for(
            "claude-haiku-5-5",
            &ProviderType::Anthropic,
        ),
        token_limit: 10_000,
        concurrency: 1,
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let messages = [koda_core::providers::ChatMessage::text("user", "rows")];
    let error = ask(&extraction, &messages, &cancel)
        .await
        .expect_err("a declined answer was read");
    assert!(
        format!("{error:#}").contains("declined this request (cyber)"),
        "{error:#}"
    );
}

/// A model's answer to an extraction request.
fn summary(summary: &str, slug: &str) -> ResponseTemplate {
    text(&json!({"thread_summary": summary, "thread_slug": slug}).to_string())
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

/// An extraction `request`'s user message: the thread's rows, wrapped,
/// with what is said around them.
fn rows_sent(request: &Value) -> &str {
    request["messages"][1]["content"].as_str().unwrap()
}

/// The rows themselves, as `request` carried them: what is between the
/// markers of the untrusted block.
fn block(request: &Value) -> &str {
    let (_, rows) = rows_sent(request).split_once(">>>\n").unwrap();
    rows.split_once("\n<<<END_EXTERNAL_CONTENT").unwrap().0
}

/// The rows of `request`, read back: each a label and its text, and
/// `("…", "")` where rows were left out.
fn rows(request: &Value) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let mut lines = block(request).lines();
    while let Some(line) = lines.next() {
        if format!("{line}\n") == extraction::OMITTED {
            rows.push(("…".to_string(), String::new()));
            continue;
        }
        let text = lines.next().expect("a row's text under its label");
        let text: String = serde_json::from_str(text)
            .unwrap_or_else(|e| panic!("a row's text is one JSON string: {e}: {text:?}"));
        rows.push((line.to_string(), text));
    }
    rows
}

/// Whether `request` carried a row of the user's saying `said`.
fn user_said(request: &Value, said: &str) -> bool {
    rows(request).contains(&("[human user]".to_string(), said.to_string()))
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

/// Start a turn in open thread `id`; its turn's id.
async fn start_turn(bench: &Bench, id: &str, prompt: &str) -> String {
    let params = json!({"threadId": id, "input": [{"type": "text", "text": prompt}]});
    let started = bench.request("turn/start", params).await;
    let started = started.unwrap_or_else(|e| panic!("turn/start: {}", e.message));
    started["turn"]["id"].as_str().unwrap().to_string()
}

/// Wait for thread `id`'s running turn to end, completed.
async fn turn_ended(bench: &mut Bench, id: &str) {
    let ended = async {
        loop {
            let message = bench.events.recv().await.expect("the host is running");
            if let Outgoing::Notification(ServerNotification::TurnCompleted(done)) = message
                && done.thread_id == id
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

/// Wait until open thread `id` has told the host its last turn ended,
/// and that it is idle. The turn's end is said to clients first, so the
/// end alone doesn't show it; two reads of the thread do, each answered
/// by the thread's own task.
async fn settled(bench: &Bench, id: &str) {
    for _ in 0..2 {
        let read = json!({"threadId": id, "includeTurns": true});
        bench.request("thread/read", read).await.unwrap();
    }
}

/// Wait until no pass runs.
async fn pass_over(bench: &Bench) {
    until("the pass ends", async || !bench.host.memories.is_running()).await;
}

/// Turn memories on, with `more` settings, for threads opened from now.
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

/// Set thread `id`'s updated time to `ago` before now (SQLite's
/// modifier, such as `-7 hours`).
async fn touch(bench: &Bench, id: &str, ago: &str) {
    sqlx::query("UPDATE sessions SET last_accessed_at = datetime('now', ?) WHERE id = ?")
        .bind(ago)
        .bind(id)
        .execute(bench.db.pool())
        .await
        .unwrap();
}

/// A stored thread from `origin` in which the user said `said` and the
/// assistant answered, last used `ago` before now.
async fn past(bench: &Bench, origin: ThreadOrigin, said: &str, ago: &str) -> String {
    let turns = [("t1", vec![user("u1", said), says("m1", "Looking into it.")])];
    let id = bench.thread(origin, &turns).await;
    // Its first prompt, as a turn stores it: the thread's preview.
    bench
        .db
        .insert_message(&id, &Role::User, Some(said), None, None, None)
        .await
        .unwrap();
    touch(bench, &id, ago).await;
    id
}

/// Thread `id`'s job: its status, the tries it has left and its last
/// error. `None` without a job.
async fn job(bench: &Bench, id: &str) -> Option<(String, i64, Option<String>)> {
    let job = bench.db.memories().stage1_job(id).await.unwrap();
    job.map(|job| (job.status, job.retry_remaining, job.last_error))
}

/// Whether the memory store's file exists.
fn store_exists(bench: &Bench) -> bool {
    bench.db.memories().path().exists()
}

async fn stored(bench: &Bench, id: &str) -> Option<koda_state::memories::Stage1Output> {
    bench.db.memories().stage1_output(id).await.unwrap()
}

/// Delete thread `id` from the threads' database alone, as if Koda had
/// stopped before the cleanup that follows a deletion.
async fn delete_without_cleanup(bench: &Bench, id: &str) {
    for sql in [
        "DELETE FROM messages WHERE session_id = ?",
        "DELETE FROM turn_records WHERE session_id = ?",
        "DELETE FROM sessions WHERE id = ?",
    ] {
        let delete = sqlx::query(sql).bind(id).execute(bench.db.pool());
        delete.await.unwrap();
    }
}

fn from(source: &str) -> ThreadOrigin {
    ThreadOrigin {
        source: Some(source.to_string()),
        ..Default::default()
    }
}

/// With memories off, which is how Koda starts, a user's turn starts no
/// pass and asks the model for nothing but the turn, a pass asked for on
/// demand does nothing, and nothing new is written to disk: not by a
/// turn, and not by deleting a thread.
/// Turned on, the turn's own request is the same, byte for byte, and the
/// one new file is the memory store's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_runs_while_memories_are_off() {
    let mut bench = Bench::new().await;
    let server = model(Vec::new()).await;
    let due = past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let doomed = past(&bench, cli(), "delete me", "-7 hours").await;
    let root = bench.root.clone();
    // Every file under Koda's folder but a thread's writer lock, which
    // comes and goes with the thread.
    let files = move || {
        let mut files = Vec::new();
        let mut folders = vec![root.clone()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_none_or(|kind| kind != "lock") {
                    files.push(path.strip_prefix(&root).unwrap().display().to_string());
                }
            }
        }
        files.sort();
        files
    };

    let off = bench.open_at("openai", &server.url(), &bench.root).await;
    let before = files();
    turn(&mut bench, &off, "hello").await;
    settled(&bench, &off).await;
    assert_eq!(bench.host.memories.passes(), 0);
    assert!(!bench.host.memories.is_waiting());
    let requests = chat_requests(&server).await;
    assert_eq!(requests.len(), 1, "the turn's own request and no other");

    let mut config = config(ProviderType::OpenAI, &server.url());
    config.memories.generate_memories = false;
    let stats = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(stats, PassStats::default());
    assert_eq!(chat_requests(&server).await.len(), 1);
    let delete = bench.request("thread/delete", json!({"threadId": doomed}));
    delete.await.unwrap();
    assert_eq!(stored(&bench, &due).await, None);
    assert_eq!(job(&bench, &due).await, None);
    assert!(!store_exists(&bench));
    assert_eq!(files(), before, "nothing new on disk");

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
    // The store's file, with SQLite's own beside it, and nothing else.
    let new: Vec<String> = files()
        .into_iter()
        .filter(|name| !before.contains(name) && name != "config.toml")
        .collect();
    assert!(
        new.contains(&"db/memories_1.db".to_string())
            && new.iter().all(|name| name.starts_with("db/memories_1.db")),
        "{new:?}"
    );
}

/// A scheduled job's run isn't the user's turn, and starts no pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scheduled_run_starts_no_pass() {
    let mut bench = Bench::new().await;
    memories_on(&bench, "");
    let server = model(Vec::new()).await;
    past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let thread = bench.open_at("openai", &server.url(), &bench.root).await;
    let job = json!([{"type": "scheduledJob", "jobId": "j", "name": "Look", "text": "Look."}]);
    let run = json!({"threadId": thread, "input": job});
    bench.request("turn/start", run).await.unwrap();
    turn_ended(&mut bench, &thread).await;
    settled(&bench, &thread).await;
    assert_eq!(bench.host.memories.passes(), 0);
    assert!(!bench.host.memories.is_waiting());
    turn(&mut bench, &thread, "hello").await;
    until("a pass begins", async || bench.host.memories.passes() == 1).await;
}

/// On a remote provider a user's turn starts a pass beside it, as Codex's
/// does: while the turn is still waiting for its model, the two threads
/// most recently used are extracted, each with one request that has no
/// tools, low effort and the answer's schema, and their summaries stored.
/// The thread whose turn it is isn't extracted, and the next turn's pass
/// takes the thread left over.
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
    let thread = bench.open_at("openai", &gate.url(), &bench.root).await;

    start_turn(&bench, &thread, "hold this turn").await;
    until("both summaries are stored", async || {
        stored(&bench, &newest).await.is_some() && stored(&bench, &middle).await.is_some()
    })
    .await;
    pass_over(&bench).await;
    assert_eq!(bench.host.memories.passes(), 1);
    assert_eq!(stored(&bench, &oldest).await, None, "two a pass");
    assert_eq!(job(&bench, &thread).await, None, "not the thread itself");

    let requests = extractions(&server).await;
    assert_eq!(requests.len(), 2, "one request a thread");
    for request in &requests {
        assert_eq!(request["model"], "test-model");
        assert_eq!(request["messages"].as_array().unwrap().len(), 2);
        assert_eq!(request["messages"][0]["role"], "system");
        assert_eq!(request["messages"][0]["content"], extraction::SYSTEM_PROMPT);
        assert_eq!(request["messages"][1]["role"], "user");
        assert!(request.get("tools").is_none_or(|tools| tools == &json!([])));
        assert!(request.get("tool_choice").is_none(), "{request}");
        // No effort was chosen for the thread, so none is sent: an
        // OpenAI-compatible server may refuse the parameter.
        assert!(request.get("reasoning_effort").is_none(), "{request}");
        assert_eq!(
            request["response_format"]["json_schema"]["schema"],
            extraction::output_schema()
        );
    }
    // The rows go as untrusted content, under the folder the thread ran in.
    let by_thread = |said: &str| {
        let sent = requests.iter().map(rows_sent);
        sent.into_iter()
            .find(|rows| rows.contains(said))
            .unwrap_or_else(|| panic!("no request for {said:?}"))
            .to_string()
    };
    let rows = by_thread("newest: fix the flaky test");
    assert!(
        rows.contains(&format!(
            "- folder the thread ran in (a hint): {}\n",
            bench.root.display()
        )),
        "{rows}"
    );
    assert!(
        rows.contains(koda_core::untrusted::NOTE)
            && rows.contains("source=\"thread\">>>\n[human user]\n\"newest: fix the flaky test\"\n[assistant final]\n\"Looking into it.\"\n\n<<<END_EXTERNAL_CONTENT"),
        "{rows}"
    );

    // Which answer went to which thread is the order the requests came in.
    let first_is_newest = rows_sent(&requests[0]).contains("newest:");
    let (first, second) = if first_is_newest {
        (&newest, &middle)
    } else {
        (&middle, &newest)
    };
    let one = stored(&bench, first).await.unwrap();
    assert_eq!(one.thread_summary, "First summary.");
    assert_eq!(one.thread_slug.as_deref(), Some("first"));
    let updated = bench.db.get_thread(first).await.unwrap().unwrap();
    assert_eq!(one.source_updated_at, updated.updated_unix);
    assert_eq!((one.usage_count, one.last_usage), (None, None));
    let two = stored(&bench, second).await.unwrap();
    assert_eq!(two.thread_summary, "Second summary.");
    assert_eq!(two.thread_slug, None, "an empty slug is no slug");
    assert_eq!(
        job(&bench, first).await,
        Some(("done".to_string(), 3, None))
    );

    gate.release();
    turn_ended(&mut bench, &thread).await;

    // The next turn's pass takes the one left; the one after finds none.
    turn(&mut bench, &thread, "and another").await;
    until("the third summary is stored", async || {
        stored(&bench, &oldest).await.is_some()
    })
    .await;
    pass_over(&bench).await;
    turn(&mut bench, &thread, "and a last").await;
    pass_over(&bench).await;
    assert_eq!(bench.host.memories.passes(), 3);
    assert_eq!(extractions(&server).await.len(), 3);
    assert_eq!(job(&bench, &thread).await, None);
}

/// Which threads' turns start a pass: one a person attends, the
/// terminal UI's or another client's. Not a `koda exec` run's, an
/// ephemeral thread's or a sub-agent's.
#[test]
fn only_a_thread_a_person_attends_starts_a_pass() {
    let stored = |origin: &ThreadOrigin| koda_state::thread_store::ThreadInfo {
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
        parent_thread_id: origin.parent_thread_id.clone(),
        ephemeral: origin.ephemeral,
        archived_unix: None,
        project_id: None,
        summary: None,
        folder_rules: None,
        sequence: 0,
    };
    let sub_agent = ThreadOrigin {
        parent_thread_id: Some("parent".into()),
        ..from(source::SUB_AGENT)
    };
    for (opened_by, stored_as, starts) in [
        (cli(), cli(), true),
        (from(source::APP_SERVER), from(source::APP_SERVER), true),
        (from(source::EXEC), from(source::EXEC), false),
        // `koda exec resume` of a thread the terminal UI started.
        (from(source::EXEC), cli(), false),
        (ThreadOrigin::default(), ThreadOrigin::default(), false),
        (
            ThreadOrigin {
                ephemeral: true,
                ..cli()
            },
            cli(),
            false,
        ),
        // A side conversation, resumed.
        (
            cli(),
            ThreadOrigin {
                ephemeral: true,
                ..cli()
            },
            false,
        ),
        (sub_agent.clone(), sub_agent.clone(), false),
        // A sub-agent's thread, opened from the terminal UI.
        (cli(), sub_agent.clone(), false),
    ] {
        assert_eq!(
            crate::thread::starts_memory_pass(&opened_by, &stored(&stored_as)),
            starts,
            "opened by {opened_by:?}, stored as {stored_as:?}"
        );
    }
    // A turn keeps its request for a suggested next prompt only in a
    // thread a client of the server started: not the terminal UI's, a
    // `koda exec` run's, an ephemeral one (a side chat) or a sub-agent's.
    for (opened_by, stored_as, suggests) in [
        (from(source::APP_SERVER), from(source::APP_SERVER), true),
        (cli(), cli(), false),
        (from(source::EXEC), from(source::EXEC), false),
        (
            ThreadOrigin {
                ephemeral: true,
                ..from(source::APP_SERVER)
            },
            from(source::APP_SERVER),
            false,
        ),
        (from(source::APP_SERVER), sub_agent.clone(), false),
    ] {
        assert_eq!(
            crate::thread::suggests_prompts(&opened_by, &stored(&stored_as)),
            suggests,
            "opened by {opened_by:?}, stored as {stored_as:?}"
        );
    }
}

/// A `koda exec` run's turn starts no pass, and neither does an
/// ephemeral thread's or a sub-agent's thread's, with memories on and a
/// thread due; the terminal UI's turn then does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_koda_exec_run_never_starts_a_pass() {
    let mut bench = Bench::new().await;
    memories_on(&bench, "");
    let server = model(Vec::new()).await;
    let due = past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let (host, root, endpoint) = (Arc::clone(&bench.host), bench.root.clone(), server.url());
    let open = async |resume: Option<String>, origin: ThreadOrigin| {
        let params = ThreadStartParams {
            model_provider: Some("openai".to_string()),
            base_url: Some(endpoint.clone()),
            model: Some("test-model".to_string()),
            cwd: Some(root.display().to_string()),
            ..Default::default()
        };
        let started = host.start_thread(resume, params, origin).await;
        started.unwrap().thread.id
    };

    let exec = open(None, from(source::EXEC)).await;
    let ephemeral = ThreadOrigin {
        ephemeral: true,
        ..cli()
    };
    let side = open(None, ephemeral).await;
    let child = ThreadOrigin {
        parent_thread_id: Some(bench.caller.clone()),
        ..from(source::SUB_AGENT)
    };
    let child = bench.thread(child, &[]).await;
    let child = open(Some(child), cli()).await;
    for (what, id) in [
        ("koda exec", &exec),
        ("an ephemeral thread", &side),
        ("a sub-agent's thread", &child),
    ] {
        turn(&mut bench, id, "hello").await;
        settled(&bench, id).await;
        assert_eq!(bench.host.memories.passes(), 0, "{what}");
        assert!(!bench.host.memories.is_waiting(), "{what}");
    }
    assert!(extractions(&server).await.is_empty());
    assert!(!store_exists(&bench), "nothing was claimed");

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
    let thread = bench.open_at("openai", &gate.url(), &bench.root).await;

    let turn_id = start_turn(&bench, &thread, "hold this turn").await;
    // The turn is with its model: the pass its message asked for started.
    until("the turn's request is sent", async || {
        !chat_requests(&server).await.is_empty()
    })
    .await;
    assert_eq!(bench.host.memories.passes(), 1);
    let steer = json!({
        "threadId": thread,
        "expectedTurnId": turn_id,
        "input": [{"type": "text", "text": "and mind the tests"}],
    });
    let steered = bench.request("turn/steer", steer).await;
    steered.unwrap_or_else(|e| panic!("turn/steer: {}", e.message));
    gate.release();
    turn_ended(&mut bench, &thread).await;
    settled(&bench, &thread).await;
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
    let thread = bench.open_at("lm-studio", &gate.url(), &bench.root).await;
    // An hour: nothing starts while the test looks.
    bench
        .host
        .memories
        .set_local_idle(Duration::from_secs(3_600));

    start_turn(&bench, &thread, "hold this turn").await;
    // The turn is waiting for its model, and a pass is asked for.
    until("the turn's request is sent", async || {
        !chat_requests(&server).await.is_empty()
    })
    .await;
    assert!(bench.host.memories.is_waiting());
    assert_eq!(bench.host.memories.passes(), 0, "not beside the turn");
    gate.release();
    turn_ended(&mut bench, &thread).await;
    settled(&bench, &thread).await;
    assert!(bench.host.memories.is_waiting());
    assert_eq!(bench.host.memories.passes(), 0, "not before the quiet time");
    assert!(extractions(&server).await.is_empty());
    assert!(!store_exists(&bench), "nothing is claimed while it waits");

    // A short quiet time, counted from the next turn's end.
    bench
        .host
        .memories
        .set_local_idle(Duration::from_millis(50));
    turn(&mut bench, &thread, "and another").await;
    until("the summary is stored", async || {
        stored(&bench, &due).await.is_some()
    })
    .await;
    pass_over(&bench).await;
    // The pass that stored it, and the next, which found nothing due.
    assert_eq!(bench.host.memories.passes(), 2);
    assert!(!bench.host.memories.is_waiting());
    let requests = extractions(&server).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(
        stored(&bench, &due).await.unwrap().thread_summary,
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
    let thread = bench.open_at("lm-studio", &gate.url(), &bench.root).await;
    bench
        .host
        .memories
        .set_local_idle(Duration::from_millis(50));

    turn(&mut bench, &thread, "hello").await;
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
    turn(&mut bench, &thread, "back again").await;
    pass_over(&bench).await;
    assert_eq!(
        job(&bench, &due).await,
        Some(("pending".to_string(), 3, None)),
        "given back, with no try used"
    );
    assert_eq!(stored(&bench, &due).await, None);
    assert!(bench.host.memories.is_waiting());
    assert_eq!(bench.host.memories.passes(), 1);

    // The next quiet stretch: the same thread, asked again.
    gate.release();
    bench
        .host
        .memories
        .set_local_idle(Duration::from_millis(50));
    turn(&mut bench, &thread, "and done").await;
    until("the summary is stored", async || {
        stored(&bench, &due).await.is_some()
    })
    .await;
    pass_over(&bench).await;
    assert_eq!(bench.host.memories.passes(), 3);
    assert_eq!(extractions(&server).await.len(), 2);
    assert_eq!(job(&bench, &due).await, Some(("done".to_string(), 3, None)));
}

/// A pass asked for on demand takes a thread used a minute ago, and
/// runs on a local model without waiting for a quiet host. It still
/// leaves out a `koda exec` run, an archived thread and the thread
/// named as current.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pass_on_demand_skips_the_waits_and_keeps_the_other_gates() {
    let bench = Bench::new().await;
    let server = model(Vec::new()).await;
    let fresh = past(&bench, cli(), "fresh: fix the flaky test", "-1 minutes").await;
    let exec = past(
        &bench,
        from(source::EXEC),
        "exec: a script's run",
        "-7 hours",
    )
    .await;
    let archived = past(&bench, cli(), "archived: old work", "-7 hours").await;
    bench.db.archive_thread(&archived).await.unwrap();
    let current = past(&bench, cli(), "current: this one", "-7 hours").await;
    let mut config = config(ProviderType::LMStudio, &server.url());
    config.memories.max_threads_per_startup = 64;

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
        ("koda exec", &exec),
        ("archived", &archived),
        ("current", &current),
    ] {
        assert_eq!(job(&bench, id).await, None, "{what}");
        assert_eq!(stored(&bench, id).await, None, "{what}");
    }
    assert_eq!(bench.host.memories.passes(), 0, "not the host's own pass");
}

/// An empty answer stores nothing and settles the thread until it
/// changes. A thread used again is extracted again and its row replaced;
/// when the answer is then empty, the row it had goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_answer_stores_nothing_and_a_resumed_thread_is_extracted_again() {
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
    assert_eq!(first.thread_summary, "Fixed the flaky test.");
    assert_eq!(pass().await, PassStats::default());

    // Resumed yesterday, with more said.
    bench
        .say(&id, &[("t2", vec![user("u2", "now rename the crate")])])
        .await;
    touch(&bench, &id, "-1 days").await;
    assert_eq!(pass().await, kept);
    let second = stored(&bench, &id).await.unwrap();
    assert_eq!(second.thread_summary, "Fixed it, then renamed the crate.");
    assert_eq!(second.thread_slug.as_deref(), Some("flaky-test-rename"));
    assert!(second.source_updated_at > first.source_updated_at);
    let requests = extractions(&server).await;
    assert_eq!(requests.len(), 3);
    assert!(user_said(&requests[2], "now rename the crate"));

    // And again, with nothing worth keeping this time.
    touch(&bench, &id, "-1 hours").await;
    assert_eq!(pass().await, empty);
    assert_eq!(stored(&bench, &id).await, None, "the earlier row goes");
    assert_eq!(pass().await, PassStats::default());
    assert_eq!(extractions(&server).await.len(), 4);
}

/// Secrets in a thread don't reach the extraction model, and a secret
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
    for (i, secret) in [key, "abcdefghijklmnop1234", "correcthorsebattery"]
        .into_iter()
        .enumerate()
    {
        assert!(!sent.contains(secret), "fixture secret #{i} was sent");
    }
    let rows = rows_sent(&requests[0]);
    assert!(
        rows.contains(&format!("my key is {REDACTED}, put it in .env"))
            && rows.contains(&format!("Bearer {REDACTED}"))
            && rows.contains(&format!("DB_PASSWORD={REDACTED}")),
        "{rows}"
    );
    assert_eq!(
        stored(&bench, &id).await.unwrap().thread_summary,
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
    one.memories.max_threads_per_startup = 1;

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

/// A thread deleted while its request is with the model keeps nothing:
/// the answer is dropped, and no job is left. That holds when the
/// deletion's own cleanup never ran, since the thread's row is read
/// again as the answer is stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_for_a_thread_deleted_meanwhile_is_dropped() {
    let bench = Bench::new().await;
    let server = model(Vec::new()).await;
    let dropped = PassStats {
        claimed: 1,
        released: 1,
        ..Default::default()
    };
    for what in ["deleted", "deleted, with no cleanup"] {
        // A gate of its own: one that was opened stays open.
        let gate = server.gate("hold this one").await;
        let config = config(ProviderType::OpenAI, &gate.url());
        let id = past(&bench, cli(), "hold this one: the budget", "-7 hours").await;
        let sent_before = extractions(&server).await.len();
        let pass = bench.host.extract_memories_now(&config, None);
        let change = async {
            until("the request is sent", async || {
                extractions(&server).await.len() == sent_before + 1
            })
            .await;
            match what {
                "deleted, with no cleanup" => delete_without_cleanup(&bench, &id).await,
                _ => {
                    let delete = bench.request("thread/delete", json!({"threadId": id}));
                    delete.await.unwrap();
                }
            }
            gate.release();
        };
        let (stats, ()) = tokio::join!(pass, change);
        assert_eq!(stats, dropped, "{what}");
        assert_eq!(stored(&bench, &id).await, None, "{what}");
        assert_eq!(job(&bench, &id).await, None, "{what}");
    }
}

/// Deleting a thread that was extracted takes its summary and its job;
/// an archived one keeps its summary. Rows that a crash left behind, the
/// thread deleted and its cleanup never run, go when the next pass
/// starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deleted_threads_summary_goes_and_a_pass_sweeps_what_a_crash_left() {
    let bench = Bench::new().await;
    let server = model(Vec::new()).await;
    let mut config = config(ProviderType::OpenAI, &server.url());
    config.memories.max_threads_per_startup = 64;
    let deleted = past(&bench, cli(), "rename the crate", "-7 hours").await;
    let archived = past(&bench, cli(), "old work", "-7 hours").await;
    let crashed = past(&bench, cli(), "the tax return", "-7 hours").await;
    let kept = past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let stats = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(stats.stored, 4, "{stats:?}");

    let delete = bench.request("thread/delete", json!({"threadId": deleted}));
    delete.await.unwrap();
    let archive = bench.request("thread/archive", json!({"threadId": archived}));
    archive.await.unwrap();
    assert_eq!(stored(&bench, &deleted).await, None);
    assert_eq!(job(&bench, &deleted).await, None);
    assert!(stored(&bench, &archived).await.is_some());

    delete_without_cleanup(&bench, &crashed).await;
    assert!(stored(&bench, &crashed).await.is_some(), "left behind");
    let stats = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(stats, PassStats::default(), "nothing was due");
    assert_eq!(stored(&bench, &crashed).await, None, "swept");
    assert_eq!(job(&bench, &crashed).await, None);
    assert!(stored(&bench, &kept).await.is_some());
    assert!(stored(&bench, &archived).await.is_some());
}

/// Two passes at once, as two Kodas on one store run them, never ask
/// about the same thread twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_passes_at_once_extract_each_thread_once() {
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

/// What a thread's items are to extraction: the user's words and an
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
        .thread(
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
    let turns = bench.host.thread_turns(&id).await.unwrap();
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

/// A thread larger than the model's window is cut to 70% of it, the
/// user's words kept and tool output dropped first. The window is the
/// thread's, pinned or not, when the thread's model extracts; another
/// model named by `extract_model` has its own, not the one pinned for
/// the thread's.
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
    let stats = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(stats.stored, 1, "{stats:?}");
    let requests = extractions(&server).await;
    assert_eq!(requests[0]["model"], "test-model");
    let sent = block(&requests[0]);
    // 70% of 4,000 tokens, at four bytes a token.
    assert!(sent.len() <= 11_200, "{} bytes", sent.len());
    assert!(
        sent.len() > 8_000,
        "the window is used: {} bytes",
        sent.len()
    );
    let first = rows(&requests[0]);
    let text = |label: &str, text: &str| (label.to_string(), text.to_string());
    assert_eq!(
        first[..2],
        [
            text("[human user]", "fix the flaky test"),
            text("[assistant final]", "Looking into it.")
        ]
    );
    assert!(first.contains(&text("[human user]", "that is enough logs")));
    assert!(first.contains(&text("…", "")));
    // The newest tool rows stay, the oldest go.
    assert!(sent.contains("cat file19.log") && !sent.contains("cat file0.log"));

    // Another model: its own window, which here is Koda's table's, since
    // the server reports none. The 4,000 tokens pinned for the thread's
    // model would have cut the thread; this one takes it whole.
    let own = koda_core::model_context::context_window_for_model("small-model");
    assert!(
        own > 40_000,
        "the table's window for a model it doesn't know: {own}"
    );
    config.memories.extract_model = Some("small-model".to_string());
    let small = extraction_for(&config, "small-model".to_string()).await;
    assert_eq!(small.token_limit, extraction::input_token_limit(own));
    assert_eq!(small.settings.model, "small-model");
    let same = extraction_for(&config, "test-model".to_string()).await;
    assert_eq!(same.token_limit, 2_800, "the thread's pinned window");
    touch(&bench, &id, "-6 hours").await;
    let stats = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(stats.stored, 1, "{stats:?}");
    let requests = extractions(&server).await;
    assert_eq!(requests[1]["model"], "small-model");
    assert!(
        !rows(&requests[1]).contains(&text("…", "")),
        "nothing left out"
    );
}

/// The effort a request carries: Codex's low where a turn would send
/// one, and none where a server might refuse the parameter.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn low_effort_is_sent_only_where_a_turn_would_send_an_effort() {
    let effort = |provider, chosen: Option<&str>, model: &str| {
        let mut thread = config(provider, "http://127.0.0.1:9/v1");
        thread.model_settings.reasoning_effort = chosen.map(str::to_string);
        extraction_effort(&thread, model)
    };
    let low = Some("low".to_string());
    for (provider, chosen, model, sent) in [
        // Anthropic's provider sends the level the model takes, or none.
        (ProviderType::Anthropic, None, "test-model", low.clone()),
        (
            ProviderType::Anthropic,
            Some("high"),
            "another",
            low.clone(),
        ),
        // Elsewhere, only to the thread's model, and only when the
        // thread has an effort chosen for it.
        (ProviderType::OpenAI, None, "test-model", None),
        (
            ProviderType::OpenAI,
            Some("high"),
            "test-model",
            low.clone(),
        ),
        (ProviderType::OpenAI, Some("high"), "another", None),
        (ProviderType::LMStudio, None, "test-model", None),
        (
            ProviderType::LMStudio,
            Some("medium"),
            "test-model",
            low.clone(),
        ),
    ] {
        assert_eq!(
            effort(provider, chosen, model),
            sent,
            "{provider} with {chosen:?} chosen, asking {model}"
        );
    }

    // As sent: no parameter without a choice, low with one.
    let bench = Bench::new().await;
    let server = model(Vec::new()).await;
    past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    past(&bench, cli(), "rename the crate", "-8 hours").await;
    let mut config = config(ProviderType::OpenAI, &server.url());
    config.memories.max_threads_per_startup = 1;
    bench.host.extract_memories_now(&config, None).await;
    config.model_settings.reasoning_effort = Some("high".to_string());
    bench.host.extract_memories_now(&config, None).await;
    let requests = extractions(&server).await;
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0].get("reasoning_effort").is_none(),
        "{}",
        requests[0]
    );
    assert_eq!(requests[1]["reasoning_effort"], "low");
}

/// An `extract_model` the thread's provider can't run stops the pass
/// before it claims anything, so no thread loses a try to a setting.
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

/// Five threads due on a local model, two a pass: once the host has been
/// quiet long enough, pass follows pass until all five are done, and the
/// pass that finds nothing due is the last.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quiet_host_goes_on_pass_after_pass_until_nothing_is_due() {
    let mut bench = Bench::new().await;
    memories_on(&bench, "");
    let server = model(Vec::new()).await;
    let mut ids = Vec::new();
    for n in 1..=5 {
        let said = format!("task-{n}");
        ids.push(past(&bench, cli(), &said, &format!("-{} hours", 6 + n)).await);
    }
    let thread = bench.open_at("lm-studio", &server.url(), &bench.root).await;
    bench
        .host
        .memories
        .set_local_idle(Duration::from_millis(50));

    turn(&mut bench, &thread, "hello").await;
    until("every summary is stored", async || {
        let mut all = true;
        for id in &ids {
            all &= stored(&bench, id).await.is_some();
        }
        all
    })
    .await;
    pass_over(&bench).await;
    // Two, two, one, and the pass that claimed nothing.
    assert_eq!(bench.host.memories.passes(), 4);
    assert!(!bench.host.memories.is_waiting());
    let requests = extractions(&server).await;
    assert_eq!(requests.len(), 5, "each thread once");
    // One at a time, newest first.
    for (n, request) in requests.iter().enumerate() {
        assert!(
            user_said(request, &format!("task-{}", n + 1)),
            "request {n}"
        );
    }
}

/// A turn that starts in the middle of that stops it: the threads the
/// running pass had claimed are given back, the ones not reached are left
/// alone, and the rest is taken up in the next quiet stretch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_in_the_middle_stops_the_passes_and_the_rest_waits() {
    let mut bench = Bench::new().await;
    memories_on(&bench, "");
    let server = model(Vec::new()).await;
    // Holds the third thread's request, in the second pass.
    let gate = server.gate("task-3").await;
    let mut ids = Vec::new();
    for n in 1..=5 {
        let said = format!("task-{n}");
        ids.push(past(&bench, cli(), &said, &format!("-{} hours", 6 + n)).await);
    }
    let thread = bench.open_at("lm-studio", &gate.url(), &bench.root).await;
    bench
        .host
        .memories
        .set_local_idle(Duration::from_millis(50));

    turn(&mut bench, &thread, "hello").await;
    until("the second pass asks about the third thread", async || {
        extractions(&server).await.len() == 3
    })
    .await;
    assert_eq!(bench.host.memories.passes(), 2);
    assert!(stored(&bench, &ids[0]).await.is_some() && stored(&bench, &ids[1]).await.is_some());

    // An hour, so nothing starts again while the test looks.
    bench
        .host
        .memories
        .set_local_idle(Duration::from_secs(3_600));
    turn(&mut bench, &thread, "back again").await;
    pass_over(&bench).await;
    assert_eq!(bench.host.memories.passes(), 2, "no pass after the turn");
    assert!(bench.host.memories.is_waiting());
    let pending = Some(("pending".to_string(), 3, None));
    assert_eq!(
        job(&bench, &ids[2]).await,
        pending,
        "asked about, given back"
    );
    // A thread is claimed as its turn comes, so the pass's second had
    // no lease running while it waited behind the first.
    assert_eq!(job(&bench, &ids[3]).await, None, "not reached");
    assert_eq!(job(&bench, &ids[4]).await, None, "not reached");
    for id in &ids[2..] {
        assert_eq!(stored(&bench, id).await, None);
    }

    gate.release();
    bench
        .host
        .memories
        .set_local_idle(Duration::from_millis(50));
    turn(&mut bench, &thread, "and done").await;
    until("the rest is stored", async || {
        let mut all = true;
        for id in &ids[2..] {
            all &= stored(&bench, id).await.is_some();
        }
        all
    })
    .await;
    pass_over(&bench).await;
    // Three and four, five, and the pass that claimed nothing.
    assert_eq!(bench.host.memories.passes(), 5);
    assert_eq!(
        extractions(&server).await.len(),
        6,
        "the third was asked twice"
    );
}

/// A pass whose threads all fail ends the run of passes: the threads
/// left aren't claimed, and the model isn't asked again until the next
/// quiet stretch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pass_that_settles_nothing_is_not_followed_by_another() {
    let mut bench = Bench::new().await;
    memories_on(&bench, "");
    let server = model(vec![
        text("not the object"),
        text("not the object"),
        text("not the object"),
    ])
    .await;
    let mut ids = Vec::new();
    for n in 1..=3 {
        let said = format!("task-{n}");
        ids.push(past(&bench, cli(), &said, &format!("-{} hours", 6 + n)).await);
    }
    let thread = bench.open_at("lm-studio", &server.url(), &bench.root).await;
    bench
        .host
        .memories
        .set_local_idle(Duration::from_millis(50));

    turn(&mut bench, &thread, "hello").await;
    until("the second thread's job has failed", async || {
        job(&bench, &ids[1])
            .await
            .is_some_and(|job| job.0 == "error")
    })
    .await;
    pass_over(&bench).await;
    assert_eq!(bench.host.memories.passes(), 1);
    assert!(!bench.host.memories.is_waiting());
    assert_eq!(extractions(&server).await.len(), 2);
    for id in &ids[..2] {
        let (status, tries, _) = job(&bench, id).await.unwrap();
        assert_eq!((status.as_str(), tries), ("error", 2));
    }
    assert_eq!(job(&bench, &ids[2]).await, None, "left for another time");
}

/// A model server that takes a chat request, starts a streamed reply and
/// never finishes it. Says on `closed` when the client lets the
/// connection go.
async fn server_that_never_finishes() -> (String, tokio::sync::mpsc::UnboundedReceiver<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (closed, heard) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let closed = closed.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                // The whole request: its head, then the body it announces.
                loop {
                    let Ok(read) = client.read(&mut buffer).await else {
                        return;
                    };
                    if read == 0 {
                        return;
                    }
                    request.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&request);
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    let length = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if body.len() >= length {
                        break;
                    }
                }
                if !String::from_utf8_lossy(&request).contains("/chat/completions") {
                    let _ = client
                        .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n")
                        .await;
                    return;
                }
                let event = "data: {\"choices\":[{\"delta\":{\"content\":\"{\"}}]}\n\n";
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                     transfer-encoding: chunked\r\n\r\n{:x}\r\n{event}\r\n",
                    event.len()
                );
                if client.write_all(reply.as_bytes()).await.is_err() {
                    return;
                }
                // Nothing more is said. The read ends when the client
                // closes the connection.
                while matches!(client.read(&mut buffer).await, Ok(read) if read > 0) {}
                let _ = closed.send(());
            });
        }
    });
    (url, heard)
}

/// A request that outlasts its time fails the job, and ends: the
/// connection is closed, so the server isn't left writing an answer
/// nobody reads with the next request queued behind it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_that_times_out_is_ended_not_left_running() {
    let bench = Bench::new().await;
    let (url, mut closed) = server_that_never_finishes().await;
    let id = past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let config = config(ProviderType::OpenAI, &url);
    bench
        .host
        .memories
        .set_request_timeout(Duration::from_millis(200));

    let stats = bench.host.extract_memories_now(&config, None).await;
    assert_eq!(
        stats,
        PassStats {
            claimed: 1,
            failed: 1,
            ..Default::default()
        }
    );
    let (status, tries, why) = job(&bench, &id).await.unwrap();
    assert_eq!((status.as_str(), tries), ("error", 2));
    assert!(why.unwrap().starts_with("no answer within"));
    let heard = tokio::time::timeout(WAIT, closed.recv()).await;
    assert_eq!(
        heard.expect("the connection is closed within 30 s"),
        Some(())
    );
}

/// On a local model a thread is claimed as its request is about to be
/// made: while the pass's first thread is with the model, its second
/// has no job, so no lease runs down behind another thread's request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_a_local_model_a_thread_is_claimed_as_its_request_is_made() {
    let bench = Bench::new().await;
    let server = model(Vec::new()).await;
    let gate = server.gate("task-1").await;
    let first = past(&bench, cli(), "task-1", "-7 hours").await;
    let second = past(&bench, cli(), "task-2", "-8 hours").await;
    let third = past(&bench, cli(), "task-3", "-9 hours").await;
    let config = config(ProviderType::LMStudio, &gate.url());

    let pass = bench.host.extract_memories_now(&config, None);
    let look = async {
        until("the first thread's request is sent", async || {
            extractions(&server).await.len() == 1
        })
        .await;
        let running = Some(("running".to_string(), 3, None));
        assert_eq!(job(&bench, &first).await, running);
        assert_eq!(job(&bench, &second).await, None, "not claimed yet");
        gate.release();
    };
    let (stats, ()) = tokio::join!(pass, look);
    // The pass's number is still the most it does.
    assert_eq!(
        stats,
        PassStats {
            claimed: 2,
            stored: 2,
            ..Default::default()
        }
    );
    assert!(stored(&bench, &second).await.is_some());
    assert_eq!(job(&bench, &third).await, None);
}

/// A quiet-time timer that fires after a turn has started does nothing,
/// though the turn isn't running yet and the timer could no longer be
/// stopped: no pass starts beside the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_timer_that_fires_after_a_turn_started_starts_no_pass() {
    let bench = Bench::new().await;
    past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let config = config(ProviderType::LMStudio, "http://127.0.0.1:9/v1");
    let host = &bench.host;

    // A pass is waiting, and its timer was armed with no turn started.
    host.memory_pass_asked(&bench.caller, &config);
    let armed_at = host.memories.turns_started();
    // A turn starts; nothing says it is running yet.
    host.memory_pass_makes_way();
    assert!(!host.any_turn_running());
    // The timer, already past its sleep, fires now.
    host.memory_pass_when_quiet(armed_at);
    assert_eq!(host.memories.passes(), 0, "no pass beside the turn");
    assert!(host.memories.is_waiting(), "it waits for the turn's end");
    assert!(!store_exists(&bench));

    // A timer armed after that turn, with none started since, does start it.
    host.memory_pass_when_quiet(host.memories.turns_started());
    assert_eq!(host.memories.passes(), 1);
    pass_over(&bench).await;
}

/// Once the request for a claimed thread is ready, the thread's row is
/// read again: one deleted since it was claimed is not sent to the model
/// at all, and nothing of it is kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_deleted_after_its_claim_is_not_sent() {
    let bench = Bench::new().await;
    let server = model(Vec::new()).await;
    let id = past(&bench, cli(), "plan the household budget", "-7 hours").await;
    let config = config(ProviderType::OpenAI, &server.url());
    let params = Stage1ClaimParams {
        scan_limit: 10,
        max_claimed: 1,
        max_running: 1,
        max_age_days: 10,
        min_idle_hours: 6,
        allowed_sources: &INTERACTIVE_SOURCES,
        lease_seconds: JOB_LEASE_SECONDS,
    };
    let store = bench.db.memories();
    let mut claims = store.claim_stage1_jobs(None, "test", params).await.unwrap();
    let claim = claims.pop().expect("the thread is claimed");
    assert_eq!(claim.thread_id, id);
    // Its row goes now, with the cleanup that would remove the claim not
    // run. Its turns are left, on one connection that doesn't check them
    // against their thread: a deletion that lands after the pass has
    // read the thread's turns finds them in the pass's hands the same way.
    let mut conn = bench.db.pool().acquire().await.unwrap();
    for sql in [
        "PRAGMA foreign_keys = OFF",
        "DELETE FROM sessions WHERE id = ?",
        "PRAGMA foreign_keys = ON",
    ] {
        let run = sqlx::query(sql).bind(&id).execute(&mut *conn);
        run.await.unwrap();
    }
    drop(conn);

    let extraction = extraction_for(&config, config.model.clone()).await;
    let outcome = bench
        .host
        .extract_thread(&extraction, claim, &CancellationToken::new())
        .await;
    assert_eq!(outcome, JobOutcome::Released);
    assert!(chat_requests(&server).await.is_empty(), "nothing was sent");
    assert_eq!(stored(&bench, &id).await, None);
    assert_eq!(job(&bench, &id).await, None);
}

/// A pass on a local model stopped by a turn that asked for none, and
/// that ended before the pass had given its job back, still gets its
/// quiet time counted: it starts again by itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_pass_whose_turn_has_ended_is_started_again() {
    let bench = Bench::new().await;
    let server = model(vec![
        summary("Lost with the stopped request.", "lost"),
        summary("Fixed the flaky test.", "flaky-test"),
    ])
    .await;
    let gate = server.gate(EXTRACTS).await;
    let due = past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let config = config(ProviderType::LMStudio, &gate.url());
    let host = &bench.host;
    host.memories.set_local_idle(Duration::from_millis(50));

    // A pass is asked for and, the host quiet, starts.
    host.memory_pass_asked(&bench.caller, &config);
    host.memory_pass_when_quiet(host.memories.turns_started());
    until("the pass asks the model", async || {
        extractions(&server).await.len() == 1
    })
    .await;
    // A turn that asks for no pass (a goal's, say) starts and ends at
    // once: the pass is told to stop, and has not yet stopped.
    host.memory_pass_makes_way();
    host.memory_pass_after_turn();
    gate.release();
    until("the pass runs again and stores the summary", async || {
        stored(&bench, &due).await.is_some()
    })
    .await;
    pass_over(&bench).await;
    assert_eq!(extractions(&server).await.len(), 2);
    assert!(!host.memories.is_waiting());
}

/// Starting a pass while the runtime is shutting down doesn't hang: the
/// task's future is dropped inside `spawn`, and clearing the running
/// pass as it drops takes the lock the start itself once held.
#[test]
fn starting_a_pass_as_the_runtime_stops_does_not_deadlock() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let bench = runtime.block_on(Bench::new());
    let host = Arc::clone(&bench.host);
    let thread = bench.caller.clone();
    let handle = runtime.handle().clone();
    // Wait for the workers to stop. `shutdown_background` returns before
    // they close the runtime's task list, and a spawn in that gap is still
    // taken: its future is dropped later, on a worker, and the check
    // below can see the pass as running before it is.
    runtime.shutdown_timeout(WAIT);

    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _runtime = handle.enter();
        let config = config(ProviderType::OpenAI, "http://127.0.0.1:9/v1");
        host.memory_pass_asked(&thread, &config);
        let _ = done.send(host.memories.is_running());
    });
    let running = finished.recv_timeout(WAIT);
    assert!(
        !running.expect("the start returns within 30 s"),
        "the pass that could not run is not left as the running one"
    );
}
