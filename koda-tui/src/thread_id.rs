//! Which thread an id typed for `--thread` / `--resume` names, as
//! `codex exec resume` works it out: a full id goes to the host as it is
//! (`thread/resume` takes only full ids, as Codex's `thread/resume` does),
//! and anything shorter is matched against this project's threads, which
//! `thread/list` gives page by page, as Codex looks a name up over
//! `thread/list`.

use koda_client::InProcessClient;
use koda_client::protocol::methods;
use koda_client::protocol::thread::{Thread, ThreadListCwd, ThreadListParams, ThreadSourceKind};

/// How many threads one `thread/list` page asks for.
const PAGE: u32 = 100;

/// Which earlier thread to open: one named by id (or the start of one),
/// or the most recent, as `codex resume --last` picks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resume {
    Id(String),
    Last,
}

/// The full id `resume` names.
pub async fn resolve_target(client: &InProcessClient, resume: &Resume) -> anyhow::Result<String> {
    match resume {
        Resume::Id(typed) => resolve(client, typed).await,
        Resume::Last => last(all_threads(client).await?)
            .ok_or_else(|| anyhow::anyhow!("this project has no earlier thread to resume")),
    }
}

/// The thread with the latest activity, as `codex resume --last` sorts
/// by update time; one where nothing was ever sent (a TUI opened and
/// closed) doesn't count. On a tie, the newer one: `threads` is newest
/// first.
///
/// Unlike `codex exec resume --last`, a sub-agent's thread doesn't count
/// either: one that ended after its parent's reply was taken for the
/// conversation, with its own instructions, model and provider. Its id
/// still opens it.
fn last(threads: Vec<Thread>) -> Option<String> {
    threads
        .into_iter()
        .enumerate()
        .filter(|(_, s)| !s.preview.is_empty() && s.source != Some(ThreadSourceKind::SubAgent))
        .max_by_key(|(at, s)| (s.updated_at, std::cmp::Reverse(*at)))
        .map(|(_, s)| s.id)
}

/// The full id `typed` names.
pub(crate) async fn resolve(client: &InProcessClient, typed: &str) -> anyhow::Result<String> {
    let typed = typed.trim();
    anyhow::ensure!(!typed.is_empty(), "no thread id given");
    if is_full_id(typed) {
        return Ok(typed.to_string());
    }
    let open = all_threads(client).await?;
    if !open.iter().any(|s| s.id.starts_with(typed)) {
        let archived = threads(client, true).await?;
        let archived: Vec<&str> = archived.iter().map(|s| s.id.as_str()).collect();
        return Err(not_found(typed, &archived));
    }
    pick(typed, open.iter().map(|s| s.id.as_str())).map(str::to_string)
}

/// Why no thread of this folder that `typed` starts can be opened: it is one of
/// the `archived`, or there is none.
fn not_found(typed: &str, archived: &[&str]) -> anyhow::Error {
    let mut matches = archived.iter().filter(|id| id.starts_with(typed));
    match (matches.next(), matches.next()) {
        (Some(id), None) => anyhow::anyhow!(
            "thread {id} is archived. Run `koda unarchive {id}` to unarchive it first."
        ),
        (Some(_), Some(_)) => {
            anyhow::anyhow!("'{typed}' matches more than one archived thread; give more of the id.")
        }
        (None, _) => anyhow::anyhow!(
            "no thread of this folder matches '{typed}'. Run `koda resume` to pick one. A thread \
             of another folder needs its full id."
        ),
    }
}

/// The full id `typed` names for `koda archive` or, with `archived`, for
/// `koda unarchive`: a full id as it is, and anything shorter among this
/// project's threads that aren't archived, or among its archived ones, as
/// Codex looks a thread up in its active or its archived collection.
pub async fn resolve_for_archive(
    client: &InProcessClient,
    typed: &str,
    archived: bool,
) -> anyhow::Result<String> {
    let typed = typed.trim();
    anyhow::ensure!(!typed.is_empty(), "no thread id given");
    if is_full_id(typed) {
        return Ok(typed.to_string());
    }
    let threads = threads(client, archived).await?;
    let matches: Vec<&str> = threads
        .iter()
        .map(|s| s.id.as_str())
        .filter(|id| id.starts_with(typed))
        .collect();
    match matches[..] {
        [only] => Ok(only.to_string()),
        [] => {
            let scope = if archived { "archived" } else { "active" };
            anyhow::bail!(
                "No {scope} thread found matching '{typed}'. Only this folder's were searched: a \
                 thread of another one needs its full id."
            )
        }
        _ => anyhow::bail!("'{typed}' matches more than one thread; give more of the id."),
    }
}

