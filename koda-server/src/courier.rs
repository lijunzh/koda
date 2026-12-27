//! Delivers the messages that one thread sends another
//! ([`koda_core::tools::thread_messages`]), in the shared server: it starts the
//! thread that a message is for, or gives it to one that exists.
//!
//! A thread that is busy reads its message once it is idle, as Claude Code's
//! desktop app has it. Until then the message is in the store, so that a
//! restart doesn't lose what the user sent.
//!
//! Like the scheduler it talks to the host as a client does, through the
//! router, and opens threads with no client.

use std::collections::HashSet;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use jiff::Timestamp;
use koda_core::providers::ProviderType;
use koda_core::tools::thread_messages::is_marked;
use koda_protocol::goal::ThreadGoalGetParams;
use koda_protocol::item::Item;
use koda_protocol::methods;
use koda_protocol::state::TrustMode;
use koda_protocol::thread::{
    ThreadArchiveParams, ThreadNameSetParams, ThreadResumeParams, ThreadStartParams,
};
use koda_protocol::turn::{TurnStartParams, UserInput};
use koda_state::db::Database;
use koda_state::thread_store::{ThreadInfo, ThreadStore as _};

use crate::in_process::RequestError;
use crate::socket::Router;
use crate::thread::TURN_RUNNING;

/// The client a thread that a message starts records, as the scheduler's do
/// [`crate::jobs::SCHEDULER`].
const COURIER: &str = "koda-courier";

/// How often a busy thread is looked at.
const REST: Duration = Duration::from_millis(500);

/// How long a message waits for its next try when its thread couldn't take it,
/// as while that is archived.
const NEXT_TRY: Duration = Duration::from_secs(60);

/// How long a message is kept for a thread that takes none, in seconds: as long
/// as a missed run of a job is made up for.
const KEPT_FOR: i64 = 7 * 24 * 60 * 60;

/// The way to other threads, set once the shared server is up.
#[derive(Default)]
pub(crate) struct Courier {
    up: OnceLock<(Weak<Router>, Database)>,
    /// The threads that a task delivers waiting messages to.
    delivering: tokio::sync::Mutex<HashSet<String>>,
}

/// What a thread is called where its name mustn't be passed on, or it has none.
const UNTITLED: &str = "Untitled";

/// What `stored` is called.
pub(crate) fn name_of(stored: &ThreadInfo) -> String {
    let name = stored.title.as_deref().or(stored.preview.as_deref());
    let name = name.map(koda_core::tools::jobs::one_line);
    let name = name.filter(|name| !name.is_empty());
    name.map_or_else(|| UNTITLED.into(), |name| beginning(&name, 100))
}

/// The first `most` characters of `text`.
pub(crate) fn beginning(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", text.get(..end).unwrap_or(text)),
        None => text.to_string(),
    }
}

/// What another thread is told `stored` is called. Its name can be the start of
/// its first prompt, with a mark on that further on.
pub(crate) fn told_name(stored: &ThreadInfo) -> String {
    let name = name_of(stored);
    let prompt = stored.preview.as_deref().unwrap_or_default();
    match is_marked(&name) || is_marked(prompt) {
        true => UNTITLED.into(),
        false => name,
    }
}

/// What of a thread is as the user saw it when they sent it a message.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Place {
    pub project_id: Option<String>,
    pub mode: TrustMode,
    pub provider: String,
    pub local_model: bool,
}

impl Place {
    /// What of `thread_id` isn't as it was, in words; `None` when all is. In
    /// Plan it reads what was meant for Auto too.
    async fn changed(&self, db: &Database, thread_id: &str) -> Result<Option<&str>, String> {
        let stored = db.get_thread(thread_id).await;
        let stored = stored.map_err(|e| format!("couldn't read thread {thread_id}: {e:#}"))?;
        let stored = stored.ok_or("it was deleted")?;
        let provider = stored.provider.as_deref().unwrap_or_default();
        let base_url = stored.base_url.as_deref().unwrap_or_default();
        Ok(if stored.archived_unix.is_some() {
            Some("was archived")
        } else if stored.project_id != self.project_id {
            Some("went to another project")
        } else if self.mode == TrustMode::Plan && stored.mode.as_deref() != Some("plan") {
            Some("was switched to Auto")
        } else if !same_provider(provider, &self.provider)
            || runs_locally(provider, base_url) != self.local_model
        {
            Some("was switched to another provider's model")
        } else {
            None
        })
    }
}

