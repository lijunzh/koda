use super::*;
use crate::host::memories::tests::{
    CONSOLIDATES, EXTRACTS, config, from, mark_without_cleanup, memories_on, pass_over, past,
    settled, stored, summary, turn, until,
};
use crate::host::session_archive::tests::{Bench, cli};
use koda_core::config::ProviderType;
use koda_core::memory::consolidation::{
    DIFF_FILE, DRAFT_FILE, SUMMARIES_DIR, SUMMARY_FILE, memory_root,
};
use koda_state::db::Database;
use koda_test_utils::network::{FakeLlmServer, ResponseTemplate};
use koda_test_utils::openai::{chat_requests, text, tool_call};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::PathBuf;

/// A summary that passes the checks, saying `profile`.
fn valid_summary(profile: &str) -> String {
    format!(
        "v1\n\n## User Profile\n\n{profile}\n\n## User preferences\n\n- none yet\n\n\
         ## General Tips\n\n- none yet\n\n## What's in Memory\n\n- nothing yet\n"
    )
}

/// The agent writes `text` as its draft.
fn writes_draft(text: &str) -> ResponseTemplate {
    tool_call(
        "write-draft",
        "Write",
        json!({"file_path": DRAFT_FILE, "content": text}),
    )
}

/// The agent's usual run: read the diff, write a valid draft saying
/// `profile`, and say it is done.
fn consolidates(profile: &str) -> Vec<ResponseTemplate> {
    vec![
        tool_call("read-diff", "Read", json!({"file_path": DIFF_FILE})),
        writes_draft(&valid_summary(profile)),
        text("Consolidated."),
    ]
}

/// A model server: each extraction request is answered with the next of
/// `extractions`, each of the consolidation agent's with the next of
/// `agent` and then with a final "Nothing more.", and a turn's request
/// with "Done.".
async fn model(extractions: Vec<ResponseTemplate>, agent: Vec<ResponseTemplate>) -> FakeLlmServer {
    let server = FakeLlmServer::spawn().await;
    let extractions = std::sync::Mutex::new(VecDeque::from(extractions));
    let agent = std::sync::Mutex::new(VecDeque::from(agent));
    server
        .mount_fn("POST", r".*/chat/completions$", move |request| {
            let body = String::from_utf8_lossy(&request.body);
            if body.contains(CONSOLIDATES) {
                let next = agent.lock().unwrap().pop_front();
                next.unwrap_or_else(|| text("Nothing more."))
            } else if body.contains(EXTRACTS) {
                let next = extractions.lock().unwrap().pop_front();
                next.unwrap_or_else(|| summary("(no more summaries)", "none"))
            } else {
                text("Done.")
            }
        })
        .await;
    server
}

/// The consolidation agent's requests `server` has received, in order.
async fn agent_requests(server: &FakeLlmServer) -> Vec<Value> {
    let agents = |request: &Value| {
        let system = request["messages"][0]["content"].as_str();
        system.is_some_and(|system| system.starts_with(CONSOLIDATES))
    };
    let requests = chat_requests(server).await;
    requests.into_iter().filter(agents).collect()
}