/// Every thread of this project that isn't archived, most recent first.
pub(crate) async fn all_threads(client: &InProcessClient) -> anyhow::Result<Vec<Thread>> {
    threads(client, false).await
}

/// This project's threads, most recent first, page by page: the archived
/// ones, or the ones that aren't.
async fn threads(client: &InProcessClient, archived: bool) -> anyhow::Result<Vec<Thread>> {
    let mut threads = Vec::new();
    let mut cursor = None;
    loop {
        let page = client
            // This client's project: on the shared server, the server's own
            // folder is another's.
            .request::<methods::ThreadList>(ThreadListParams {
                cwd: Some(ThreadListCwd::One(
                    client.project_root().display().to_string(),
                )),
                limit: Some(PAGE),
                cursor,
                // Every kind: an id may name a `koda exec` run, a job's run or
                // a sub-agent's thread, which the list leaves out by default.
                source_kinds: Some(vec![
                    ThreadSourceKind::Cli,
                    ThreadSourceKind::Exec,
                    ThreadSourceKind::AppServer,
                    ThreadSourceKind::SubAgent,
                    ThreadSourceKind::Scheduled,
                    ThreadSourceKind::Unknown,
                ]),
                archived: archived.then_some(true),
                ..Default::default()
            })
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        threads.extend(page.data);
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => return Ok(threads),
        }
    }
}

/// A thread id: a UUID, as Koda makes them, which Codex also passes
/// through without a lookup.
pub fn is_full_id(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// The one id among `ids` that `typed` is, or starts.
pub fn pick<'a>(typed: &str, ids: impl Iterator<Item = &'a str>) -> anyhow::Result<&'a str> {
    let matches: Vec<&str> = ids.filter(|id| id.starts_with(typed)).collect();
    if let Some(exact) = matches.iter().find(|id| **id == typed) {
        return Ok(exact);
    }
    match matches[..] {
        [only] => Ok(only),
        [] => Err(not_found(typed, &[])),
        _ => anyhow::bail!("'{typed}' matches more than one thread; give more of the id."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "28545aaa-0000-4000-8000-000000000001";
    const B: &str = "28545bbb-0000-4000-8000-000000000002";

    #[test]
    fn last_is_the_latest_activity_and_skips_empty_threads_and_sub_agents() {
        let from = |source: &str, id: &str, updated_at: i64, preview: &str| {
            serde_json::from_value::<Thread>(serde_json::json!({
                "id": id, "preview": preview, "createdAt": 0, "updatedAt": updated_at,
                "source": source,
            }))
            .unwrap()
        };
        let thread =
            |id: &str, updated_at: i64, preview: &str| from("exec", id, updated_at, preview);
        // Newest first, as `thread/list` gives them.
        let threads = vec![
            thread("empty", 9, ""),
            from("subAgent", "sub-agent", 8, "find it"),
            thread("newer", 5, "hi"),
            thread("busier", 7, "hi"),
            thread("older", 7, "hi"),
        ];
        assert_eq!(last(threads).as_deref(), Some("busier"));
        assert_eq!(last(vec![thread("empty", 9, "")]), None);
    }

    #[test]
    fn a_full_id_needs_no_lookup() {
        assert!(is_full_id(A));
        assert!(!is_full_id("28545aaa"));
        assert!(!is_full_id(&A.replace('-', "x")));
    }

    #[test]
    fn a_prefix_names_the_one_thread_it_starts() {
        let ids = [A, B];
        assert_eq!(pick("28545a", ids.into_iter()).unwrap(), A);
        assert_eq!(pick(B, ids.into_iter()).unwrap(), B);
        let both = pick("28545", ids.into_iter()).unwrap_err().to_string();
        assert!(both.contains("more than one thread"), "{both}");
        // A pid or a typo isn't a thread: say so instead of running without one.
        let none = pick("9999", ids.into_iter()).unwrap_err().to_string();
        assert!(
            none.contains("no thread of this folder matches '9999'"),
            "{none}"
        );
        assert!(none.contains("needs its full id"), "{none}");
        let archived = not_found("28545a", &[B, A]).to_string();
        assert!(
            archived.contains(&format!("koda unarchive {A}")),
            "{archived}"
        );
    }
}
