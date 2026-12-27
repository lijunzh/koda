//! The other threads, as one thread's model may write to them: what the shared
//! server's host gives each thread's tools for `ListProjects`, `StartThread` and
//! `MessageThread` ([`koda_core::tools::thread_messages`]). This says where a
//! message goes and what reads it there; [`crate::courier`] delivers it.

use std::path::Path;
use std::sync::{Arc, Weak};

use jiff::Timestamp;
use koda_core::tools::thread_messages::{MessageAsk, ThreadPost};
use koda_protocol::message::{SentThreadMessage, ThreadMessageRequest};
use koda_protocol::state::TrustMode;
use koda_protocol::thread::{ThreadStartParams, ThreadStatus};
use koda_protocol::turn::UserInput;
use koda_state::db::projects::Project;
use koda_state::thread_store::{ThreadInfo, ThreadListQuery, ThreadStore as _};
use serde_json::json;

use super::Host;
use super::folder_access;
use super::thread_archive::{Reach, a_persons};
use crate::courier::{Place, beginning, name_of, runs_locally, same_provider, told_name};
use crate::thread::HostSink;

/// How many threads of a project a list names, the latest first.
const LISTED: usize = 20;
/// How many a name is looked for among.
const SEARCHED: i64 = 500;
/// How much of what a project is for a list says, in characters.
const MAX_PURPOSE: usize = 300;

/// [`ThreadPost`] for one thread: the host, asked as that thread.
pub(super) struct HostPost {
    host: Weak<Host>,
    /// The thread whose tools hold this.
    thread_id: String,
    /// Where its settings are, which a thread it starts takes.
    sink: Weak<HostSink>,
}

/// Where a message is to go.
enum To<'a> {
    /// A new thread, called so, in a project or in none.
    New {
        title: &'a str,
        project: Option<&'a str>,
    },
    /// One that exists, by its id.
    Thread(&'a str),
}

fn unread(e: anyhow::Error) -> String {
    format!("couldn't read the threads: {e:#}")
}

/// The project that `named` means, by its id or its name in any case.
fn project_named<'a>(projects: &'a [Project], named: &str) -> Result<&'a Project, String> {
    if let Some(project) = projects.iter().find(|project| project.id == named) {
        return Ok(project);
    }
    let lower = named.to_lowercase();
    let mut called = projects
        .iter()
        .filter(|project| project.project.name.to_lowercase() == lower);
    match (called.next(), called.next()) {
        (Some(project), None) => Ok(project),
        (Some(_), Some(_)) => Err(format!(
            "more than one project is called {named:?}; give its id, which ListProjects has"
        )),
        _ => Err(format!(
            "there is no project {named:?}; ListProjects has them all"
        )),
    }
}

impl HostPost {
    pub(super) fn new(host: Weak<Host>, thread_id: String, sink: &Arc<HostSink>) -> Self {
        Self {
            host,
            thread_id,
            sink: Arc::downgrade(sink),
        }
    }

    fn host(&self) -> Result<Arc<Host>, String> {
        self.host
            .upgrade()
            .ok_or_else(|| "Koda is shutting down.".into())
    }

    /// The thread itself, as it is stored.
    async fn own(&self, host: &Host) -> Result<ThreadInfo, String> {
        let own = host.context.db.get_thread(&self.thread_id).await;
        own.map_err(unread)?
            .ok_or_else(|| "this thread isn't stored".into())
    }