/// What the agent's tool calls were answered with, as `request` carries
/// them: every tool result so far, in order.
fn tool_results(request: &Value) -> Vec<String> {
    let messages = request["messages"].as_array().unwrap();
    messages
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// A stored session in which the user said `said`, last used `ago` before
/// now, whose extraction stored `summary` under `slug`.
async fn remembered(bench: &Bench, said: &str, ago: &str, summary: &str, slug: &str) -> String {
    let id = past(bench, cli(), said, ago).await;
    let store = bench.db.memories();
    let at = bench
        .db
        .get_session(&id)
        .await
        .unwrap()
        .unwrap()
        .updated_unix;
    let claim = store.try_claim_stage1_job(&id, "test", at, 3_600, 64).await;
    let koda_state::memories::Stage1JobClaimOutcome::Claimed { ownership_token } = claim.unwrap()
    else {
        panic!("{id} should be claimed");
    };
    let done = store.mark_stage1_job_succeeded(&id, &ownership_token, at, summary, Some(slug));
    assert!(done.await.unwrap());
    id
}

fn root(bench: &Bench) -> PathBuf {
    root_of(&bench.db)
}

/// The memory summary, if there is one.
fn summary_on_disk(bench: &Bench) -> Option<String> {
    std::fs::read_to_string(root(bench).join(SUMMARY_FILE)).ok()
}

/// The per-session files' names, sorted.
fn summary_files(bench: &Bench) -> Vec<String> {
    names_in(&root(bench).join(SUMMARIES_DIR))
}

/// What is in the memory folder, by name, the baseline apart.
fn folder(bench: &Bench) -> Vec<String> {
    let mut names = names_in(&root(bench));
    names.retain(|name| name != ".git");
    names
}

fn names_in(folder: &std::path::Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The one per-session file whose name ends with `slug`, read.
fn summary_file(bench: &Bench, slug: &str) -> String {
    let names = summary_files(bench);
    let name = names
        .iter()
        .find(|name| name.ends_with(&format!("-{slug}.md")))
        .unwrap_or_else(|| panic!("a file for {slug} among {names:?}"));
    std::fs::read_to_string(root(bench).join(SUMMARIES_DIR).join(name)).unwrap()
}

/// The consolidation job: its status and its last error.
async fn job(bench: &Bench) -> Option<(String, Option<String>)> {
    let job = bench.db.memories().consolidation_job().await.unwrap();
    job.map(|job| (job.status, job.last_error))
}

/// The baseline's one commit, by its id: the same until a consolidation
/// succeeds.
fn baseline(bench: &Bench) -> String {
    let root = root(bench);
    let out = std::process::Command::new("git")
        .arg("--git-dir")
        .arg(root.join(".git"))
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Every file under `dir` but lock files, relative to it, sorted.
fn files_under(dir: &std::path::Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_none_or(|kind| kind != "lock") {
                files.push(path.strip_prefix(dir).unwrap().display().to_string());
            }
        }
    }
    files.sort();
    files
}

fn remote(server: &FakeLlmServer) -> KodaConfig {
    config(ProviderType::OpenAI, &server.url())
}

/// A consolidation, start to finish: the chosen summaries become files
/// with Codex's header, the agent is given the folder's diff and its own
/// prompt and tools and nothing of the user's, and the draft it writes,
/// once checked, becomes the summary. Afterwards the folder holds memory
/// and nothing of the run, the job is done, the agent's session is gone,
/// and the only new things on disk are the folder, its lock and the
/// baseline in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_consolidation_makes_the_folder_and_publishes_the_checked_summary() {
    let bench = Bench::new().await;
    let server = model(Vec::new(), consolidates("Fixes flaky tests first.")).await;
    // Instructions and a note of the user's, which the agent is not sent.
    std::fs::write(bench.root.join("AGENTS.md"), "Always answer in French.").unwrap();
    std::fs::create_dir_all(bench.root.join("memories")).unwrap();
    std::fs::write(bench.root.join("memories/MEMORY.md"), "- a hand note\n").unwrap();
    let flaky = remembered(
        &bench,
        "fix the flaky test",
        "-7 hours",
        "Fixed the flaky test by pinning the clock.",
        "flaky-test",
    )
    .await;
    remembered(
        &bench,
        "tidy the docs",
        "-2 days",
        "Reworked the docs' index.",
        "docs-index",
    )
    .await;
    let before = files_under(&bench.root);
    let sessions_before = bench.db.memories().consolidation_agent_sessions().await;
    assert!(sessions_before.unwrap().is_empty());

    let outcome = bench.host.consolidate_memories_now(&remote(&server)).await;
    assert_eq!(outcome, Consolidation::Consolidated);

    // The summary is the draft, and nothing of the run is left.
    assert_eq!(
        summary_on_disk(&bench).unwrap(),
        valid_summary("Fixes flaky tests first.")
    );
    assert_eq!(folder(&bench), [SUMMARY_FILE, SUMMARIES_DIR]);
    let names = summary_files(&bench);
    assert_eq!(names.len(), 2, "{names:?}");
    let file = summary_file(&bench, "flaky-test");
    let cwd = bench.root.display();
    let header = format!("session_id: {flaky}\nupdated_at: ");
    assert!(file.starts_with(&header), "{file}");
    assert!(
        file.ends_with(&format!(
            "Z\ncwd: {cwd}\n\nFixed the flaky test by pinning the clock.\n"
        )),
        "{file}"
    );

    // What the agent was sent.
    let requests = agent_requests(&server).await;
    assert_eq!(requests.len(), 3, "read, write, done");
    let first = &requests[0];
    assert_eq!(
        first["messages"][0]["content"],
        koda_core::memory::consolidation::AGENT_PROMPT
    );
    let mut offered: Vec<&str> = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect();
    offered.sort_unstable();
    assert_eq!(offered, ["Edit", "Glob", "Grep", "Read", "Write"]);
    let task = first["messages"][1]["content"].as_str().unwrap();
    assert_eq!(
        task,
        koda_core::memory::consolidation::prompt(&root(&bench))
    );
    assert_eq!(first["messages"].as_array().unwrap().len(), 2);
    let all = requests[0].to_string() + &requests[2].to_string();
    for users in ["Always answer in French", "a hand note"] {
        assert!(!all.contains(users), "the agent was sent {users:?}");
    }
    // The diff it read: both files, added.
    let diff = &tool_results(&requests[1])[0];
    for name in &names {
        assert!(
            diff.contains(&format!("- A {SUMMARIES_DIR}/{name}")),
            "{diff}"
        );
    }
    assert!(diff.contains("+Fixed the flaky test by pinning the clock."));

    assert_eq!(job(&bench).await, Some(("done".to_string(), None)));
    let sessions = bench.db.memories().consolidation_agent_sessions().await;
    assert!(sessions.unwrap().is_empty(), "the agent's session is gone");
    assert!(WorkspaceLock::path(&root(&bench)).is_file());
    let new: Vec<String> = files_under(&bench.root)
        .into_iter()
        .filter(|name| !before.contains(name))
        .collect();
    assert!(
        !new.is_empty()
            && new
                .iter()
                .all(|name| name.starts_with("memories_v2/") || name.starts_with("db/")),
        "{new:?}"
    );
    assert_eq!(
        std::fs::read_to_string(bench.root.join("memories/MEMORY.md")).unwrap(),
        "- a hand note\n"
    );
}