/// Whether two names stand for one provider.
pub(crate) fn same_provider(a: &str, b: &str) -> bool {
    let known = ProviderType::from_name(a);
    a == b || known.is_some() && known == ProviderType::from_name(b)
}

/// Whether a model of `provider` at `base_url` runs on the user's own computer
/// or network.
pub(crate) fn runs_locally(provider: &str, base_url: &str) -> bool {
    let base_url = Some(base_url).filter(|url| !url.is_empty());
    ProviderType::from_name(provider).is_some_and(|provider| provider.runs_locally(base_url))
}

/// A message that waits, as it is stored.
#[derive(serde::Serialize, serde::Deserialize)]
struct Kept {
    input: UserInput,
    /// Where it was sent; none for a word of Koda's own.
    to: Option<Place>,
}

/// What came of giving a thread its message.
enum Given {
    /// It works on it.
    Taken,
    /// It is in the middle of something.
    Busy,
}

impl Courier {
    /// Deliver through `router`, first what waited when the server stopped: done
    /// once each of those threads has been given its message or couldn't be.
    pub(crate) async fn start(router: &Arc<Router>, db: Database) {
        let courier = &router.jobs.courier;
        if courier
            .up
            .set((Arc::downgrade(router), db.clone()))
            .is_err()
        {
            return;
        }
        let since = Timestamp::now().as_second() - KEPT_FOR;
        match db.awaited_threads(since).await {
            Ok(threads) => {
                let mut tried = Vec::new();
                for thread_id in threads {
                    tried.push(deliver_waiting(router, db.clone(), thread_id).await);
                }
                for tried in tried {
                    let _ = tried.await;
                }
            }
            Err(e) => tracing::warn!("couldn't read the messages that wait: {e:#}"),
        }
    }

    fn up(&self) -> Result<(Arc<Router>, Database), String> {
        let up = self.up.get();
        up.and_then(|(router, db)| Some((router.upgrade()?, db.clone())))
            .filter(|(router, _)| !router.is_stopping())
            .ok_or_else(|| "Koda is stopping; send it again later".into())
    }

    /// Start a thread named `name` with `input`: its id. `maker` is the thread that
    /// wrote the input, if that could read what others can't.
    pub(crate) async fn start_thread(
        &self,
        params: ThreadStartParams,
        name: String,
        input: UserInput,
        maker: Option<&str>,
    ) -> Result<String, String> {
        let (router, db) = self.up()?;
        if router.making_way() {
            return Err("Koda is about to restart for an update; send it again after that".into());
        }
        let started = router
            .handle
            .request_as::<methods::ThreadStart>(params, Some(COURIER))
            .await
            .map_err(told)?;
        let thread_id = started.thread.id;
        router.opened(&thread_id);
        // Before its name or the first prompt is there to be read.
        let noted = match maker {
            Some(maker) => crate::host::folder_access::told_by(&db, &thread_id, maker)
                .await
                .map_err(|e| format!("couldn't note what the thread may quote: {e:#}")),
            None => Ok(()),
        };
        let begun = match noted {
            Ok(()) => {
                let named = ThreadNameSetParams {
                    thread_id: thread_id.clone(),
                    name,
                };
                if let Err(e) = router.handle.request::<methods::ThreadNameSet>(named).await {
                    tracing::warn!("couldn't name thread {thread_id}: {e}");
                }
                begin(&router, &thread_id, input).await.map_err(told)
            }
            Err(why) => Err(why),
        };
        if let Err(why) = begun {
            // Nothing is in it, so nobody misses it.
            let archived = router
                .handle
                .request::<methods::ThreadArchive>(ThreadArchiveParams {
                    thread_id,
                    discard_worktree_changes: None,
                });
            if let Err(e) = archived.await {
                tracing::warn!("couldn't archive a thread that didn't start: {e}");
            }
            return Err(why);
        }
        Ok(thread_id)
    }

    /// Give `input` to thread `thread_id`, now or once it is idle, if it is as
    /// `to` says then: whether it has it already.
    pub(crate) async fn give(
        &self,
        thread_id: &str,
        input: UserInput,
        to: Option<Place>,
    ) -> Result<bool, String> {
        let (router, db) = self.up()?;
        let unread = |e: anyhow::Error| format!("couldn't read the messages that wait: {e:#}");
        // One that waits already goes first.
        let first = db.next_message(thread_id).await.map_err(unread)?.is_none();
        // The next Koda delivers it, where this one waits to be replaced.
        let now = first && !router.making_way();
        if now && matches!(give(&router, thread_id, input.clone()).await?, Given::Taken) {
            return Ok(true);
        }
        self.keep(&router, &db, thread_id, input, to).await?;
        Ok(false)
    }