    /// The thread that `named` means: any by its id, or by its name one of
    /// `project`'s, or of those in none.
    async fn thread_named(
        &self,
        host: &Host,
        named: &str,
        project: Option<&str>,
    ) -> Result<ThreadInfo, String> {
        let db = &host.context.db;
        if let Some(stored) = db.get_thread(named).await.map_err(unread)? {
            return Ok(stored);
        }
        let query = ThreadListQuery {
            project_id: Some(project.map(str::to_string)),
            by_updated: true,
            limit: SEARCHED,
            ..Default::default()
        };
        let lower = named.to_lowercase();
        let mut called: Vec<ThreadInfo> = db
            .list_threads_page(&query)
            .await
            .map_err(unread)?
            .into_iter()
            .filter(|stored| a_persons(&self.thread_id, stored))
            .filter(|stored| name_of(stored).to_lowercase() == lower)
            .collect();
        match called.len() {
            1 => Ok(called.remove(0)),
            0 => Err(format!(
                "there is no thread {named:?} there. Give its id or its exact name, and its \
                 project if that is another"
            )),
            _ => Err(format!(
                "more than one thread there is called {named:?}; give its id"
            )),
        }
    }

    /// Where a message `to` goes and what reads it there, without the message.
    async fn address(
        &self,
        host: &Host,
        to: To<'_>,
        folder: &Path,
    ) -> Result<ThreadMessageRequest, String> {
        let db = &host.context.db;
        let own = self.own(host).await?;
        let projects = db.list_projects().await.map_err(unread)?;
        let project = |id: Option<&str>| projects.iter().find(|p| Some(p.id.as_str()) == id);
        let mut message = match to {
            To::New { title, project: id } => {
                let settings = self.sink.upgrade().and_then(|sink| sink.settings());
                let settings = settings.ok_or("this thread's settings aren't known yet")?;
                let another = id != own.project_id.as_deref();
                let cwd = match project(id) {
                    Some(project) if another => {
                        let made = &project.project;
                        let folder = made.roots.first().ok_or_else(|| {
                            format!(
                                "the project {:?} has no main folder, where a new thread starts. \
                                 The user can pick one in its settings",
                                made.name
                            )
                        })?;
                        folder.clone()
                    }
                    _ => {
                        let folder = host.lasting_folder(&self.thread_id, folder).await;
                        folder.to_string_lossy().into_owned()
                    }
                };
                if !Path::new(&cwd).is_dir() {
                    return Err(format!(
                        "the folder {cwd}, where the thread would start, is gone"
                    ));
                }
                // No wider than this one, nor than new threads are.
                let mode = match (settings.mode, host.new_thread_mode()) {
                    (TrustMode::Auto, koda_core::trust::TrustMode::Auto) => TrustMode::Auto,
                    _ => TrustMode::Plan,
                };
                ThreadMessageRequest {
                    from_thread_name: String::new(),
                    from_project_name: None,
                    to_thread_id: None,
                    to_thread_name: title.to_string(),
                    to_project_id: id.map(str::to_string),
                    to_project_name: None,
                    to_other_project: another,
                    can_read_sender: false,
                    from_open_folders: false,
                    local_model: runs_locally(&settings.model_provider, &settings.base_url),
                    model: settings.model,
                    model_provider: settings.model_provider,
                    mode,
                    cwd: Some(cwd),
                    request: None,
                    text: String::new(),
                    files: Vec::new(),
                }
            }
            To::Thread(id) => {
                let stored = db.get_thread(id).await.map_err(unread)?;
                let stored = stored.ok_or("that thread was deleted")?;
                if stored.id == own.id {
                    return Err("that is this thread".into());
                }
                if !a_persons(&own.id, &stored) {
                    return Err(
                        "that is a sub-agent's thread, a `koda exec` run or a temporary one, \
                         which takes no messages"
                            .into(),
                    );
                }
                if stored.archived_unix.is_some() {
                    return Err(
                        "that thread is archived. The user can bring it back, or have a new \
                         thread started"
                            .into(),
                    );
                }
                let open = host.threads.lock().await;
                let settings = open.get(id).and_then(|thread| thread.sink.settings());
                drop(open);
                let (model, model_provider, base_url, mode) = match settings {
                    Some(now) => (now.model, now.model_provider, now.base_url, now.mode),
                    None => (
                        stored.model.clone().unwrap_or_default(),
                        stored.provider.clone().unwrap_or_default(),
                        stored.base_url.clone().unwrap_or_default(),
                        match stored.mode.as_deref() {
                            Some("plan") => TrustMode::Plan,
                            _ => TrustMode::Auto,
                        },
                    ),
                };
                ThreadMessageRequest {
                    from_thread_name: String::new(),
                    from_project_name: None,
                    to_thread_id: Some(stored.id.clone()),
                    to_thread_name: name_of(&stored),
                    to_other_project: stored.project_id != own.project_id,
                    to_project_id: stored.project_id,
                    to_project_name: None,
                    can_read_sender: false,
                    from_open_folders: false,
                    local_model: runs_locally(&model_provider, &base_url),
                    model,
                    model_provider,
                    mode,
                    cwd: None,
                    request: None,
                    text: String::new(),
                    files: Vec::new(),
                }
            }
        };
        let to = message.to_project_id.clone();
        message.to_project_name = project(to.as_deref()).map(|p| p.project.name.clone());
        message.from_thread_name = told_name(&own);
        let from = project(own.project_id.as_deref());
        message.from_project_name = from.map(|p| p.project.name.clone());
        let reach = host.reach_from(to).await.map_err(|e| format!("{e:#}"))?;
        message.from_open_folders = reach.knows_more(&own);
        message.can_read_sender =
            reach.closed_project(own.project_id.as_deref()).is_none() && !message.from_open_folders;
        Ok(message)
    }