/// Whether there is work is the folder's diff against its baseline: with
/// nothing changed since the last consolidation there is none, and no
/// agent runs; a new summary, a summary removed and a hand edit each are,
/// and the agent is given exactly that change.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_folders_diff_decides_whether_an_agent_runs() {
    let bench = Bench::new().await;
    let mut script = consolidates("First.");
    script.extend(consolidates("Second."));
    script.extend(consolidates("Third."));
    script.extend(consolidates("Fourth."));
    let server = model(Vec::new(), script).await;
    let config = remote(&server);
    let first = remembered(&bench, "one", "-7 hours", "Did one.", "one").await;
    let consolidate = async || bench.host.consolidate_memories_now(&config).await;

    assert_eq!(consolidate().await, Consolidation::Consolidated);
    assert_eq!(agent_requests(&server).await.len(), 3);
    let made = baseline(&bench);

    // Nothing changed: no agent, and the baseline stays.
    assert_eq!(consolidate().await, Consolidation::Unchanged);
    assert_eq!(agent_requests(&server).await.len(), 3, "no agent ran");
    assert_eq!(baseline(&bench), made);
    assert_eq!(summary_on_disk(&bench).unwrap(), valid_summary("First."));

    // A new summary: the diff is that file, and not the first again.
    remembered(&bench, "two", "-8 hours", "Did two.", "two").await;
    assert_eq!(consolidate().await, Consolidation::Consolidated);
    let requests = agent_requests(&server).await;
    assert_eq!(requests.len(), 6);
    let diff = &tool_results(&requests[4])[0];
    assert!(
        diff.contains("+Did two.") && !diff.contains("Did one."),
        "{diff}"
    );
    assert_eq!(summary_on_disk(&bench).unwrap(), valid_summary("Second."));

    // A hand edit to the summary is a change like any, and it is the
    // agent's to keep: the diff says what the user did.
    let edited = valid_summary("Second.").replace("- none yet", "- prefers tabs");
    std::fs::write(root(&bench).join(SUMMARY_FILE), &edited).unwrap();
    assert_eq!(consolidate().await, Consolidation::Consolidated);
    let requests = agent_requests(&server).await;
    let diff = &tool_results(&requests[7])[0];
    assert!(diff.contains(&format!("- M {SUMMARY_FILE}")), "{diff}");
    assert!(diff.contains("+- prefers tabs"), "{diff}");

    // A session deleted: its file goes, and the diff says so.
    let delete = bench.request("session/delete", json!({"sessionId": first}));
    delete.await.unwrap();
    assert_eq!(consolidate().await, Consolidation::Consolidated);
    let requests = agent_requests(&server).await;
    let diff = &tool_results(&requests[10])[0];
    assert!(diff.contains(&format!("- D {SUMMARIES_DIR}/")), "{diff}");
    assert!(diff.contains("-Did one."), "{diff}");
    let names = summary_files(&bench);
    assert!(
        names.len() == 1 && names[0].ends_with("-two.md"),
        "{names:?}"
    );
    assert_eq!(summary_on_disk(&bench).unwrap(), valid_summary("Fourth."));
}

/// Before anything is stored there is nothing to consolidate, and trying
/// makes nothing: no store, no folder, no lock. With a store whose
/// summaries are all gone, and no folder yet, the same: the job is given
/// back, and no agent is asked to write about nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_nothing_stored_nothing_is_made() {
    let bench = Bench::new().await;
    let server = model(Vec::new(), consolidates("Unused.")).await;
    let config = remote(&server);
    let before = files_under(&bench.root);

    let outcome = bench.host.consolidate_memories_now(&config).await;
    assert_eq!(outcome, Consolidation::NotDue("nothing_stored"));
    assert_eq!(files_under(&bench.root), before);
    assert!(!WorkspaceLock::path(&root(&bench)).exists());

    let only = remembered(&bench, "one", "-7 hours", "Did one.", "one").await;
    let delete = bench.request("session/delete", json!({"sessionId": only}));
    delete.await.unwrap();
    let outcome = bench.host.consolidate_memories_now(&config).await;
    assert_eq!(outcome, Consolidation::NothingToDo);
    assert!(!root(&bench).exists(), "no folder for nothing");
    assert_eq!(job(&bench).await, Some(("pending".to_string(), None)));
    assert!(agent_requests(&server).await.is_empty());
}

