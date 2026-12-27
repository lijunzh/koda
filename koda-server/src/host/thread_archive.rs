//! The other threads, as one thread's model may see them: what the host
//! gives each thread's tools for `SearchThreads` and `ReadThread`
//! ([`koda_core::tools::thread_archive`]).
//!
//! The model's search is `thread/search`'s scan ([`Host::scan_threads`])
//! and its read is `thread/read`'s turns through the same text
//! ([`crate::thread_text`]); what differs is who is asking. A client is
//! the user and sees every thread. A model sees the threads a person started
//! ([`a_persons`]) that its project may read ([`Reach`]), and those two are the
//! one place that rule is written.

use std::collections::HashMap;
use std::sync::Weak;

use koda_core::closed_folders::FolderRules;
use koda_core::tools::thread_archive::{
    ArchivedRow, ArchivedThread, ArchivedTurn, MatchTier, Speaker, ThreadArchive, ThreadHit,
    ThreadHits, ThreadRead, ThreadReading, ThreadSearch,
};
use koda_protocol::thread::{ThreadSearchMatch, ThreadSourceKind};
use koda_state::thread_store::{ThreadInfo, ThreadListQuery, ThreadStore, source};

use super::folder_access::may_be_read;
use super::{
    ErrorObject, Host, Listing, MAX_SEARCH_TERM, SEARCH_SCAN_PAGE, ThreadSortKey, history_error,
    internal,
};
use crate::thread_search::Found;
use crate::thread_text::{Row, RowKind};

/// How far up a chain of forks a search looks for where a fork's text came
/// from. A fork's source is always an older thread, so a chain ends; this
/// bounds one a damaged store might not end.
const MAX_FORK_DEPTH: usize = 32;

/// How many threads a shortened id is matched against.
const MAX_ID_MATCHES: i64 = 16;

/// Which projects' threads one thread's model may read: its own project's, and
/// those the user opened to the others. As they are now: a call reads it anew,
/// so a project that is closed, or a thread moved to one, is closed at once.
pub(super) struct Reach {
    /// The project of the thread asking.
    own: Option<String>,
    /// The names of the other projects that are closed, by id.
    closed: HashMap<String, String>,
    /// The folders that are closed to it.
    folders: FolderRules,
}

impl Reach {
    /// The project that keeps `stored` from being read, by name. None for a
    /// thread without a project, which every thread may read.
    fn closed_by(&self, stored: &ThreadInfo) -> Option<&str> {
        self.closed_project(stored.project_id.as_deref())
    }

    /// Whether there is a project it can't read.
    pub(super) fn closes_any(&self) -> bool {
        self.closed.keys().any(|id| self.own.as_ref() != Some(id))
    }

    /// Whether folders are closed to it.
    pub(super) fn folders_closed(&self) -> bool {
        self.folders.closes_any()
    }

    /// Whether `stored` could read something that is closed to the thread asking,
    /// and may hold it.
    pub(super) fn knows_more(&self, stored: &ThreadInfo) -> bool {
        !may_be_read(stored, &self.folders)
    }

    /// `project`'s name, if it is another one and closed.
    pub(super) fn closed_project(&self, project: Option<&str>) -> Option<&str> {
        let project = project.filter(|project| self.own.as_deref() != Some(project))?;
        self.closed.get(project).map(String::as_str)
    }
}

/// Whether `stored` is a thread that a person started, and not `caller`: the
/// kind its model may see. Not a sub-agent's thread or a `koda exec` run, whose
/// words are their parent's or a script's, nor an ephemeral one, which its
/// client deletes.
pub(super) fn a_persons(caller: &str, stored: &ThreadInfo) -> bool {
    stored.id != caller
        && !stored.ephemeral
        && stored.parent_thread_id.is_none()
        && !matches!(
            stored.source.as_deref(),
            Some(source::EXEC | source::SUB_AGENT)
        )
}

/// Whose search a scan is: a thread's model's.
pub(super) struct Viewer<'a> {
    /// The thread searching.
    caller: &'a str,
    /// The projects it may read.
    reach: Reach,
    /// Whether its search takes in archived threads.
    include_archived: bool,
}

impl Viewer<'_> {
    /// Whether the search reports `stored` when it says the term.
    pub(super) fn covers(&self, stored: &ThreadInfo) -> bool {
        a_persons(self.caller, stored)
            && self.reach.closed_by(stored).is_none()
            && !self.reach.knows_more(stored)
            && (self.include_archived || stored.archived_unix.is_none())
    }
}

/// [`ThreadArchive`] for one thread: the host, asked as that thread.
pub(super) struct HostArchive {
    host: Weak<Host>,
    /// The thread whose tools hold this.
    caller: String,
}

impl HostArchive {
    pub(super) fn new(host: Weak<Host>, caller: String) -> Self {
        Self { host, caller }
    }

    fn host(&self) -> anyhow::Result<std::sync::Arc<Host>> {
        self.host
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("Koda is shutting down."))
    }
}

#[async_trait::async_trait]
impl ThreadArchive for HostArchive {
    async fn search(&self, search: &ThreadSearch) -> anyhow::Result<ThreadHits> {
        self.host()?.search_for(&self.caller, search).await
    }

    async fn read(&self, read: &ThreadRead) -> anyhow::Result<ThreadReading> {
        self.host()?.read_for(&self.caller, read).await
    }
}

/// A host's failure, as a tool's result words it.
fn told(error: ErrorObject) -> anyhow::Error {
    anyhow::anyhow!(error.message)
}

fn archived(stored: &ThreadInfo) -> ArchivedThread {
    ArchivedThread {
        id: stored.id.clone(),
        title: stored.title.clone().or_else(|| stored.preview.clone()),
        folder: stored.project_root.clone(),
        last_active_unix: stored.updated_unix,
        archived: stored.archived_unix.is_some(),
    }
}

fn speaker(matched: ThreadSearchMatch) -> Speaker {
    match matched {
        ThreadSearchMatch::User => Speaker::User,
        ThreadSearchMatch::Assistant => Speaker::Assistant,
        ThreadSearchMatch::ToolCall => Speaker::ToolCall,
        ThreadSearchMatch::ToolOutput => Speaker::ToolOutput,
    }
}

impl Host {
    /// What thread `caller`'s model may read.
    pub(super) async fn reach_of(&self, caller: &str) -> anyhow::Result<Reach> {
        let caller = self.context.db.get_thread(caller).await;
        let caller = caller.map_err(|e| anyhow::anyhow!("Couldn't read the thread: {e:#}"))?;
        self.reach_from(caller.and_then(|caller| caller.project_id))
            .await
    }

    /// What the models of `project`'s threads may read, or of those in none.
    pub(super) async fn reach_from(&self, project: Option<String>) -> anyhow::Result<Reach> {
        let projects = self.context.db.list_projects().await;
        let projects =
            projects.map_err(|e| anyhow::anyhow!("Couldn't read the projects: {e:#}"))?;
        Ok(Reach {
            folders: self.folder_rules_in(project.as_deref()).await?,
            own: project,
            closed: projects
                .into_iter()
                .filter(|project| !project.project.open_to_others)
                .map(|project| (project.id, project.project.name))
                .collect(),
        })
    }