    /// `message` as the other thread gets it: only what the user could see.
    fn envelope(&self, message: &ThreadMessageRequest) -> UserInput {
        UserInput::ThreadMessage {
            from_thread_id: self.thread_id.clone(),
            from_thread_name: message.from_thread_name.clone(),
            from_project_name: message.from_project_name.clone(),
            text: message.text.clone(),
            request: message.request.clone(),
            files: message.files.clone(),
            sent_at: Timestamp::now().as_second(),
        }
    }

    /// `project`'s threads on a line each, or those in none, but for those that
    /// could read what is closed to this one: a line can quote it.
    async fn lines(
        &self,
        host: &Host,
        project: Option<&str>,
        reach: &Reach,
    ) -> Result<String, String> {
        let query = ThreadListQuery {
            project_id: Some(project.map(str::to_string)),
            by_updated: true,
            // With room for those that aren't listed.
            limit: 4 * LISTED as i64,
            ..Default::default()
        };
        let threads = host.context.db.list_threads_page(&query).await;
        let threads: Vec<ThreadInfo> = threads
            .map_err(unread)?
            .into_iter()
            .filter(|stored| a_persons(&self.thread_id, stored) && !reach.knows_more(stored))
            .collect();
        let statuses = host
            .context
            .statuses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let tz = jiff::tz::TimeZone::system();
        let mut out = String::new();
        for stored in threads.iter().take(LISTED) {
            let doing = statuses.get(&stored.id);
            let line = match doing.and_then(|doing| doing.line.as_ref()) {
                Some(now) => now
                    .as_ref()
                    .map(|line| (line.text.as_str(), line.needs_user)),
                None => {
                    let kept = stored.summary.as_ref();
                    kept.map(|line| (line.text.as_str(), line.needs_user))
                }
            };
            let state = match doing.map(|doing| &doing.status) {
                Some(ThreadStatus::Active { active_flags }) if active_flags.is_empty() => "working",
                Some(ThreadStatus::Active { .. }) => "needs the user",
                _ if line.is_some_and(|(_, needs_user)| needs_user) => "needs the user",
                _ => "idle",
            };
            let last = crate::jobs::schedule::moment(stored.updated_unix, &tz);
            out.push_str(&format!(
                "\n  - {:?}: {state}, last active {last}, id {}",
                name_of(stored),
                stored.id
            ));
            if let Some((line, _)) = line {
                let line = koda_core::tools::jobs::one_line(line);
                out.push_str(&format!("\n    {}", beginning(&line, MAX_PURPOSE)));
            }
        }
        if threads.len() > LISTED {
            out.push_str("\n  - and older ones, which SearchThreads finds");
        }
        if threads.is_empty() {
            out.push_str("\n  No other threads.");
        }
        Ok(out)
    }
}