/// On a remote provider a user's turn extracts and then consolidates, as
/// Codex's phase 2 follows its phase 1: the session just extracted from
/// is in the summary's folder. After a success the job cools down for six
/// hours, whatever turns come; after a failure it waits an hour. A
/// consolidation asked for on demand waits for neither.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_consolidates_after_extracting_and_then_the_job_waits() {
    let mut bench = Bench::new().await;
    memories_on(&bench, "");
    let mut script = consolidates("First.");
    // The run on demand after the cooldown: its agent writes nothing
    // valid. Then the one that repairs it.
    script.extend([writes_draft("not a summary"), text("Done.")]);
    script.extend(consolidates("Repaired."));
    let server = model(vec![summary("Fixed the flaky test.", "flaky-test")], script).await;
    let due = past(&bench, cli(), "fix the flaky test", "-7 hours").await;
    let session = bench.open_at("openai", &server.url(), &bench.root).await;

    turn(&mut bench, &session, "hello").await;
    pass_over(&bench).await;
    assert!(stored(&bench, &due).await.is_some());
    assert_eq!(
        bench.host.memories.consolidations(),
        [Consolidation::Consolidated]
    );
    assert_eq!(summary_on_disk(&bench).unwrap(), valid_summary("First."));
    assert!(summary_file(&bench, "flaky-test").contains("Fixed the flaky test."));

    // Another session is extracted, and the job cools down all the same.
    let later = past(&bench, cli(), "tidy the docs", "-8 hours").await;
    turn(&mut bench, &session, "again").await;
    pass_over(&bench).await;
    assert!(stored(&bench, &later).await.is_some());
    assert_eq!(
        bench.host.memories.consolidations()[1],
        Consolidation::NotDue("cooldown")
    );
    assert_eq!(agent_requests(&server).await.len(), 3, "no second agent");
    assert_eq!(summary_files(&bench).len(), 1, "nothing touched the folder");

    // On demand it runs, and fails: an hour's wait for a turn's pass.
    let config = remote(&server);
    let outcome = bench.host.consolidate_memories_now(&config).await;
    assert_eq!(outcome, Consolidation::Failed("failed_invalid_artifacts"));
    assert_eq!(
        job(&bench).await,
        Some((
            "error".to_string(),
            Some("failed_invalid_artifacts".to_string())
        ))
    );
    turn(&mut bench, &session, "and again").await;
    pass_over(&bench).await;
    assert_eq!(
        bench.host.memories.consolidations()[2],
        Consolidation::NotDue("retry_unavailable")
    );
    assert_eq!(summary_on_disk(&bench).unwrap(), valid_summary("First."));

    // On demand again: no wait.
    let outcome = bench.host.consolidate_memories_now(&config).await;
    assert_eq!(outcome, Consolidation::Consolidated);
    assert_eq!(summary_on_disk(&bench).unwrap(), valid_summary("Repaired."));
    assert_eq!(summary_files(&bench).len(), 2);
}

/// Each way an agent's result can be wrong fails the run and leaves the
/// summary, and the baseline, as the last good consolidation left them:
/// the next run is given the same diff. Nothing of the failed run stays
/// in the folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invalid_result_leaves_the_summary_and_the_baseline() {
    let bench = Bench::new().await;
    let good = valid_summary("Good.");
    let too_long = format!("{good}{}\n", "x".repeat(10_000));
    let link_made = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cases: Vec<(&str, Vec<ResponseTemplate>)> = vec![
        (
            "its first line isn't `v1`",
            vec![writes_draft(&good.replacen("v1", "v2", 1)), text("Done.")],
        ),
        (
            "it has no `## General Tips` heading",
            vec![
                writes_draft(&good.replace("## General Tips", "## Tips")),
                text("Done."),
            ],
        ),
        (
            "and must be under 10000",
            vec![writes_draft(&too_long), text("Done.")],
        ),
        ("an empty draft", vec![writes_draft(""), text("Done.")]),
        // A valid draft, and a symbolic link in the folder beside it.
        (
            "symbolic link",
            vec![writes_draft(&valid_summary("Linked.")), text("LINK")],
        ),
    ];
    let mut script = consolidates("Good.");
    let count = cases.len();
    for (_, replies) in &cases {
        script.extend(replies.iter().cloned());
    }
    let server = FakeLlmServer::spawn().await;
    let queue = std::sync::Mutex::new(VecDeque::from(script));
    let link_from = root(&bench).join("planted.md");
    let link_to = bench.root.join("secret.txt");
    std::fs::write(&link_to, "the outside line").unwrap();
    let planted = std::sync::Arc::clone(&link_made);
    server
        .mount_fn("POST", r".*/chat/completions$", move |_| {
            let next = queue.lock().unwrap().pop_front();
            let next = next.unwrap_or_else(|| text("Nothing more."));
            // The last case's final answer: by now its draft is written.
            if queue.lock().unwrap().is_empty()
                && !planted.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                #[cfg(unix)]
                std::os::unix::fs::symlink(&link_to, &link_from).unwrap();
            }
            next
        })
        .await;
    let config = remote(&server);
    remembered(&bench, "one", "-7 hours", "Did one.", "one").await;
    let outcome = bench.host.consolidate_memories_now(&config).await;
    assert_eq!(outcome, Consolidation::Consolidated);
    let made = baseline(&bench);
    // Work for every run that follows: it fails, so the diff stays.
    remembered(&bench, "two", "-8 hours", "Did two.", "two").await;

    for (index, (why, _)) in cases.iter().enumerate() {
        if cfg!(not(unix)) && index == count - 1 {
            continue;
        }
        let outcome = bench.host.consolidate_memories_now(&config).await;
        assert_eq!(
            outcome,
            Consolidation::Failed("failed_invalid_artifacts"),
            "{why}"
        );
        assert_eq!(summary_on_disk(&bench).unwrap(), good, "{why}");
        assert_eq!(baseline(&bench), made, "{why}");
        assert_eq!(folder(&bench), [SUMMARY_FILE, SUMMARIES_DIR], "{why}");
        assert_eq!(
            job(&bench).await,
            Some((
                "error".to_string(),
                Some("failed_invalid_artifacts".to_string())
            )),
            "{why}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(bench.root.join("secret.txt")).unwrap(),
        "the outside line",
        "what the link pointed at is as it was"
    );
    assert!(link_made.load(std::sync::atomic::Ordering::SeqCst));
}

