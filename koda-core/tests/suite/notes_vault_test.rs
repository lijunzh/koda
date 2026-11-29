//! The user's notes vault (`notes_vault`) through a real session: an edit
//! there asks, a yes "for this session" covers every later edit in it (its
//! `.git` aside) and lets sandboxed commands write there too, as Codex's
//! `grant_root` adds a writable root; a new session starts with nothing
//! allowed.
//!
//! The vault lives under Cargo's target folder, not a temp directory, since
//! the sandbox lets every command write in `/tmp` and `$TMPDIR` anyway.

use koda_core::engine::{ApprovalDecision, EngineCommand, EngineEvent, EngineSink};
use koda_core::providers::LlmProvider;
use koda_core::session::KodaSession;
use koda_core::tools::{ToolCatalog, ToolRegistry};
use koda_core::trust::TrustMode;
use koda_test_utils::Env;
use koda_test_utils::TestSink;
use koda_test_utils::{MockProvider, MockResponse};
use serde_json::json;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(20);

/// What a prompt showed: the tool, whether `s` was offered, and the folder
/// it would cover.
type Prompt = (String, bool, Option<PathBuf>);

/// A user who answers each prompt with the next scripted decision.
struct User {
    events: TestSink,
    cmd_tx: mpsc::Sender<EngineCommand>,
    answers: Mutex<VecDeque<ApprovalDecision>>,
    prompts: Mutex<Vec<Prompt>>,
}

impl EngineSink for User {
    fn emit(&self, event: EngineEvent) {
        if let EngineEvent::ApprovalRequest {
            id,
            tool_name,
            detail,
            allow_for_session,
            grant_root,
            ..
        } = &event
        {
            self.prompts.lock().unwrap().push((
                tool_name.clone(),
                *allow_for_session,
                grant_root.clone(),
            ));
            let decision = self
                .answers
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| panic!("unexpected prompt: {tool_name} {detail}"));
            self.cmd_tx
                .try_send(EngineCommand::ApprovalResponse {
                    id: id.clone(),
                    decision,
                })
                .unwrap();
        }
        self.events.emit(event);
    }
}

async fn session(env: &Env, responses: Vec<MockResponse>) -> KodaSession {
    let agent = Arc::new(koda_core::agent::KodaAgent {
        project_root: env.root.clone(),
        tools: ToolRegistry::new(env.root.clone(), env.config.max_context_tokens),
        tool_defs: ToolCatalog::new().get_definitions(&[], &[]),
        system_prompt: "You are a test assistant.".to_string(),
        prompt_model: String::new(),
        semantic_memory: Default::default(),
        interactive: false,
    });
    let mut session = KodaSession::new(
        env.session_id.clone(),
        agent,
        env.db.clone(),
        &env.config,
        TrustMode::Auto,
    )
    .await;
    session.provider = Box::new(MockProvider::new(responses)) as Box<dyn LlmProvider>;
    session
}

/// Run one turn, answering prompts from `answers`; the prompts it showed.
async fn run(env: &Env, session: &mut KodaSession, answers: Vec<ApprovalDecision>) -> Vec<Prompt> {
    env.insert_user_message("go").await;
    let (cmd_tx, mut cmd_rx) = mpsc::channel(8);
    let user = User {
        events: TestSink::new(),
        cmd_tx,
        answers: Mutex::new(answers.into()),
        prompts: Mutex::new(Vec::new()),
    };
    tokio::time::timeout(
        WAIT,
        session.run_turn(&env.config, None, &user, &mut cmd_rx, None),
    )
    .await
    .expect("the turn did not end")
    .unwrap();
    let prompts = user.prompts.into_inner().unwrap();
    assert!(
        user.answers.lock().unwrap().is_empty(),
        "the turn asked fewer times than scripted: {prompts:?}"
    );
    prompts
}

fn write(path: &Path) -> MockResponse {
    MockResponse::tool_call("Write", json!({"file_path": path, "content": "note\n"}))
}