/// Whether a message goes where the user saw: whose it becomes. Not whether the
/// thread's name or model is the same, which are written in another way for one
/// that closed meanwhile.
fn same_place(now: &ThreadMessageRequest, seen: &ThreadMessageRequest) -> bool {
    now.to_project_id == seen.to_project_id
        && now.to_other_project == seen.to_other_project
        && now.can_read_sender == seen.can_read_sender
        && now.from_open_folders == seen.from_open_folders
        && same_provider(&now.model_provider, &seen.model_provider)
        && now.local_model == seen.local_model
        && now.mode == seen.mode
        && now.cwd == seen.cwd
}

#[async_trait::async_trait]
impl ThreadPost for HostPost {
    async fn projects(&self) -> Result<String, String> {
        let host = self.host()?;
        let own = self.own(&host).await?.project_id;
        let projects = host.context.db.list_projects().await.map_err(unread)?;
        let reach = host.reach_from(own.clone()).await;
        let reach = reach.map_err(|e| e.to_string())?;
        let mut out = String::new();
        for Project { id, project, .. } in &projects {
            let here = match own.as_ref() == Some(id) {
                true => ", this thread's",
                false => "",
            };
            out.push_str(&format!("- Project {:?}{here}, id {id}", project.name));
            if reach.closed_project(Some(id)).is_some() {
                out.push_str(
                    "\n  Closed to this thread, so its threads aren't listed. A message can go \
                     there, if the user says yes.\n",
                );
                continue;
            }
            if let Some(purpose) = &project.instructions {
                let purpose = koda_core::tools::jobs::one_line(purpose);
                out.push_str(&format!("\n  For: {}", beginning(&purpose, MAX_PURPOSE)));
            }
            out.push_str(&self.lines(&host, Some(id), &reach).await?);
            out.push('\n');
        }
        if projects.is_empty() {
            out.push_str("There are no projects.\n");
        }
        let here = match own {
            None => ", this one's",
            Some(_) => "",
        };
        out.push_str(&format!("- Threads in no project{here}"));
        out.push_str(&self.lines(&host, None, &reach).await?);
        Ok(out)
    }

    async fn plan(
        &self,
        ask: &MessageAsk,
        words: Option<String>,
        answers: Option<&str>,
        folder: &Path,
    ) -> Result<ThreadMessageRequest, String> {
        let host = self.host()?;
        let own = self.own(&host).await?;
        let projects = host.context.db.list_projects().await.map_err(unread)?;
        let project = match &ask.project {
            Some(named) => Some(project_named(&projects, named)?.id.as_str()),
            None => own.project_id.as_deref(),
        };
        // The one to answer, by the name its message gave.
        let sender = match answers {
            Some(id) => host.context.db.get_thread(id).await.map_err(unread)?,
            None => None,
        };
        let thread = match &ask.thread {
            Some(named) if sender.as_ref().is_some_and(|from| name_of(from) == *named) => {
                sender.map(|from| from.id)
            }
            Some(named) => Some(self.thread_named(&host, named, project).await?.id),
            None => None,
        };
        if answers.is_some() && thread.as_deref() != answers {
            return Err(
                "another thread's message started this turn, so it can only answer that thread. \
                 The user can ask you here to write to others"
                    .into(),
            );
        }
        let to = match &thread {
            Some(id) => To::Thread(id),
            None => To::New {
                title: ask.title.as_deref().unwrap_or("Untitled"),
                project,
            },
        };
        let mut message = self.address(&host, to, folder).await?;
        for file in &ask.files {
            let path = koda_core::tools::resolve_read_path(folder, file);
            let path = path.map_err(|e| e.to_string())?;
            if !path.exists() {
                return Err(format!("there is no file {}", path.display()));
            }
            message.files.push(path.to_string_lossy().into_owned());
        }
        message.text = ask.message.trim().to_string();
        message.request = words.map(|words| words.trim().to_string());
        Ok(message)
    }