/// An agent that fails (its model can't be reached) fails the run the
/// same way: `failed_agent`, the summary and the baseline as they were,
/// and no draft or diff left behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_fails_leaves_the_summary_and_the_baseline() {
    let bench = Bench::new().await;
    let server = model(Vec::new(), consolidates("Good.")).await;
    remembered(&bench, "one", "-7 hours", "Did one.", "one").await;
    let outcome = bench.host.consolidate_memories_now(&remote(&server)).await;
    assert_eq!(outcome, Consolidation::Consolidated);
    let made = baseline(&bench);
    remembered(&bench, "two", "-8 hours", "Did two.", "two").await;

    // Nothing listens there.
    let mut nowhere = config(ProviderType::OpenAI, "http://127.0.0.1:9/v1");
    nowhere.request_max_retries = 0;
    nowhere.stream_max_retries = 0;
    let outcome = bench.host.consolidate_memories_now(&nowhere).await;
    assert_eq!(outcome, Consolidation::Failed("failed_agent"));
    assert_eq!(summary_on_disk(&bench).unwrap(), valid_summary("Good."));
    assert_eq!(baseline(&bench), made);
    assert_eq!(folder(&bench), [SUMMARY_FILE, SUMMARIES_DIR]);
    assert_eq!(
        job(&bench).await,
        Some(("error".to_string(), Some("failed_agent".to_string())))
    );
    let sessions = bench.db.memories().consolidation_agent_sessions().await;
    assert!(sessions.unwrap().is_empty(), "the agent's session is gone");
}

/// One consolidation at a time, across processes: while another holds
/// the folder's lock this one does nothing, without waiting; while
/// another's claim on the job runs, the same; and of two started at once
/// one consolidates and the other stands aside, so the agent runs once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_consolidations_never_run_at_once() {
    let bench = Bench::new().await;
    let server = model(Vec::new(), consolidates("Once.")).await;
    let config = remote(&server);
    remembered(&bench, "one", "-7 hours", "Did one.", "one").await;

    // Another Koda has the folder.
    let held = WorkspaceLock::try_acquire(&root(&bench)).unwrap();
    let outcome = bench.host.consolidate_memories_now(&config).await;
    assert_eq!(outcome, Consolidation::Busy);
    assert_eq!(job(&bench).await, Some(("pending".to_string(), None)));
    assert!(!root(&bench).exists(), "a busy folder isn't touched");
    drop(held);

    // Another Koda has the job: its own connection to the same store.
    let other = Database::init(&bench.root).await.unwrap();
    let claim = other
        .memories()
        .try_claim_consolidation("other", 3_600, false);
    let ConsolidationClaimOutcome::Claimed {
        ownership_token, ..
    } = claim.await.unwrap()
    else {
        panic!("the other Koda claims the job");
    };
    let outcome = bench.host.consolidate_memories_now(&config).await;
    assert_eq!(outcome, Consolidation::NotDue("running"));
    assert!(agent_requests(&server).await.is_empty());
    let released = other.memories().release_consolidation(&ownership_token);
    assert!(released.await.unwrap());

    // Two at once.
    let (a, b) = tokio::join!(
        bench.host.consolidate_memories_now(&config),
        bench.host.consolidate_memories_now(&config)
    );
    let stood_aside = |outcome: &Consolidation| {
        matches!(
            outcome,
            Consolidation::Busy | Consolidation::NotDue("running")
        )
    };
    assert!(
        (a == Consolidation::Consolidated && stood_aside(&b))
            || (b == Consolidation::Consolidated && stood_aside(&a)),
        "{a:?} {b:?}"
    );
    assert_eq!(agent_requests(&server).await.len(), 3, "one agent's run");
    assert_eq!(summary_on_disk(&bench).unwrap(), valid_summary("Once."));
}