    /// Keep `input` for `thread_id` until it can take it.
    async fn keep(
        &self,
        router: &Arc<Router>,
        db: &Database,
        thread_id: &str,
        input: UserInput,
        to: Option<Place>,
    ) -> Result<(), String> {
        let kept = serde_json::to_string(&Kept { input, to }).map_err(|e| e.to_string())?;
        let now = Timestamp::now().as_second();
        db.keep_message(thread_id, &kept, now)
            .await
            .map_err(|e| format!("couldn't keep the message until the thread is idle: {e:#}"))?;
        deliver_waiting(router, db.clone(), thread_id.to_string()).await;
        Ok(())
    }
}

/// Have the messages that wait for `thread_id` delivered, one after another, if
/// nothing does that yet. What comes back is done once the first was tried.
#[allow(
    clippy::async_yields_async,
    reason = "the caller goes on, and only the server's start waits for the first try"
)]
fn deliver_waiting(
    router: &Arc<Router>,
    db: Database,
    thread_id: String,
) -> BoxFuture<'_, tokio::sync::oneshot::Receiver<()>> {
    // Boxed, as what it delivers can send a word back, which waits its turn too.
    Box::pin(async move {
        let (tried, first) = tokio::sync::oneshot::channel();
        let mut delivering = router.jobs.courier.delivering.lock().await;
        if !delivering.insert(thread_id.clone()) {
            return first;
        }
        drop(delivering);
        // The router isn't held while the task sleeps: a server that stops lets go
        // of it.
        let weak = Arc::downgrade(router);
        tokio::spawn(async move {
            let mut tried = Some(tried);
            // Given to the thread, but still on the list.
            let mut done = None;
            let mut first = true;
            while let Some(router) = weak.upgrade() {
                if router.is_stopping() {
                    return;
                }
                let mut delivering = router.jobs.courier.delivering.lock().await;
                let next = match db.next_message(&thread_id).await {
                    Ok(next) => next,
                    Err(e) => {
                        tracing::warn!("couldn't read the messages for thread {thread_id}: {e:#}");
                        None
                    }
                };
                let Some((id, kept)) = next else {
                    // Under the lock, so that one kept from here on has a new task.
                    delivering.remove(&thread_id);
                    return;
                };
                drop(delivering);
                let given = match serde_json::from_str::<Kept>(&kept) {
                    Ok(_) if done == Some(id) => Ok(Given::Taken),
                    Ok(_) if router.making_way() || router.in_use(&thread_id) => Ok(Given::Busy),
                    // Koda may have been stopped just as it had given it.
                    Ok(kept) if first && has_read(&db, &thread_id, &kept.input).await => {
                        Ok(Given::Taken)
                    }
                    Ok(kept) => deliver(&router, &db, &thread_id, kept).await,
                    // Written by another version of Koda.
                    Err(e) => {
                        tracing::warn!("a message for thread {thread_id} can't be read: {e}");
                        Ok(Given::Taken)
                    }
                };
                first = false;
                let pause = match given {
                    Ok(Given::Taken) => {
                        done = Some(id);
                        match db.drop_message(id).await {
                            Ok(()) => REST,
                            Err(e) => {
                                tracing::warn!("couldn't take message {id} off the list: {e:#}");
                                NEXT_TRY
                            }
                        }
                    }
                    Ok(Given::Busy) => REST,
                    Err(why) => {
                        tracing::warn!("thread {thread_id} couldn't take its message: {why}");
                        // Deleted just as this was kept for it.
                        if let Ok(None) = db.get_thread(&thread_id).await {
                            let _ = db.drop_message(id).await;
                        }
                        NEXT_TRY
                    }
                };
                drop(router);
                if let Some(tried) = tried.take() {
                    let _ = tried.send(());
                }
                tokio::time::sleep(pause).await;
            }
        });
        first
    })
}

/// Whether the last turn of `thread_id` began with `input`.
async fn has_read(db: &Database, thread_id: &str, input: &UserInput) -> bool {
    let turns = crate::history::turns(db, thread_id, true).await;
    let last = turns.ok().and_then(|mut turns| turns.pop());
    last.is_some_and(|last| {
        last.items.iter().any(|item| {
            matches!(&item.item, Item::UserMessage { content, .. } if content.contains(input))
        })
    })
}