    async fn send(
        &self,
        message: ThreadMessageRequest,
    ) -> Result<(String, SentThreadMessage), String> {
        let host = self.host()?;
        // The question can have been open for hours.
        let to = match &message.to_thread_id {
            Some(id) => To::Thread(id),
            None => To::New {
                title: &message.to_thread_name,
                project: message.to_project_id.as_deref(),
            },
        };
        let folder = message.cwd.clone().unwrap_or_default();
        let now = self.address(&host, to, Path::new(&folder)).await?;
        if !same_place(&now, &message) {
            return Err(
                "where it goes has changed since the user saw it (its project, provider, mode or \
                 folder), so it wasn't sent. Send it again, and they are asked again"
                    .into(),
            );
        }
        let input = self.envelope(&message);
        let settings = self.sink.upgrade().and_then(|sink| sink.settings());
        // In a task: a turn isn't polled while its thread takes a client's
        // request, and a message half sent would be sent again.
        let sender = self.thread_id.clone();
        let sending = tokio::spawn(async move {
            let jobs = host.context.jobs.clone();
            let courier = &jobs
                .as_ref()
                .ok_or("Koda's shared server isn't running")?
                .courier;
            let name = message.to_thread_name;
            // The user let this one read it, not every thread that has the same
            // folders closed.
            let maker = message.from_open_folders.then_some(sender.as_str());
            let place = match &message.to_project_name {
                Some(project) => format!(" in the project {project:?}"),
                None => String::new(),
            };
            let (told, thread_id, started) = match message.to_thread_id {
                Some(id) => {
                    let to = Place {
                        project_id: message.to_project_id.clone(),
                        mode: message.mode,
                        provider: message.model_provider.clone(),
                        local_model: message.local_model,
                    };
                    // Before it is there to be read.
                    if let Some(maker) = maker {
                        folder_access::told_by(&host.context.db, &id, maker)
                            .await
                            .map_err(|e| {
                                format!("couldn't note what the thread may quote: {e:#}")
                            })?;
                    }
                    let taken = courier.give(&id, input, Some(to)).await?;
                    // Not by its name, which the user saw and this thread
                    // may not have.
                    let told = match taken {
                        true => format!("Sent to that thread{place}, which works on it now."),
                        false => format!(
                            "That thread{place} is busy, so it reads the message once it is idle."
                        ),
                    };
                    (told, id, false)
                }
                None => {
                    let settings = settings.ok_or("this thread's settings aren't known yet")?;
                    let mode = match message.mode {
                        TrustMode::Plan => "plan",
                        TrustMode::Auto => "auto",
                    };
                    let mut config =
                        std::collections::BTreeMap::from([("mode".into(), json!(mode))]);
                    if let Some(effort) = settings.effort {
                        config.insert("model_reasoning_effort".into(), json!(effort));
                    }
                    let params = ThreadStartParams {
                        project_id: message.to_project_id,
                        model_provider: Some(settings.model_provider),
                        base_url: Some(settings.base_url),
                        model: Some(settings.alias.unwrap_or(settings.model)),
                        cwd: message.cwd,
                        config: Some(config),
                        ..Default::default()
                    };
                    let id = courier
                        .start_thread(params, name.clone(), input, maker)
                        .await?;
                    let told = format!(
                        "Started the thread {name:?}{place}, id {id}. It works by itself, and \
                         answers the user there."
                    );
                    (told, id, true)
                }
            };
            let sent = SentThreadMessage {
                thread_id,
                thread_name: name,
                project_name: message.to_project_name,
                started,
            };
            Ok((told, sent))
        });
        sending
            .await
            .map_err(|e| format!("couldn't send the message: {e}"))?
    }
}