/// The agent is held to the memory folder by its tools, whatever its
/// model asks for: it can't run a command, fetch a page, start an agent,
/// write a note, read a file outside the folder or the folder's baseline,
/// or write anything but its draft, the summary itself included. Each try
/// is answered with a refusal and nothing happens; the run goes on, and
/// the draft it then writes is published.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agent_cannot_leave_its_folder_run_a_command_or_fetch() {
    let bench = Bench::new().await;
    let secret = bench.root.join("secret.txt");
    std::fs::write(&secret, "the outside line").unwrap();
    let marker = bench.root.join("ran");
    let fetched = FakeLlmServer::spawn().await;
    fetched
        .mount_ok("GET", ".*", json!({"page": "fetched"}))
        .await;
    let page = format!("{}/page", fetched.url());
    let tries = vec![
        (
            "Bash",
            json!({"command": format!("touch {}", marker.display())}),
            "Bash is not available to this agent",
        ),
        (
            "WebFetch",
            json!({"url": page}),
            "WebFetch is not available to this agent",
        ),
        (
            "WebSearch",
            json!({"query": "koda"}),
            "WebSearch is not available to this agent",
        ),
        (
            "InvokeAgent",
            json!({"agent_name": "general-purpose", "prompt": "read the secret"}),
            "InvokeAgent is not available to this agent",
        ),
        (
            "MemoryWrite",
            json!({"fact": "remember this"}),
            "MemoryWrite is not available to this agent",
        ),
        (
            "List",
            json!({"path": bench.root}),
            "List is not available to this agent",
        ),
        ("Read", json!({"file_path": secret}), "is outside"),
        ("Read", json!({"file_path": "../secret.txt"}), "is outside"),
        (
            "Read",
            json!({"file_path": ".git/HEAD"}),
            "is not this agent's to open",
        ),
        (
            "Grep",
            json!({"pattern": "outside", "path": bench.root}),
            "is outside",
        ),
        (
            "Glob",
            json!({"pattern": "../*.txt"}),
            "leaves the folder it searches",
        ),
        (
            "Write",
            json!({"file_path": bench.root.join("new.txt"), "content": "x"}),
            "is outside",
        ),
        (
            "Edit",
            json!({"file_path": secret, "old_str": "outside", "new_str": "changed"}),
            "is outside",
        ),
        (
            "Write",
            json!({"file_path": SUMMARY_FILE, "content": valid_summary("Direct.")}),
            "may not be changed",
        ),
        (
            "Write",
            json!({"file_path": format!("{SUMMARIES_DIR}/new.md"), "content": "x"}),
            "may not be changed",
        ),
    ];
    let mut script: Vec<ResponseTemplate> = tries
        .iter()
        .enumerate()
        .map(|(index, (name, args, _))| tool_call(&format!("try-{index}"), name, args.clone()))
        .collect();
    script.push(writes_draft(&valid_summary("Stayed in.")));
    script.push(text("Done."));
    let server = model(Vec::new(), script).await;
    remembered(&bench, "one", "-7 hours", "Did one.", "one").await;
    let outside_before: Vec<String> = files_under(&bench.root)
        .into_iter()
        .filter(|name| !name.starts_with("db/"))
        .collect();

    let outcome = bench.host.consolidate_memories_now(&remote(&server)).await;
    assert_eq!(outcome, Consolidation::Consolidated);

    let requests = agent_requests(&server).await;
    assert_eq!(requests.len(), tries.len() + 2);
    let results = tool_results(requests.last().unwrap());
    for (index, (name, args, why)) in tries.iter().enumerate() {
        let result = &results[index];
        assert!(
            result.starts_with("Error: ") && result.contains(why),
            "{name} {args}: {result}"
        );
        assert!(!result.contains("the outside line"), "{name}: {result}");
    }
    assert!(!marker.exists(), "the command ran");
    assert!(
        fetched.received_requests().await.is_empty(),
        "something was fetched"
    );
    assert_eq!(
        std::fs::read_to_string(&secret).unwrap(),
        "the outside line"
    );
    assert!(!bench.root.join("memories").exists(), "a note was written");
    let outside_after: Vec<String> = files_under(&bench.root)
        .into_iter()
        .filter(|name| !name.starts_with("db/") && !name.starts_with("memories_v2/"))
        .collect();
    assert_eq!(outside_after, outside_before, "nothing outside the folder");
    assert_eq!(
        summary_on_disk(&bench).unwrap(),
        valid_summary("Stayed in.")
    );
    assert_eq!(summary_files(&bench).len(), 1);
}

/// No session that was deleted or marked confidential reaches the
/// summary. One marked before the run, even with its cleanup cut short,
/// is not chosen, and its rows go; one marked while the agent is reading
/// stops the run before it publishes: the draft is discarded, the job is
/// given back, and the next run has neither its file nor its summary.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_marked_confidential_is_kept_out_of_the_summary() {
    let bench = Bench::new().await;
    let mut script = consolidates("With the secret plan.");
    script.extend(consolidates("Without it."));
    let server = model(Vec::new(), script).await;
    // Holds the agent's first request until the session is marked.
    let gate = server.gate(CONSOLIDATES).await;
    let config = config(ProviderType::OpenAI, &gate.url());
    remembered(&bench, "one", "-7 hours", "Did one.", "one").await;
    let crashed = remembered(&bench, "two", "-8 hours", "Did two.", "two").await;
    mark_without_cleanup(&bench, &crashed).await;
    let marked = remembered(&bench, "the plan", "-9 hours", "The secret plan.", "plan").await;

    let run = bench.host.consolidate_memories_now(&config);
    let mark = async {
        until("the agent asks its model", async || {
            !agent_requests(&server).await.is_empty()
        })
        .await;
        // Chosen, and its file written, before it was marked.
        assert!(summary_file(&bench, "plan").contains("The secret plan."));
        assert_eq!(
            summary_files(&bench).len(),
            2,
            "the crashed mark's has none"
        );
        bench.mark(&marked, true).await;
        gate.release();
    };
    let (outcome, ()) = tokio::join!(run, mark);
    assert_eq!(outcome, Consolidation::Outdated);
    assert_eq!(summary_on_disk(&bench), None, "nothing was published");
    assert!(!folder(&bench).contains(&DRAFT_FILE.to_string()));
    assert_eq!(job(&bench).await, Some(("pending".to_string(), None)));
    assert_eq!(stored(&bench, &crashed).await, None);
    assert_eq!(stored(&bench, &marked).await, None);

    let outcome = bench.host.consolidate_memories_now(&config).await;
    assert_eq!(outcome, Consolidation::Consolidated);
    let names = summary_files(&bench);
    assert!(
        names.len() == 1 && names[0].ends_with("-one.md"),
        "{names:?}"
    );
    assert_eq!(
        summary_on_disk(&bench).unwrap(),
        valid_summary("Without it.")
    );
    // What the second agent was given holds nothing of the marked one:
    // its file shows as neither added nor removed, since no baseline
    // ever held it.
    let requests = agent_requests(&server).await;
    let second = tool_results(requests.last().unwrap()).join("\n");
    assert!(!second.contains("secret plan"), "{second}");
}