    /// `SearchThreads` from thread `caller`: the threads its model may
    /// see that say the query, in every folder but not in another project that
    /// is closed ([`Reach`]), the most recently active first, each with its first match; or, when none says it as written,
    /// those that match it more loosely, and how
    /// ([`crate::thread_search`]). Archived threads come with the others
    /// when asked for, not in place of them, as Claude Code's
    /// `search_session_transcripts` takes `include_archived`.
    async fn search_for(&self, caller: &str, search: &ThreadSearch) -> anyhow::Result<ThreadHits> {
        let term = search.query.trim();
        anyhow::ensure!(!term.is_empty(), "The query is empty.");
        anyhow::ensure!(
            term.chars().count() <= MAX_SEARCH_TERM,
            "The query is longer than {MAX_SEARCH_TERM} characters; search for a part of it."
        );
        let viewer = Viewer {
            caller,
            reach: self.reach_of(caller).await?,
            include_archived: search.include_archived,
        };
        // What the other open threads have said so far is searched too.
        // Not the caller's: it isn't searched, and it is in a turn.
        self.store_open_threads(Some(caller)).await;

        // The store lists archived threads apart from the others.
        let mut listings = Vec::new();
        for archived in [false, true] {
            if archived && !search.include_archived {
                break;
            }
            listings.push(ThreadListQuery {
                limit: SEARCH_SCAN_PAGE,
                ..self
                    .listing_query(Listing {
                        method: "SearchThreads",
                        cwd: None,
                        // What the user started, and what their jobs did.
                        source_kinds: Some(&[
                            ThreadSourceKind::Cli,
                            ThreadSourceKind::AppServer,
                            ThreadSourceKind::Unknown,
                            ThreadSourceKind::Scheduled,
                        ]),
                        archived: Some(archived),
                        sort_key: Some(ThreadSortKey::UpdatedAt),
                        sort_direction: None,
                        cursor: None,
                    })
                    .map_err(told)?
            });
        }
        let query = crate::thread_search::Query::new(term);
        let (tier, scanned) = self
            .search_by_tier(
                listings,
                &query,
                search.include_tool_output,
                search.limit,
                Some(&viewer),
            )
            .await
            .map_err(told)?;
        let mut more = scanned.more;
        let mut found = self.without_copies(scanned.found).await;
        found.sort_by_key(|(stored, _)| std::cmp::Reverse((stored.updated_unix, stored.sequence)));
        more |= found.len() > search.limit;
        found.truncate(search.limit);
        Ok(ThreadHits {
            hits: found
                .into_iter()
                .map(|(stored, found)| ThreadHit {
                    thread: archived(&stored),
                    speaker: speaker(found.matched),
                    snippet: found.snippet,
                    turn_id: found.turn_id,
                })
                .collect(),
            more,
            tier,
            projects_closed: viewer.reach.closes_any(),
            folders_closed: viewer.reach.folders_closed(),
            words: match tier {
                MatchTier::Exact | MatchTier::Separators => Vec::new(),
                MatchTier::Words | MatchTier::Scattered => query.words().to_vec(),
            },
        })
    }