fn bash(command: String) -> MockResponse {
    MockResponse::tool_call("Bash", json!({ "command": command }))
}

/// A command writing `path` inside the sandbox.
fn bash_write(path: &Path) -> MockResponse {
    bash(format!("printf x > '{}'", path.display()))
}

fn done() -> MockResponse {
    MockResponse::Text("done".into())
}

/// A vault outside the project and the temp directories, with a `.git`.
fn vault() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let vault = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(vault.join(".git/hooks")).unwrap();
    (dir, vault)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_yes_covers_the_vault_for_edits_and_commands() {
    if !koda_core::sandbox::is_available() {
        koda_sandbox::skip_test("needs the kernel sandbox");
        return;
    }
    let (_dir, vault) = vault();
    let mut env = Env::new().await;
    env.config.notes_vault = Some(vault.clone());
    let mut session = session(
        &env,
        vec![
            // Before the grant a command can't write there, and doesn't ask.
            bash_write(&vault.join("early.md")),
            // An edit asks; "this session" covers the vault.
            write(&vault.join("a.md")),
            // Another file in it doesn't ask again.
            write(&vault.join("daily/b.md")),
            // Its `.git` still asks.
            write(&vault.join(".git/hooks/pre-commit")),
            // Commands may now write in the vault, but not its `.git`.
            bash_write(&vault.join("c.md")),
            bash_write(&vault.join(".git/d")),
            done(),
        ],
    )
    .await;
    use ApprovalDecision::{ApproveForSession, Reject};
    let prompts = run(&env, &mut session, vec![ApproveForSession, Reject]).await;

    assert_eq!(
        prompts,
        [
            ("Write".to_string(), true, Some(vault.clone())),
            ("Write".to_string(), false, None),
        ],
        "the vault edit offers the vault; its .git asks every time"
    );
    for (file, there) in [
        ("early.md", false),
        ("a.md", true),
        ("daily/b.md", true),
        (".git/hooks/pre-commit", false),
        ("c.md", true),
        (".git/d", false),
    ] {
        assert_eq!(vault.join(file).exists(), there, "{file}");
    }

    // A new session starts with nothing allowed: its command can't write
    // there, and its edit asks again.
    let mut next = self::session(
        &env,
        vec![
            bash_write(&vault.join("e.md")),
            write(&vault.join("f.md")),
            done(),
        ],
    )
    .await;
    let prompts = run(&env, &mut next, vec![Reject]).await;
    assert_eq!(
        prompts,
        [("Write".to_string(), true, Some(vault.clone()))],
        "a new session should ask again"
    );
    assert!(!vault.join("e.md").exists(), "another session's command");
    assert!(!vault.join("f.md").exists(), "refused");
}

/// A one-time yes writes that file only: the next edit in the vault asks
/// again, and commands still can't write there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_one_time_yes_covers_only_that_edit() {
    let (_dir, vault) = vault();
    let mut env = Env::new().await;
    env.config.notes_vault = Some(vault.clone());
    let mut session = session(
        &env,
        vec![
            write(&vault.join("a.md")),
            write(&vault.join("b.md")),
            done(),
        ],
    )
    .await;
    use ApprovalDecision::{Approve, Reject};
    let prompts = run(&env, &mut session, vec![Approve, Reject]).await;
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(vault.join("a.md").exists());
    assert!(!vault.join("b.md").exists());
}

/// Without a vault set, the same edit is outside the project: refused
/// before anyone is asked, as any edit there is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_vault_the_folder_is_just_outside_the_project() {
    let (_dir, vault) = vault();
    let env = Env::new().await;
    let mut session = session(&env, vec![write(&vault.join("a.md")), done()]).await;
    let prompts = run(&env, &mut session, vec![]).await;
    assert_eq!(prompts, []);
    assert!(!vault.join("a.md").exists());
}