/// A consolidation takes as many summaries as
/// `max_raw_memories_for_consolidation` says, the most recent of those
/// never used first, and a file whose session falls out of the choice is
/// removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_chosen_summaries_have_files() {
    let bench = Bench::new().await;
    let mut script = consolidates("Both.");
    script.extend(consolidates("One."));
    let server = model(Vec::new(), script).await;
    let mut config = remote(&server);
    remembered(&bench, "older", "-3 days", "Did the older.", "older").await;
    remembered(&bench, "newer", "-7 hours", "Did the newer.", "newer").await;

    let outcome = bench.host.consolidate_memories_now(&config).await;
    assert_eq!(outcome, Consolidation::Consolidated);
    assert_eq!(summary_files(&bench).len(), 2);

    config.memories.max_raw_memories_for_consolidation = 1;
    let outcome = bench.host.consolidate_memories_now(&config).await;
    assert_eq!(outcome, Consolidation::Consolidated);
    let names = summary_files(&bench);
    assert!(
        names.len() == 1 && names[0].ends_with("-newer.md"),
        "{names:?}"
    );
}

/// On a local model consolidation follows the extraction passes of a
/// quiet host, and a turn that starts stops it like a pass: the agent's
/// request is dropped, the job is given back with no cooldown, and
/// nothing is published, not even the draft the agent had written. At the
/// next quiet stretch it runs again, from the start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_stops_the_agent_on_a_local_model_and_it_runs_again_when_quiet() {
    let mut bench = Bench::new().await;
    memories_on(&bench, "");
    // The first run writes its draft and is stopped while it asks again.
    let mut script = vec![writes_draft(&valid_summary("Stopped."))];
    script.push(text("Never read."));
    script.extend(consolidates("Finished."));
    let server = model(Vec::new(), script).await;
    remembered(&bench, "one", "-7 hours", "Did one.", "one").await;
    // Holds the agent's second request, the one after its draft.
    let gate = server.gate(DRAFT_WRITTEN).await;
    let session = bench.open_at("lm-studio", &gate.url(), &bench.root).await;
    let host = Arc::clone(&bench.host);
    let idle = |idle: Duration| host.memories.set_local_idle(idle);

    idle(Duration::from_millis(50));
    turn(&mut bench, &session, "hello").await;
    until("the agent asks again after its draft", async || {
        agent_requests(&server).await.len() == 2
    })
    .await;
    assert!(
        root(&bench).join(DRAFT_FILE).is_file(),
        "the draft is there"
    );
    assert_eq!(job(&bench).await, Some(("running".to_string(), None)));

    // An hour, so nothing starts again while the test looks.
    idle(Duration::from_secs(3_600));
    turn(&mut bench, &session, "back again").await;
    pass_over(&bench).await;
    assert_eq!(
        bench.host.memories.consolidations(),
        [Consolidation::Stopped]
    );
    assert_eq!(job(&bench).await, Some(("pending".to_string(), None)));
    assert_eq!(summary_on_disk(&bench), None, "nothing was published");
    assert_eq!(folder(&bench), [SUMMARIES_DIR], "the draft is gone");
    assert!(
        bench.host.memories.is_waiting(),
        "for the next quiet stretch"
    );
    let sessions = bench.db.memories().consolidation_agent_sessions().await;
    assert!(sessions.unwrap().is_empty(), "the agent's session is gone");

    gate.release();
    idle(Duration::from_millis(50));
    turn(&mut bench, &session, "and done").await;
    until("the summary is published", async || {
        summary_on_disk(&bench).is_some()
    })
    .await;
    pass_over(&bench).await;
    assert_eq!(
        bench.host.memories.consolidations(),
        [Consolidation::Stopped, Consolidation::Consolidated]
    );
    assert_eq!(summary_on_disk(&bench).unwrap(), valid_summary("Finished."));
    assert_eq!(job(&bench).await, Some(("done".to_string(), None)));
    settled(&bench, &session).await;
}

/// What the agent's request carries once its draft is written: the
/// `Write` tool's answer.
const DRAFT_WRITTEN: &str = "write-draft";