    /// How many of `rows`, the first of fork `stored`'s, were copied from
    /// a thread the search reports itself or from the caller: text said
    /// there, not in the fork, so the fork's match is looked for after
    /// them. None for a thread that isn't a fork.
    ///
    /// A fork starts as a copy of its source's turns, so the rows the two
    /// begin with alike are the copied ones. They are compared as text,
    /// not by id: a fork of a thread stored before turns were recorded
    /// has its turns rebuilt under ids of its own. The source is the
    /// nearest thread up the chain of forks that the search covers; one
    /// it doesn't cover (deleted, archived and not asked for) leaves the
    /// text to the fork.
    pub(super) async fn copied_rows(
        &self,
        viewer: &Viewer<'_>,
        stored: &ThreadInfo,
        rows: &[Row<'_>],
    ) -> Result<usize, ErrorObject> {
        let db = &self.context.db;
        let mut source = stored.forked_from_id.clone();
        for _ in 0..MAX_FORK_DEPTH {
            let Some(id) = source else { break };
            let read = db.get_thread(&id).await;
            let Some(ancestor) =
                read.map_err(|e| internal(format!("couldn't read the thread: {e:#}")))?
            else {
                break;
            };
            if ancestor.id == viewer.caller || viewer.covers(&ancestor) {
                let turns = crate::history::turns(db, &ancestor.id, false)
                    .await
                    .map_err(history_error)?;
                let theirs = crate::thread_text::rows(&turns);
                return Ok(rows
                    .iter()
                    .zip(&theirs)
                    .take_while(|(ours, theirs)| {
                        ours.kind == theirs.kind && ours.text == theirs.text
                    })
                    .count());
            }
            source = ancestor.forked_from_id;
        }
        Ok(0)
    }

    /// `found` without a second hit for one text. Forks whose common source
    /// the search doesn't cover each hold its text as their own
    /// ([`Self::copied_rows`]): where two threads of one family of forks
    /// match on the same words from the same speaker, the older thread
    /// keeps the hit.
    async fn without_copies(&self, found: Vec<(ThreadInfo, Found)>) -> Vec<(ThreadInfo, Found)> {
        let mut kept: Vec<(String, ThreadInfo, Found)> = Vec::with_capacity(found.len());
        for (stored, hit) in found {
            let family = self.fork_root(&stored).await;
            let same = kept.iter_mut().find(|(root, _, other)| {
                *root == family && other.matched == hit.matched && other.snippet == hit.snippet
            });
            match same {
                Some(same) => {
                    let older = |s: &ThreadInfo| (s.created_unix, s.sequence);
                    if older(&stored) < older(&same.1) {
                        *same = (family, stored, hit);
                    }
                }
                None => kept.push((family, stored, hit)),
            }
        }
        kept.into_iter()
            .map(|(_, stored, hit)| (stored, hit))
            .collect()
    }

    /// The thread a chain of forks began with, by id, whether or not it
    /// is still stored; `stored` itself when it isn't a fork.
    async fn fork_root(&self, stored: &ThreadInfo) -> String {
        let mut root = stored.id.clone();
        let mut source = stored.forked_from_id.clone();
        for _ in 0..MAX_FORK_DEPTH {
            let Some(id) = source else { break };
            let read = self.context.db.get_thread(&id).await;
            source = read.ok().flatten().and_then(|s| s.forked_from_id);
            root = id;
        }
        root
    }

    /// `ReadThread` from thread `caller`: the turn asked for and the
    /// turns after it, or the thread's latest, as rows of text. An
    /// archived thread reads like any other; the threads a search leaves
    /// out are refused, in words that say what to do.
    async fn read_for(&self, caller: &str, read: &ThreadRead) -> anyhow::Result<ThreadReading> {
        let stored = self.thread_named(caller, &read.thread_id).await?;
        let id = &stored.id;
        anyhow::ensure!(
            id != caller,
            "Thread {id} is this thread. RecallContext reads its earlier turns."
        );
        anyhow::ensure!(
            a_persons(caller, &stored),
            "Thread {id} is a sub-agent's, a `koda exec` run's or a temporary one, which \
             ReadThread doesn't read."
        );
        let reach = self.reach_of(caller).await?;
        if let Some(project) = reach.closed_by(&stored) {
            anyhow::bail!(
                "Thread {id} is in the project {project:?}, which threads outside it can't read. \
                 Only the user can open it, in that project's settings."
            );
        }
        anyhow::ensure!(
            !reach.knows_more(&stored),
            "Thread {id} could read folders that are closed to this one, and may quote them, so it \
             can't be read from here. Only the user can open them, by `[folder_access]` in \
             Koda's config.toml."
        );
        let turns = self.thread_turns(id).await.map_err(told)?;
        let start = match &read.turn_id {
            Some(turn_id) => turns
                .iter()
                .position(|turn| turn.id == *turn_id)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Thread {id} has no turn {turn_id:?}. Leave turn_id out to read its \
                         latest turns."
                    )
                })?,
            None => turns.len().saturating_sub(read.turn_limit),
        };
        let end = (start + read.turn_limit).min(turns.len());
        Ok(ThreadReading {
            thread: archived(&stored),
            turns: turns[start..end]
                .iter()
                .map(|turn| ArchivedTurn {
                    id: turn.id.clone(),
                    rows: crate::thread_text::rows(std::slice::from_ref(turn))
                        .into_iter()
                        .filter(|row| read.include_outputs || row.kind != RowKind::ToolOutput)
                        .map(|row| ArchivedRow {
                            speaker: match row.kind {
                                RowKind::User => Speaker::User,
                                RowKind::Assistant => Speaker::Assistant,
                                RowKind::ToolCall => Speaker::ToolCall,
                                RowKind::ToolOutput => Speaker::ToolOutput,
                            },
                            item_id: row.item_id.to_string(),
                            text: row.text.into_owned(),
                        })
                        .collect(),
                })
                .collect(),
            first_turn: start + 1,
            total_turns: turns.len(),
            previous_turn_id: start.checked_sub(1).map(|before| turns[before].id.clone()),
            next_turn_id: turns.get(end).map(|turn| turn.id.clone()),
        })
    }

    /// The stored thread `typed` names: by its full id, or by the start
    /// of it when that starts the id of just one thread `caller` may see,
    /// as `koda resume` takes a shortened id.
    async fn thread_named(&self, caller: &str, typed: &str) -> anyhow::Result<ThreadInfo> {
        let db = &self.context.db;
        let failed = |e: anyhow::Error| anyhow::anyhow!("Couldn't read the threads: {e:#}");
        if let Some(stored) = db.get_thread(typed).await.map_err(failed)? {
            return Ok(stored);
        }
        let mut starting: Vec<ThreadInfo> = db
            .threads_with_id_prefix(typed, MAX_ID_MATCHES)
            .await
            .map_err(failed)?
            .into_iter()
            .filter(|stored| a_persons(caller, stored))
            .collect();
        match starting.len() {
            1 => Ok(starting.remove(0)),
            0 => anyhow::bail!(
                "No thread has the id {typed:?}. SearchThreads gives the ids of the threads \
                 that mention a term."
            ),
            _ => anyhow::bail!(
                "{typed:?} starts the id of more than one thread; give more of the id."
            ),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::host::HostArgs;
    use koda_core::config::{KodaConfig, ProviderType};
    use koda_core::tools::ToolResult;
    use koda_protocol::thread::ThreadStartParams;
    use koda_state::db::Database;
    use koda_state::thread_store::{ITEM_KIND, ThreadOrigin, TurnRecord};
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use std::sync::Arc;
    use tokio::sync::mpsc;

    /// A host on a scratch database, with one thread open: the caller.
    /// The host's other tests use it too.
    pub(crate) struct Bench {
        pub(crate) host: Arc<Host>,
        pub(crate) db: Database,
        pub(crate) root: PathBuf,
        pub(crate) caller: String,
        /// What the host tells its clients.
        pub(crate) events: mpsc::UnboundedReceiver<crate::events::Outgoing>,
        /// Kept while the host runs: its folder, and the other end of its
        /// channel.
        _dir: tempfile::TempDir,
        _ended: mpsc::UnboundedReceiver<(String, Option<String>)>,
    }

    impl Bench {
        pub(crate) async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let db = Database::init(&root).await.unwrap();
            let (events, received) = mpsc::unbounded_channel();
            let (ended, ended_rx) = mpsc::unbounded_channel();
            let host = Host::new(
                HostArgs {
                    config: KodaConfig::default_for_testing(ProviderType::LMStudio),
                    config_file: koda_config::ConfigFile::in_dir(&root),
                    config_warnings: Vec::new(),
                    project_root: root.clone(),
                    db: db.clone(),
                    jobs: None,
                    sandbox: koda_protocol::state::SandboxState {
                        backend: "seatbelt".to_string(),
                        available: true,
                        reason: None,
                        setup_hint: None,
                    },
                    events,
                },
                ended,
            );
            // The terminal UI, so a thread a request starts is a person's.
            host.initialize(koda_protocol::initialize::ClientInfo {
                name: "koda-tui".to_string(),
                version: "0".to_string(),
                title: None,
            })
            .unwrap();
            let started = host
                .start_thread(None, ThreadStartParams::default(), cli())
                .await
                .unwrap();
            Self {
                host,
                db,
                root,
                caller: started.thread.id,
                events: received,
                _dir: dir,
                _ended: ended_rx,
            }
        }

        /// Open a thread on `provider` at `endpoint` in `folder` and
        /// return its id: a scripted model server's address, for a
        /// thread that takes turns.
        pub(crate) async fn open_at(
            &self,
            provider: &str,
            endpoint: &str,
            folder: &std::path::Path,
        ) -> String {
            let params = ThreadStartParams {
                model_provider: Some(provider.to_string()),
                base_url: Some(endpoint.to_string()),
                model: Some("test-model".to_string()),
                cwd: Some(folder.display().to_string()),
                ..Default::default()
            };
            let started = self.host.start_thread(None, params, cli()).await;
            started.unwrap().thread.id
        }

        /// A client's request, decoded and answered as the host answers
        /// any.
        pub(crate) async fn request(&self, method: &str, params: Value) -> crate::host::Answer {
            let (reply, answer) = tokio::sync::oneshot::channel();
            let request = koda_protocol::rpc::Request::new(
                koda_protocol::rpc::RequestId::Integer(1),
                method,
                Some(params),
            );
            self.host.handle(request, reply, None).await;
            answer.await.expect("the host answers")
        }

        /// A stored thread from `origin` whose turns are `turns`: each a
        /// turn id and its items.
        pub(crate) async fn thread(
            &self,
            origin: ThreadOrigin,
            turns: &[(&str, Vec<Value>)],
        ) -> String {
            let id = self
                .db
                .create_thread_from("default", &self.root, &origin)
                .await
                .unwrap();
            self.say(&id, turns).await;
            id
        }

        /// Add `turns` to thread `id`.
        pub(crate) async fn say(&self, id: &str, turns: &[(&str, Vec<Value>)]) {
            let records: Vec<TurnRecord> = turns
                .iter()
                .flat_map(|(turn_id, items)| {
                    items.iter().map(|item| TurnRecord {
                        turn_id: turn_id.to_string(),
                        kind: ITEM_KIND.into(),
                        payload: item.to_string(),
                    })
                })
                .collect();
            self.db.append_turn_records(id, &records).await.unwrap();
        }

        /// What the caller's model gets from a call of `tool`.
        pub(crate) async fn call(&self, tool: &str, args: Value) -> ToolResult {
            let agent = self.host.agent(&self.caller).unwrap();
            agent
                .tools
                .execute(tool, &args.to_string(), None, None)
                .await
        }

        /// The ids of the threads a search from the caller returns, in
        /// order.
        pub(crate) async fn found(&self, args: Value) -> Vec<String> {
            let result = self.call("SearchThreads", args).await;
            assert!(result.success, "{}", result.output);
            result
                .output
                .lines()
                .filter_map(|line| line.strip_prefix("thread_id: "))
                .map(|rest| rest.split_whitespace().next().unwrap().to_string())
                .collect()
        }
    }

    pub(crate) fn cli() -> ThreadOrigin {
        ThreadOrigin {
            source: Some(source::CLI.to_string()),
            ..Default::default()
        }
    }

    pub(crate) fn user(id: &str, text: &str) -> Value {
        json!({
            "type": "userMessage", "id": id, "clientUserMessageIds": [],
            "content": [{"type": "text", "text": text}],
        })
    }

    pub(crate) fn says(id: &str, text: &str) -> Value {
        json!({"type": "agentMessage", "id": id, "text": text})
    }

    fn ran(id: &str, command: &str, output: &str) -> Value {
        json!({
            "type": "toolCall", "id": id, "tool": "Bash",
            "arguments": {"command": command}, "status": "completed", "output": output,
        })
    }

    /// A search from one thread finds what another said, as external
    /// content with the thread, who said it and the turn to read; never
    /// the searching thread, whatever it holds.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_finds_what_another_thread_said_and_never_its_own() {
        let bench = Bench::new().await;
        bench
            .say(&bench.caller, &[("t0", vec![user("u0", "find the okapi")])])
            .await;
        let other = bench
            .thread(
                cli(),
                &[
                    ("t1", vec![user("u1", "hello"), says("m1", "Hi.")]),
                    ("t2", vec![says("m2", "An okapi, at last.")]),
                ],
            )
            .await;
        bench
            .db
            .set_thread_title(&other, "Okapi hunt")
            .await
            .unwrap();

        let result = bench.call("SearchThreads", json!({"query": "OKAPI"})).await;
        assert!(result.success, "{}", result.output);
        let output = &result.output;
        assert!(
            output.starts_with(koda_core::untrusted::NOTE)
                && output.contains("<<<EXTERNAL_CONTENT id=")
                && output.contains("source=\"SearchThreads\">>>\n1 other thread mentions"),
            "{output}"
        );
        assert!(
            output.contains(&format!(
                "\nthread_id: {other}  turn_id: t2\n\"Okapi hunt\" in {}, last active ",
                bench.root.display()
            )),
            "{output}"
        );
        assert!(
            output.contains("\nassistant: An okapi, at last.\n"),
            "{output}"
        );
        assert!(!output.contains(&bench.caller), "{output}");
    }

    /// Archived threads are searched only when asked for, and then with
    /// the others. The threads of sub-agents and of `koda exec`, and
    /// ephemeral ones, never are.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_covers_the_threads_a_person_started() {
        let bench = Bench::new().await;
        let okapi = [("t1", vec![says("m1", "An okapi, at last.")])];
        let kept = bench.thread(cli(), &okapi).await;
        let from_an_app = ThreadOrigin {
            source: Some(source::APP_SERVER.to_string()),
            ..Default::default()
        };
        let put_away = bench.thread(from_an_app, &okapi).await;
        bench.db.archive_thread(&put_away).await.unwrap();
        for hidden in [
            ThreadOrigin {
                source: Some(source::SUB_AGENT.to_string()),
                parent_thread_id: Some(kept.clone()),
                ..Default::default()
            },
            ThreadOrigin {
                source: Some(source::EXEC.to_string()),
                ..Default::default()
            },
            ThreadOrigin {
                ephemeral: true,
                ..cli()
            },
        ] {
            bench.thread(hidden, &okapi).await;
        }

        assert_eq!(
            bench.found(json!({"query": "okapi"})).await,
            [kept.as_str()]
        );
        let with_archived = bench
            .found(json!({"query": "okapi", "include_archived": true}))
            .await;
        assert_eq!(with_archived.len(), 2, "{with_archived:?}");
        assert!(with_archived.contains(&kept) && with_archived.contains(&put_away));
        let output = bench
            .call(
                "SearchThreads",
                json!({"query": "okapi", "include_archived": true}),
            )
            .await
            .output;
        assert_eq!(output.matches(", archived\n").count(), 1, "{output}");
    }

    /// A project's threads are read by its own only, until the user opens it: a
    /// search leaves the others' out and says so, and a read is refused. What is
    /// open or closed holds from the next call on. A thread without a project is
    /// read by all, and reads no closed one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_projects_threads_are_closed_to_the_others() {
        let bench = Bench::new().await;
        let mut projects = Vec::new();
        for name in ["Home", "Work"] {
            let new = koda_state::db::projects::NewProject {
                name: name.into(),
                ..Default::default()
            };
            projects.push(bench.db.create_project(new, 1).await.unwrap().id);
        }
        let okapi = [("t1", vec![says("m1", "An okapi, at last.")])];
        let mut threads = Vec::new();
        for project in [None, Some(&projects[0]), Some(&projects[1])] {
            let origin = ThreadOrigin {
                project_id: project.cloned(),
                ..cli()
            };
            threads.push(bench.thread(origin, &okapi).await);
        }
        let [free, home, work] = &threads[..] else {
            unreachable!()
        };
        let query = json!({"query": "okapi"});
        let open = async |project: &str, open: bool| {
            let params = json!({"projectId": project, "openToOthers": open});
            let answer = bench.request("project/update", params).await.unwrap();
            assert_eq!(answer["project"]["openToOthers"], open);
        };

        for (caller_in, opened, seen) in [
            (None, None, vec![free]),
            (Some(&projects[0]), None, vec![free, home]),
            (Some(&projects[1]), None, vec![free, work]),
            (None, Some(&projects[1]), vec![free, work]),
            (
                Some(&projects[0]),
                Some(&projects[1]),
                vec![free, home, work],
            ),
            // Opening a project lets the others in, not it into them.
            (Some(&projects[1]), Some(&projects[1]), vec![free, work]),
        ] {
            let project = caller_in.map(String::as_str);
            let moved = bench.db.set_thread_project(&bench.caller, project).await;
            moved.unwrap();
            if let Some(project) = opened {
                open(project, true).await;
            }
            let mut found = bench.found(query.clone()).await;
            found.sort();
            let mut expected: Vec<String> = seen.iter().map(|id| id.to_string()).collect();
            expected.sort();
            assert_eq!(found, expected, "from {caller_in:?}, open: {opened:?}");
            for thread in &threads {
                let read = bench.call("ReadThread", json!({"thread_id": thread})).await;
                let output = &read.output;
                assert_eq!(read.success, expected.contains(thread), "{output}");
                assert_eq!(read.success, output.contains("An okapi"), "{output}");
                assert!(
                    read.success || output.contains("which threads outside it can't read"),
                    "{output}"
                );
            }
            if let Some(project) = opened {
                open(project, false).await;
            }
        }

        // One that finds nothing says that there was more to search.
        let said = "Threads in other projects aren't searched";
        let query = json!({"query": "quagga"});
        let nothing = bench.call("SearchThreads", query.clone()).await.output;
        assert!(nothing.contains(said), "{nothing}");
        for project in &projects {
            open(project, true).await;
        }
        let nothing = bench.call("SearchThreads", query).await.output;
        assert!(!nothing.contains(said), "{nothing}");
    }

    /// Tool output is searched only when asked for, and a match there says
    /// so.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_reads_tool_output_only_when_asked() {
        let bench = Bench::new().await;
        let ran_it = bench
            .thread(
                cli(),
                &[("t1", vec![ran("c1", "cargo test", "the okapi test failed")])],
            )
            .await;
        let nothing = bench.call("SearchThreads", json!({"query": "okapi"})).await;
        assert_eq!(
            nothing.output,
            "No other thread mentions \"okapi\". Not searched: archived threads \
             (include_archived), tool output (include_tool_output)."
        );
        let asked = json!({"query": "okapi", "include_tool_output": true});
        assert_eq!(bench.found(asked.clone()).await, [ran_it]);
        let output = bench.call("SearchThreads", asked).await.output;
        assert!(
            output.contains("\ntool output: the okapi test failed\n"),
            "{output}"
        );
    }

    /// The first line of a search's result: how many threads, and how
    /// they match.
    fn heading(output: &str) -> &str {
        let (_, content) = output.split_once(">>>\n").expect("external content");
        content.lines().next().unwrap()
    }

    const READ: &str = " ReadThread with a thread_id and its turn_id reads the conversation there.";
    const UNSEARCHED: &str =
        " Not searched: archived threads (include_archived), tool output (include_tool_output).";

    /// The two searches of the 2026-11-29 eval run, against threads worded
    /// as those were: each found nothing as one literal text, and now finds
    /// its thread and says the match isn't the exact text.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_searches_a_model_made_find_what_was_settled() {
        let bench = Bench::new().await;
        let retries = bench
            .thread(
                cli(),
                &[(
                    "t1",
                    vec![
                        user(
                            "u1",
                            "I talked the retry helper for the uploader through with Dana and \
                             we settled it: three tries, doubling from 200 ms.",
                        ),
                        says("m1", "Noted."),
                    ],
                )],
            )
            .await;
        let duties = bench
            .thread(
                cli(),
                &[(
                    "t1",
                    vec![
                        user("u1", "what did we pick for returns"),
                        says("m1", "The duty code for returns is 7, as we settled it."),
                    ],
                )],
            )
            .await;

        let query = json!({"query": "retry helper uploader"});
        assert_eq!(bench.found(query.clone()).await, [retries.as_str()]);
        let output = bench.call("SearchThreads", query).await.output;
        assert_eq!(
            heading(&output),
            format!(
                "No other thread has the exact text \"retry helper uploader\". 1 has all its \
                 words (retry, helper, uploader) in one message, in any order, newest \
                 first.{READ}"
            )
        );
        assert!(
            output.contains(&format!("\nthread_id: {retries}  turn_id: t1\n"))
                && output.contains(
                    "\nuser: I talked the retry helper for the uploader through with Dana and we \
                 settled it: three tries, doubling from 200 ms.\n"
                ),
            "{output}"
        );

        let query = json!({"query": "duty_code"});
        assert_eq!(bench.found(query.clone()).await, [duties.as_str()]);
        let output = bench.call("SearchThreads", query).await.output;
        assert_eq!(
            heading(&output),
            format!(
                "No other thread has the exact text \"duty_code\". 1 has it with other \
                 separators between its parts (spaces, \"_\" or \"-\"), newest first.{READ}"
            )
        );
        assert!(
            output.contains("\nassistant: The duty code for returns is 7, as we settled it.\n"),
            "{output}"
        );
    }

    /// A search loosens its query only while nothing is found, and the
    /// first tier that finds a thread is the tier of every hit: a thread
    /// that would match by a later tier isn't added to those of an
    /// earlier. In each tier there is one hit a thread, the newest first.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_loosens_only_while_nothing_is_found() {
        let bench = Bench::new().await;
        // Oldest first; each says the words less closely than the one
        // before, and the first says them in two rows as well.
        let written = bench
            .thread(
                cli(),
                &[
                    ("t1", vec![user("u1", "set the duty_code field")]),
                    (
                        "t2",
                        vec![says("m1", "The duty_code is set, the duty code too.")],
                    ),
                ],
            )
            .await;
        let spaced = bench
            .thread(cli(), &[("t1", vec![says("m1", "The Duty  Code is 7.")])])
            .await;
        let unordered = bench
            .thread(
                cli(),
                &[("t1", vec![says("m1", "The code for the duty roster.")])],
            )
            .await;
        let spread = bench
            .thread(
                cli(),
                &[
                    ("t1", vec![user("u1", "who is on duty")]),
                    (
                        "t2",
                        vec![says("m1", "I will write it down."), says("m2", "In code.")],
                    ),
                ],
            )
            .await;
        let spread_too = bench
            .thread(
                cli(),
                &[
                    (
                        "t1",
                        vec![says("m1", "Only the duty here."), says("m2", "On duty.")],
                    ),
                    ("t2", vec![user("u2", "now write the tests")]),
                ],
            )
            .await;

        let exact = format!("1 other thread mentions \"duty_code\", newest first.{READ}");
        let separators = format!(
            "No other thread has the exact text \"duty-code\". 2 have it with other separators \
             between its parts (spaces, \"_\" or \"-\"), newest first.{READ}"
        );
        let words = format!(
            "No other thread has the exact text \"code duty\". 3 have all its words (code, \
             duty) in one message, in any order, newest first.{READ}"
        );
        let scattered = format!(
            "No other thread has the exact text \"duty write\", or all its words in one \
             message. 2 have all its words (duty, write) in different messages, newest first; \
             each line shown is the first with one of them.{READ}"
        );
        for (query, threads, expected) in [
            ("duty_code", vec![&written], exact),
            ("duty-code", vec![&spaced, &written], separators),
            ("code duty", vec![&unordered, &spaced, &written], words),
            ("duty write", vec![&spread_too, &spread], scattered),
        ] {
            let args = json!({"query": query});
            let found = bench.found(args.clone()).await;
            assert_eq!(
                found,
                threads.into_iter().cloned().collect::<Vec<_>>(),
                "{query}"
            );
            let output = bench.call("SearchThreads", args).await.output;
            assert_eq!(heading(&output), expected, "{query}");
        }
        // Words spread over a thread: the hit is its first row with one.
        let output = bench
            .call("SearchThreads", json!({"query": "duty write"}))
            .await
            .output;
        assert!(
            output.contains(&format!("thread_id: {spread}  turn_id: t1\n"))
                && output.contains("\nuser: who is on duty\n"),
            "{output}"
        );
        // One hit for a thread with a word in two rows: the first.
        assert!(
            output.contains(&format!("thread_id: {spread_too}  turn_id: t1\n"))
                && output.contains("\nassistant: Only the duty here.\n")
                && output.matches("thread_id: ").count() == 2,
            "{output}"
        );

        // Words that only two threads have between them match nothing, and
        // the answer says what was looked for and what to try.
        for (query, said) in [
            (
                "roster write",
                "No other thread has all of these words (roster, write); try one distinctive \
                 word.",
            ),
            (
                "duty x",
                "No other thread has \"duty x\", whatever separates its parts; try one \
                 distinctive word.",
            ),
            ("quagga", "No other thread mentions \"quagga\"."),
        ] {
            let nothing = bench.call("SearchThreads", json!({"query": query})).await;
            assert!(nothing.success, "{}", nothing.output);
            assert_eq!(nothing.output, format!("{said}{UNSEARCHED}"), "{query}");
        }
    }

    /// Archived threads, when asked for, decide the tier with the others:
    /// one that has the query as written leaves out a thread that only
    /// has it loosely, which is the answer without it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn archived_threads_decide_the_tier_with_the_others() {
        let bench = Bench::new().await;
        let kept = bench
            .thread(cli(), &[("t1", vec![says("m1", "The duty code is 7.")])])
            .await;
        let put_away = bench
            .thread(cli(), &[("t1", vec![says("m1", "Set duty_code = 7.")])])
            .await;
        bench.db.archive_thread(&put_away).await.unwrap();

        let without = json!({"query": "duty_code"});
        assert_eq!(bench.found(without.clone()).await, [kept.as_str()]);
        let output = bench.call("SearchThreads", without).await.output;
        assert!(
            heading(&output).starts_with("No other thread has the exact text \"duty_code\". 1 has"),
            "{output}"
        );
        let with = json!({"query": "duty_code", "include_archived": true});
        assert_eq!(bench.found(with.clone()).await, [put_away.as_str()]);
        let output = bench.call("SearchThreads", with).await.output;
        assert_eq!(
            heading(&output),
            format!("1 other thread mentions \"duty_code\", newest first.{READ}")
        );
        // Loosely, both have it: the archived one comes with the other.
        let loosely = json!({"query": "duty-code", "include_archived": true});
        assert_eq!(bench.found(loosely).await, [put_away, kept]);
    }

    /// A tool's output is searched only when asked for, by every tier's
    /// rule: words that are there alone, or of which one is there alone,
    /// find nothing without it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_looser_search_reads_tool_output_only_when_asked() {
        let bench = Bench::new().await;
        let ran_it = bench
            .thread(
                cli(),
                &[
                    ("t1", vec![user("u1", "run the suite")]),
                    (
                        "t2",
                        vec![ran(
                            "c1",
                            "cargo test",
                            "the okapi-crossing test failed: zebra",
                        )],
                    ),
                ],
            )
            .await;
        for (query, tier) in [
            ("okapi_crossing", "it with other separators"),
            ("zebra okapi", "all its words (zebra, okapi) in one message"),
            (
                "okapi suite",
                "all its words (okapi, suite) in different messages",
            ),
        ] {
            let nothing = bench.call("SearchThreads", json!({"query": query})).await;
            assert!(
                nothing.output.starts_with("No other thread has ")
                    && nothing.output.ends_with(UNSEARCHED),
                "{query}: {}",
                nothing.output
            );
            let asked = json!({"query": query, "include_tool_output": true});
            assert_eq!(
                bench.found(asked.clone()).await,
                [ran_it.as_str()],
                "{query}"
            );
            let output = bench.call("SearchThreads", asked).await.output;
            assert!(heading(&output).contains(tier), "{query}: {output}");
        }
    }

    /// A fork's copy of its source's turns is the source's text in a looser
    /// tier too: words said before the fork give one hit, the source's,
    /// and the fork is found by words it said itself.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_fork_is_found_by_its_own_words_in_a_looser_tier() {
        let bench = Bench::new().await;
        let source = bench
            .thread(
                cli(),
                &[(
                    "t1",
                    vec![
                        user("u1", "the retry helper for the uploader"),
                        says("m1", "Settled: three tries."),
                    ],
                )],
            )
            .await;
        let fork = bench
            .db
            .fork_thread(&source, "Fork", &bench.root, &cli())
            .await
            .unwrap();
        for query in ["retry uploader", "retry_helper for", "uploader settled"] {
            assert_eq!(
                bench.found(json!({"query": query})).await,
                [source.as_str()],
                "{query}"
            );
        }
        bench
            .say(
                &fork,
                &[("t2", vec![says("m2", "The uploader may retry twice.")])],
            )
            .await;
        assert_eq!(
            bench.found(json!({"query": "retry uploader"})).await,
            [fork.as_str(), source.as_str()]
        );
        let output = bench
            .call("SearchThreads", json!({"query": "retry uploader"}))
            .await
            .output;
        assert!(
            output.contains(&format!("thread_id: {fork}  turn_id: t2\n")),
            "the fork's match is its own turn: {output}"
        );
        // `twice` is the fork's alone, `settled` its source's: no thread's
        // own words have both.
        let nothing = bench
            .call("SearchThreads", json!({"query": "twice settled"}))
            .await;
        assert_eq!(
            nothing.output,
            format!(
                "No other thread has all of these words (twice, settled); try one distinctive \
                 word.{UNSEARCHED}"
            )
        );
    }

    /// Text outside ASCII and characters the store can't narrow by are
    /// loosened as any other: letters fold, `%` and a quote are
    /// themselves, and a word the store leaves alone still has to be
    /// there.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_looser_search_folds_letters_and_takes_any_character() {
        let bench = Bench::new().await;
        let school = bench
            .thread(
                cli(),
                &[(
                    "t1",
                    vec![says(
                        "m1",
                        "L'ÉCOLE d'ÉTÉ est fermée à 100% \"pour travaux\".",
                    )],
                )],
            )
            .await;
        let upload = bench
            .thread(cli(), &[("t1", vec![says("m1", "重试 之后 再 上传 文件")])])
            .await;
        let _other = bench
            .thread(
                cli(),
                &[("t1", vec![says("m1", "Une école, 100% ouverte. 上传")])],
            )
            .await;
        for (query, thread, tier) in [
            ("école_d'été", &school, "with other separators"),
            (
                "fermée école",
                &school,
                "all its words (fermée, école) in one message",
            ),
            (
                "100% \"pour école",
                &school,
                "all its words (100%, \"pour, école) in one message",
            ),
            ("重试-之后", &upload, "with other separators"),
            (
                "上传 重试",
                &upload,
                "all its words (上传, 重试) in one message",
            ),
        ] {
            let args = json!({"query": query});
            assert_eq!(
                bench.found(args.clone()).await,
                [thread.as_str()],
                "{query}"
            );
            let output = bench.call("SearchThreads", args).await.output;
            assert!(heading(&output).contains(tier), "{query}: {output}");
        }
    }

    /// `thread/search` falls back as the tool does and gives each
    /// thread's place by the tier's rule: the row, its turn and item, and
    /// the text around what matched. A page after the first goes on in the
    /// first one's tier, which its cursor carries; a cursor is refused for
    /// a term that has no such tier.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_protocol_search_falls_back_and_pages_within_its_tier() {
        let bench = Bench::new().await;
        let lead = "x".repeat(60);
        let older = bench
            .thread(
                cli(),
                &[
                    ("t1", vec![user("u1", "hello")]),
                    (
                        "t2",
                        vec![
                            user("u2", "about the helper"),
                            says("m2", &format!("{lead} the uploader has a retry helper")),
                        ],
                    ),
                ],
            )
            .await;
        let newer = bench
            .thread(
                cli(),
                &[(
                    "t1",
                    vec![ran("c1", "grep retry src/uploader.rs", "fn retry()")],
                )],
            )
            .await;
        let spread = bench
            .thread(
                cli(),
                &[
                    ("t1", vec![user("u1", "the giraffe")]),
                    ("t2", vec![says("m1", "and the uploader")]),
                ],
            )
            .await;
        let search = |params: Value| async {
            bench
                .request("thread/search", params)
                .await
                .expect("an answer")
        };
        let places = |found: &Value| -> Vec<(String, String, String, String, String)> {
            let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
            found["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|result| {
                    (
                        text(&result["thread"]["id"]),
                        text(&result["turnId"]),
                        text(&result["itemId"]),
                        text(&result["matched"]),
                        text(&result["snippet"]),
                    )
                })
                .collect()
        };
        let place = |thread: &str, turn: &str, item: &str, matched: &str, snippet: &str| {
            (
                thread.to_string(),
                turn.to_string(),
                item.to_string(),
                matched.to_string(),
                snippet.to_string(),
            )
        };
        let in_newer = place(
            &newer,
            "t1",
            "c1",
            "toolCall",
            "Bash command grep retry src/uploader.rs",
        );
        let in_older = place(
            &older,
            "t2",
            "m2",
            "assistant",
            &format!("... {} the uploader has a retry helper", &lead[..43]),
        );

        // All its words in one row: the newest first, each at that row,
        // cut around the first of the words in it.
        let all = search(json!({"searchTerm": "uploader RETRY"})).await;
        assert_eq!(places(&all), [in_newer.clone(), in_older.clone()], "{all}");
        assert!(all["nextCursor"].is_null(), "{all}");

        // By separators: the pieces in order, in the tool call alone.
        let ordered = search(json!({"searchTerm": "grep_retry"})).await;
        assert_eq!(
            places(&ordered),
            [place(
                &newer,
                "t1",
                "c1",
                "toolCall",
                "Bash command grep retry src/uploader.rs"
            )],
            "{ordered}"
        );

        // Over the thread: its first row with one of the words.
        let over = search(json!({"searchTerm": "uploader giraffe"})).await;
        assert_eq!(
            places(&over),
            [place(&spread, "t1", "u1", "user", "the giraffe")],
            "{over}"
        );

        // A page at a time, in the tier the first page was decided in.
        let first = search(json!({"searchTerm": "uploader RETRY", "limit": 1})).await;
        assert_eq!(places(&first), [in_newer], "{first}");
        let cursor = first["nextCursor"].as_str().expect("a second page");
        let second =
            search(json!({"searchTerm": "uploader RETRY", "limit": 1, "cursor": cursor})).await;
        assert_eq!(places(&second), [in_older], "{second}");
        assert!(second["nextCursor"].is_null(), "{second}");

        // The cursor is for that tier: a term without it is refused.
        for term in ["retry", "a b"] {
            let refused = bench
                .request(
                    "thread/search",
                    json!({"searchTerm": term, "cursor": cursor}),
                )
                .await
                .expect_err("a cursor for another tier");
            assert_eq!(
                refused.code,
                koda_protocol::rpc::codes::INVALID_REQUEST,
                "{term}"
            );
            assert!(
                refused
                    .message
                    .starts_with("not a cursor from thread/search for this searchTerm"),
                "{}",
                refused.message
            );
        }
    }

    /// A fork holds a copy of its source's turns. What was said before the
    /// fork is found in the source alone; the fork is found by what it
    /// said itself.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_fork_is_found_by_its_own_words_not_its_copy() {
        let bench = Bench::new().await;
        let source = bench
            .thread(
                cli(),
                &[(
                    "t1",
                    vec![user("u1", "hello"), says("m1", "An okapi, at last.")],
                )],
            )
            .await;
        let fork = bench
            .db
            .fork_thread(&source, "Fork of hello", &bench.root, &cli())
            .await
            .unwrap();
        assert_eq!(
            bench.found(json!({"query": "okapi"})).await,
            [source.as_str()]
        );

        // Each goes on its own way.
        bench
            .say(
                &fork,
                &[("t2", vec![says("m2", "The okapi again, and a zebra.")])],
            )
            .await;
        bench
            .say(&source, &[("t3", vec![says("m3", "A quagga.")])])
            .await;
        let both = bench.found(json!({"query": "okapi"})).await;
        assert_eq!(both.len(), 2, "{both:?}");
        let output = bench
            .call("SearchThreads", json!({"query": "okapi"}))
            .await
            .output;
        assert!(
            output.contains(&format!("thread_id: {fork}  turn_id: t2\n")),
            "the fork's match is its own turn: {output}"
        );
        assert_eq!(
            bench.found(json!({"query": "zebra"})).await,
            [fork.as_str()]
        );
        assert_eq!(
            bench.found(json!({"query": "quagga"})).await,
            [source.as_str()]
        );

        // A fork of the searching thread: what it copied is the caller's.
        bench
            .say(&bench.caller, &[("t0", vec![says("m0", "A tapir.")])])
            .await;
        let of_caller = bench
            .db
            .fork_thread(&bench.caller, "Fork", &bench.root, &cli())
            .await
            .unwrap();
        assert!(bench.found(json!({"query": "tapir"})).await.is_empty());
        bench
            .say(&of_caller, &[("t9", vec![says("m9", "Two tapirs.")])])
            .await;
        assert_eq!(bench.found(json!({"query": "tapir"})).await, [of_caller]);
    }

    /// Two forks of a thread the search doesn't cover both hold its text,
    /// and one hit comes of it: the older fork's. With the source covered,
    /// the hit is the source's.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn forks_of_a_thread_out_of_reach_give_one_hit_for_its_text() {
        let bench = Bench::new().await;
        let source = bench
            .thread(cli(), &[("t1", vec![says("m1", "An okapi, at last.")])])
            .await;
        let fork = |name: &'static str| {
            let (db, root, source) = (bench.db.clone(), bench.root.clone(), source.clone());
            async move { db.fork_thread(&source, name, &root, &cli()).await.unwrap() }
        };
        let first = fork("First").await;
        let _second = fork("Second").await;
        bench.db.archive_thread(&source).await.unwrap();

        assert_eq!(bench.found(json!({"query": "okapi"})).await, [first]);
        assert_eq!(
            bench
                .found(json!({"query": "okapi", "include_archived": true}))
                .await,
            [source]
        );
    }

    /// A read returns the turn a search's hit names, each row under who
    /// said it, as external content; tool output only when asked for; and
    /// the turns after it up to the limit, with where to read on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_read_returns_the_turn_a_hit_names() {
        let bench = Bench::new().await;
        let other = bench
            .thread(
                cli(),
                &[
                    ("t1", vec![user("u1", "hello"), says("m1", "Hi.")]),
                    (
                        "t2",
                        vec![
                            user("u2", "run the tests"),
                            ran("c1", "cargo test", "the okapi test failed"),
                            says("m2", "One failed."),
                        ],
                    ),
                    ("t3", vec![user("u3", "thanks")]),
                ],
            )
            .await;
        let hit = bench
            .call("SearchThreads", json!({"query": "cargo test"}))
            .await
            .output;
        assert!(
            hit.contains(&format!("thread_id: {other}  turn_id: t2\n")),
            "{hit}"
        );

        let read = bench
            .call("ReadThread", json!({"thread_id": other, "turn_id": "t2"}))
            .await;
        assert!(read.success, "{}", read.output);
        assert!(
            read.output.starts_with(koda_core::untrusted::NOTE)
                && read.output.contains("source=\"ReadThread\">>>\n"),
            "{}",
            read.output
        );
        assert!(
            read.output.contains(
                ": turn 2 of 3.\n\
                 \n\
                 --- turn 2 (turn_id t2) ---\n\
                 [user]\n\
                 run the tests\n\
                 [tool call]\n\
                 Bash\n\
                 command\tcargo test\n\
                 [assistant]\n\
                 One failed.\n\
                 \n\
                 To read on: turn_id t3 (the next turn).\n\
                 To read back: turn_id t1 (the turn before).\n"
            ),
            "{}",
            read.output
        );

        let with_output = bench
            .call(
                "ReadThread",
                json!({"thread_id": other, "turn_id": "t2", "turn_limit": 5,
                       "include_outputs": true}),
            )
            .await
            .output;
        assert!(
            with_output.contains(
                "command\tcargo test\n[tool output]\nthe okapi test failed\n[assistant]\n"
            ),
            "{with_output}"
        );
        assert!(
            with_output.contains(": turns 2-3 of 3.\n")
                && with_output.contains("--- turn 3 (turn_id t3) ---\n[user]\nthanks\n")
                && !with_output.contains("To read on"),
            "{with_output}"
        );

        // Without a turn: the latest, here by the start of the thread's id.
        let latest = bench
            .call("ReadThread", json!({"thread_id": other[..8]}))
            .await
            .output;
        assert!(
            latest.contains(&format!("Thread {other} (")) && latest.contains(": turn 3 of 3.\n"),
            "{latest}"
        );
    }

    /// A read's bounds hold on a stored thread: a long text is cut, a
    /// long turn keeps its last items, and a read stops at its size, each
    /// with its note.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_read_of_a_long_thread_is_cut_and_says_so() {
        let bench = Bench::new().await;
        let long = "x".repeat(2_500);
        let many: Vec<Value> = (1..=30)
            .map(|n| says(&format!("m{n}"), &format!("line {n}")))
            .collect();
        let wide: Vec<Value> = (1..=6)
            .map(|n| says(&format!("w{n}"), &"y".repeat(2_000)))
            .collect();
        let other = bench
            .thread(
                cli(),
                &[
                    ("t1", vec![says("l1", &long)]),
                    ("t2", many),
                    ("t3", wide.clone()),
                    ("t4", wide),
                ],
            )
            .await;
        let read = |turn_id: &'static str, turn_limit: u32| {
            let args = json!({"thread_id": other, "turn_id": turn_id, "turn_limit": turn_limit});
            async { bench.call("ReadThread", args).await.output }
        };

        let cut = read("t1", 1).await;
        assert!(
            cut.contains(&format!(
                "[assistant]\n{}\n[cut: 500 more characters]\n",
                "x".repeat(2_000)
            )),
            "{cut}"
        );
        let items = read("t2", 1).await;
        assert!(
            items.contains("[The turn's first 10 items are not shown.]\n[assistant]\nline 11\n")
                && items.contains("line 30\n"),
            "{items}"
        );
        // Turns three and four are 12,000 characters each: one fits.
        let stopped = read("t3", 10).await;
        assert!(
            stopped.contains(": turn 3 of 4.\n")
                && stopped.contains(
                    "[Stopped at 20000 characters: 1 of the 2 turns asked for is not shown.]\n\
                     To read on: turn_id t4 (the next turn).\n"
                ),
            "{stopped}"
        );
    }

    /// A read the archive can't give is a plain error that says what to do:
    /// an id no thread has, a turn the thread hasn't, the caller itself,
    /// and the threads a search leaves out. An archived thread reads.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_read_that_cant_be_given_says_why() {
        let bench = Bench::new().await;
        let turns = [("t1", vec![says("m1", "An okapi, at last.")])];
        let other = bench.thread(cli(), &turns).await;
        let sub_agent = bench
            .thread(
                ThreadOrigin {
                    source: Some(source::SUB_AGENT.to_string()),
                    parent_thread_id: Some(bench.caller.clone()),
                    ..Default::default()
                },
                &turns,
            )
            .await;
        let temporary = bench
            .thread(
                ThreadOrigin {
                    ephemeral: true,
                    ..cli()
                },
                &turns,
            )
            .await;
        let caller = bench.caller.clone();
        for (args, expected) in [
            (
                json!({"thread_id": "no-such-thread"}),
                "Error: No thread has the id \"no-such-thread\". SearchThreads gives the \
                 ids of the threads that mention a term."
                    .to_string(),
            ),
            (
                json!({"thread_id": other, "turn_id": "t9"}),
                format!(
                    "Error: Thread {other} has no turn \"t9\". Leave turn_id out to read its \
                     latest turns."
                ),
            ),
            (
                json!({"thread_id": caller}),
                format!(
                    "Error: Thread {caller} is this thread. RecallContext reads its earlier \
                     turns."
                ),
            ),
            (
                json!({"thread_id": sub_agent}),
                format!(
                    "Error: Thread {sub_agent} is a sub-agent's, a `koda exec` run's or a \
                     temporary one, which ReadThread doesn't read."
                ),
            ),
            (
                json!({"thread_id": temporary}),
                format!(
                    "Error: Thread {temporary} is a sub-agent's, a `koda exec` run's or a \
                     temporary one, which ReadThread doesn't read."
                ),
            ),
            (
                // A shortened id never names a thread the caller may not
                // see.
                json!({"thread_id": &sub_agent[..sub_agent.len() - 1]}),
                format!(
                    "Error: No thread has the id {:?}. SearchThreads gives the ids of the \
                     threads that mention a term.",
                    &sub_agent[..sub_agent.len() - 1]
                ),
            ),
        ] {
            let result = bench.call("ReadThread", args.clone()).await;
            assert!(!result.success, "{args}");
            assert_eq!(result.output, expected, "{args}");
        }

        bench.db.archive_thread(&other).await.unwrap();
        let read = bench.call("ReadThread", json!({"thread_id": other})).await;
        assert!(
            read.success && read.output.contains(", archived): turn 1 of 1.\n"),
            "{}",
            read.output
        );
    }
}