/// Give `thread_id`, which is idle, what waited for it; or, when it isn't any
/// more what the user sent it to, tell the thread it is from that it wasn't
/// delivered.
async fn deliver(
    router: &Arc<Router>,
    db: &Database,
    thread_id: &str,
    kept: Kept,
) -> Result<Given, String> {
    let changed = match &kept.to {
        Some(to) => {
            // What the user changed during its last turn is stored right after
            // that: the thread answers this once it is.
            if router.is_open(thread_id) {
                let params = ThreadGoalGetParams {
                    thread_id: thread_id.to_string(),
                };
                let asked = router.handle.request::<methods::ThreadGoalGet>(params);
                if let Err(e) = asked.await {
                    tracing::debug!("thread {thread_id} before its message: {e}");
                }
            }
            to.changed(db, thread_id).await?
        }
        None => None,
    };
    let Some(changed) = changed else {
        return give(router, thread_id, kept.input).await;
    };
    let UserInput::ThreadMessage { from_thread_id, .. } = &kept.input else {
        return Ok(Given::Taken);
    };
    // One that is gone has nobody to tell.
    let unread = |e: anyhow::Error| format!("couldn't read the threads: {e:#}");
    if db
        .get_thread(from_thread_id)
        .await
        .map_err(unread)?
        .is_none()
    {
        return Ok(Given::Taken);
    }
    let stored = db.get_thread(thread_id).await.map_err(unread)?;
    let word = UserInput::ThreadMessage {
        from_thread_id: thread_id.to_string(),
        from_thread_name: stored.map_or_else(|| UNTITLED.into(), |stored| told_name(&stored)),
        from_project_name: None,
        text: format!(
            "Your message wasn't delivered: this thread {changed} while the message waited, so \
             it isn't what the user sent it to any more. Nothing went to it. Tell the user, who \
             can ask you to send it again."
        ),
        request: None,
        files: Vec::new(),
        sent_at: Timestamp::now().as_second(),
    };
    let courier = &router.jobs.courier;
    if let Err(why) = courier.give(from_thread_id, word.clone(), None).await {
        // Archived itself, say: it hears of it once it can. What waits here behind
        // this message goes on.
        tracing::warn!("thread {from_thread_id} couldn't be told of its message: {why}");
        courier.keep(router, db, from_thread_id, word, None).await?;
    }
    Ok(Given::Taken)
}

/// Give `input` to `thread_id`, opened for it if it isn't open.
async fn give(router: &Arc<Router>, thread_id: &str, input: UserInput) -> Result<Given, String> {
    if router.is_open(thread_id) {
        match begun(router, thread_id, input.clone()).await {
            // The host may have closed it by itself since the router heard.
            Err(why) => tracing::debug!("thread {thread_id} is opened again: {why}"),
            given => return given,
        }
    }
    open(router, thread_id).await?;
    begun(router, thread_id, input).await
}

/// Open `thread_id` with no client, unless it is open.
async fn open(router: &Arc<Router>, thread_id: &str) -> Result<(), String> {
    let params = ThreadResumeParams {
        thread_id: thread_id.to_string(),
        ..Default::default()
    };
    match router.handle.request::<methods::ThreadResume>(params).await {
        Ok(_) => router.opened(thread_id),
        // A client opened it meanwhile.
        Err(_) if router.is_open(thread_id) => {}
        Err(e) => return Err(told(e)),
    }
    Ok(())
}

/// Start a turn of `thread_id`, which is open, on `input`, if it is idle.
async fn begun(router: &Router, thread_id: &str, input: UserInput) -> Result<Given, String> {
    match begin(router, thread_id, input).await {
        Ok(()) => Ok(Given::Taken),
        Err(e) => match told(e) {
            why if why == TURN_RUNNING => Ok(Given::Busy),
            why => Err(why),
        },
    }
}

/// Start a turn of `thread_id` on `input`.
async fn begin(router: &Router, thread_id: &str, input: UserInput) -> Result<(), RequestError> {
    let turn = TurnStartParams {
        thread_id: thread_id.to_string(),
        input: vec![input],
        client_user_message_id: None,
        mode: None,
        output_schema: None,
    };
    let started = router.handle.request::<methods::TurnStart>(turn).await;
    started.map(|_| ())
}

/// Why a request failed, without the protocol's part of it.
pub(crate) fn told(e: RequestError) -> String {
    match e {
        RequestError::Server { error, .. } => error.message,
        e => e.to_string(),
    }
}