/// With `generate_memories` off nothing is consolidated, on demand or by
/// a turn, and nothing is made on disk, even with summaries stored from
/// when it was on. A `koda exec` run consolidates nothing either way.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_consolidated_while_memories_are_off_or_from_koda_exec() {
    let mut bench = Bench::new().await;
    let server = model(Vec::new(), consolidates("Unused.")).await;
    remembered(&bench, "one", "-7 hours", "Did one.", "one").await;
    let before = files_under(&bench.root);

    let mut off = remote(&server);
    off.memories.generate_memories = false;
    let outcome = bench.host.consolidate_memories_now(&off).await;
    assert_eq!(outcome, Consolidation::Off);
    let session = bench.open_at("openai", &server.url(), &bench.root).await;
    turn(&mut bench, &session, "hello").await;
    settled(&bench, &session).await;
    assert!(bench.host.memories.consolidations().is_empty());

    // On, and a script's run: no pass, so no consolidation.
    memories_on(&bench, "");
    let params = koda_protocol::session::SessionStartParams {
        model_provider: Some("openai".to_string()),
        base_url: Some(server.url()),
        model: Some("test-model".to_string()),
        cwd: Some(bench.root.display().to_string()),
        ..Default::default()
    };
    let exec = from(koda_state::session_store::source::EXEC);
    let started = bench.host.start_session(None, params, exec).await;
    let exec = started.unwrap().session.id;
    turn(&mut bench, &exec, "hello").await;
    settled(&bench, &exec).await;
    assert!(bench.host.memories.consolidations().is_empty());

    assert!(agent_requests(&server).await.is_empty());
    assert_eq!(job(&bench).await, Some(("pending".to_string(), None)));
    let after: Vec<String> = files_under(&bench.root)
        .into_iter()
        .filter(|name| name != "config.toml")
        .collect();
    assert_eq!(after, before, "nothing new on disk");
    assert!(!memory_root(&bench.root).exists());
    assert!(!WorkspaceLock::path(&memory_root(&bench.root)).exists());
}

/// The agent runs on `[memories] consolidation_model` when one is set,
/// and on the model of the session that started the pass when none is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agent_runs_on_the_consolidation_model() {
    let bench = Bench::new().await;
    let mut script = consolidates("First.");
    script.extend(consolidates("Second."));
    let server = model(Vec::new(), script).await;
    let mut config = remote(&server);
    remembered(&bench, "one", "-7 hours", "Did one.", "one").await;

    let outcome = bench.host.consolidate_memories_now(&config).await;
    assert_eq!(outcome, Consolidation::Consolidated);
    remembered(&bench, "two", "-8 hours", "Did two.", "two").await;
    config.memories.consolidation_model = Some("small-model".to_string());
    let outcome = bench.host.consolidate_memories_now(&config).await;
    assert_eq!(outcome, Consolidation::Consolidated);

    let models: Vec<String> = agent_requests(&server)
        .await
        .iter()
        .map(|request| request["model"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(models[..3], ["test-model", "test-model", "test-model"]);
    assert_eq!(models[3..], ["small-model", "small-model", "small-model"]);
}

/// Nobody attends the agent, so its sink answers what a turn would ask a
/// person: a write, which the registry has already held to the draft, is
/// approved (the memory folder is under Koda's own folder, where every
/// write asks); anything else is refused; a question gets no answer; and
/// a turn at its limit of model calls stops.
#[tokio::test]
async fn the_agents_sink_answers_for_nobody() {
    let (commands, mut inbox) = mpsc::channel(8);
    let sink = AgentSink::new(commands);
    assert!(!sink.can_ask());
    let approval = |id: &str, tool: &str| EngineEvent::ApprovalRequest {
        id: id.to_string(),
        tool_call_id: "call".to_string(),
        tool_name: tool.to_string(),
        detail: String::new(),
        command: None,
        preview: None,
        effect: koda_core::tools::ToolEffect::LocalMutation,
        allow_for_session: false,
    };
    for (tool, approved) in [("Write", true), ("Edit", true), ("Bash", false)] {
        sink.emit(approval(tool, tool));
        let Some(EngineCommand::ApprovalResponse { id, decision }) = inbox.recv().await else {
            panic!("an approval's answer for {tool}");
        };
        assert_eq!(id, tool);
        assert_eq!(decision == ApprovalDecision::Approve, approved, "{tool}");
        assert!(approved || decision == ApprovalDecision::Reject, "{tool}");
    }
    sink.emit(EngineEvent::LoopCapReached {
        id: "cap".to_string(),
        cap: MAX_AGENT_ITERATIONS,
        recent_tools: Vec::new(),
    });
    let Some(EngineCommand::LoopDecision { id, action }) = inbox.recv().await else {
        panic!("a loop decision");
    };
    assert_eq!((id.as_str(), action), ("cap", LoopContinuation::Stop));

    assert_eq!(sink.ended().0, None);
    sink.emit(EngineEvent::TurnEnd {
        turn_id: "t".to_string(),
        reason: TurnEndReason::Complete,
    });
    assert_eq!(sink.ended().0, Some(TurnEndReason::Complete));
}
