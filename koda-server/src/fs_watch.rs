//! `fs/watch` and `fs/unwatch`, as Codex's app-server serves them
//! (`app-server/src/fs_watch.rs`, read at `ae78265f08`), for the desktop
//! app's Files pane: tell the connection when a file, or what is directly in
//! a folder, changes.
//!
//! - **Codex's rules:** one connection's watches, named by the client's
//!   `watchId` (a second watch with the same id is refused, an unknown one
//!   unwatches quietly); not recursive; changes gathered for 200 ms into one
//!   `fs/changed` with the paths sorted, in the spelling the watch asked for;
//!   no `fs/changed` after `fs/unwatch` answers; a closed connection's
//!   watches end.
//! - **Simpler than Codex's watcher:** each watch has its own OS watch. A
//!   file is watched through its folder, so a file saved by renaming a new
//!   copy over it (as editors save) is still followed; a path that doesn't
//!   exist yet is watched the same way, while its folder exists. Codex also
//!   follows a path whose folders don't exist yet, through the nearest one
//!   that does; Koda refuses that (`codex-deviations.toml`).

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use koda_protocol::fs::{
    FsChangedNotification, FsUnwatchParams, FsUnwatchResponse, FsWatchParams, FsWatchResponse,
};
use koda_protocol::rpc::{ErrorObject, codes};
use notify::Watcher as _;
use tokio::sync::{mpsc, oneshot};

use crate::command_exec::Send;

/// Codex's `FS_CHANGED_NOTIFICATION_DEBOUNCE`.
const DEBOUNCE: Duration = Duration::from_millis(200);

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

/// One watch: its OS watch, and how to stop its sender.
struct Watch {
    _os: notify::RecommendedWatcher,
    stop: oneshot::Sender<oneshot::Sender<()>>,
}

/// What a watch reports, in the paths the OS gives and the one asked for.
#[derive(Clone)]
enum Target {
    /// A folder: itself and what is directly in it.
    Folder { asked: PathBuf, real: PathBuf },
    /// A file, or a path not there yet: that path alone.
    Path { asked: PathBuf, real: PathBuf },
}

impl Target {
    /// The path to report for an event on `event`, if it is the watch's.
    fn reported(&self, event: &Path) -> Option<PathBuf> {
        match self {
            Target::Folder { asked, real } => [real, asked].into_iter().find_map(|root| {
                if event == root {
                    Some(asked.clone())
                } else if event.parent() == Some(root.as_path()) {
                    event.file_name().map(|name| asked.join(name))
                } else {
                    None
                }
            }),
            Target::Path { asked, real } => {
                (event == real || event == asked).then(|| asked.clone())
            }
        }
    }
}

/// One connection's watches.
#[derive(Default)]
pub(crate) struct FsWatches {
    watches: Mutex<HashMap<String, Watch>>,
}

impl FsWatches {
    /// `fs/watch`: changes go to the connection through `send`.
    pub(crate) fn watch(
        &self,
        params: FsWatchParams,
        send: Send,
    ) -> Result<FsWatchResponse, ErrorObject> {
        let asked = PathBuf::from(&params.path);
        if !asked.is_absolute() {
            return Err(invalid("fs/watch needs an absolute path"));
        }
        if self.lock().contains_key(&params.watch_id) {
            return Err(invalid(format!(
                "watchId already exists: {}",
                params.watch_id
            )));
        }
        // A folder is watched itself; a file, or a path not there yet,
        // through its folder.
        let (target, os_path) = if asked.is_dir() {
            let real = asked.canonicalize().unwrap_or_else(|_| asked.clone());
            (
                Target::Folder {
                    asked: asked.clone(),
                    real,
                },
                asked.clone(),
            )
        } else {
            let (Some(folder), Some(name)) = (asked.parent(), asked.file_name()) else {
                return Err(invalid("fs/watch needs a file or a folder"));
            };
            if !folder.is_dir() {
                return Err(invalid(format!(
                    "{} doesn't exist: fs/watch takes a path whose folder exists",
                    folder.display()
                )));
            }
            let real = folder
                .canonicalize()
                .unwrap_or_else(|_| folder.to_path_buf())
                .join(name);
            (
                Target::Path {
                    asked: asked.clone(),
                    real,
                },
                folder.to_path_buf(),
            )
        };

        let (events, mut changed) = mpsc::unbounded_channel::<PathBuf>();
        let mut os = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            if matches!(
                event.kind,
                notify::EventKind::Create(_)
                    | notify::EventKind::Modify(_)
                    | notify::EventKind::Remove(_)
            ) {
                for path in event.paths {
                    let _ = events.send(path);
                }
            }
        })
        .map_err(|e| ErrorObject::new(codes::INTERNAL_ERROR, format!("can't watch: {e}")))?;
        os.watch(&os_path, notify::RecursiveMode::NonRecursive)
            .map_err(|e| invalid(format!("can't watch {}: {e}", os_path.display())))?;

        let (stop, mut stopped) = oneshot::channel::<oneshot::Sender<()>>();
        let watch_id = params.watch_id.clone();
        tokio::spawn(async move {
            loop {
                // The first change, then what follows it for a moment.
                let first = tokio::select! {
                    biased;
                    done = &mut stopped => { let _ = done.map(|d| d.send(())); return; }
                    path = changed.recv() => match path { Some(path) => path, None => return },
                };
                let mut paths = BTreeSet::new();
                paths.extend(target.reported(&first));
                let deadline = tokio::time::Instant::now() + DEBOUNCE;
                loop {
                    tokio::select! {
                        biased;
                        done = &mut stopped => { let _ = done.map(|d| d.send(())); return; }
                        _ = tokio::time::sleep_until(deadline) => break,
                        path = changed.recv() => match path {
                            Some(path) => paths.extend(target.reported(&path)),
                            None => return,
                        },
                    }
                }
                if !paths.is_empty() {
                    send(changed_line(&watch_id, paths));
                }
            }
        });
        self.lock().insert(params.watch_id, Watch { _os: os, stop });
        Ok(FsWatchResponse { path: params.path })
    }

    /// `fs/unwatch`: the id is free at once; the answer comes once no
    /// `fs/changed` for it can follow.
    pub(crate) fn unwatch(
        &self,
        params: FsUnwatchParams,
    ) -> impl std::future::Future<Output = Result<FsUnwatchResponse, ErrorObject>> + 'static {
        let watch = self.lock().remove(&params.watch_id);
        async move {
            if let Some(watch) = watch {
                let (done, wait) = oneshot::channel();
                if watch.stop.send(done).is_ok() {
                    let _ = wait.await;
                }
            }
            Ok(FsUnwatchResponse {})
        }
    }

    /// The connection closed: its watches end.
    pub(crate) fn stop_all(&self) {
        self.lock().clear();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Watch>> {
        self.watches.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The `fs/changed` line for `paths`.
fn changed_line(watch_id: &str, paths: BTreeSet<PathBuf>) -> String {
    let notification = koda_protocol::ServerNotification::FsChanged(FsChangedNotification {
        watch_id: watch_id.to_string(),
        changed_paths: paths
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    });
    crate::events::Outgoing::Notification(notification)
        .to_json()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn collect() -> (Send, Arc<Mutex<Vec<serde_json::Value>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let into = Arc::clone(&seen);
        let send: Send = Arc::new(move |line: String| {
            into.lock()
                .unwrap()
                .push(serde_json::from_str(&line).unwrap());
        });
        (send, seen)
    }

    /// The `changedPaths` of every `fs/changed` so far, for `id`.
    fn changes(seen: &Mutex<Vec<serde_json::Value>>, id: &str) -> Vec<Vec<String>> {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|l| l["method"] == "fs/changed" && l["params"]["watchId"] == id)
            .map(|l| {
                l["params"]["changedPaths"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| p.as_str().unwrap().to_string())
                    .collect()
            })
            .collect()
    }

    async fn wait_until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..150 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("never saw {what}");
    }

    fn watch(dir: &Path, id: &str) -> FsWatchParams {
        FsWatchParams {
            watch_id: id.into(),
            path: dir.display().to_string(),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_folder_reports_what_changes_directly_in_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let watches = FsWatches::default();
        let (send, seen) = collect();
        let answer = watches.watch(watch(dir.path(), "w"), send).unwrap();
        assert_eq!(answer.path, dir.path().display().to_string());
        // Give the OS watch a moment to start (FSEvents starts late).
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::write(dir.path().join("a.txt"), "one").unwrap();
        std::fs::write(dir.path().join("b.txt"), "two").unwrap();
        std::fs::write(dir.path().join("sub/deep.txt"), "not reported").unwrap();
        let a = dir.path().join("a.txt").display().to_string();
        let b = dir.path().join("b.txt").display().to_string();
        wait_until("a.txt and b.txt", || {
            let all: Vec<String> = changes(&seen, "w").concat();
            all.contains(&a) && all.contains(&b)
        })
        .await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        let all = changes(&seen, "w");
        // Gathered: both writes in one notification, sorted, in the
        // spelling asked for, and nothing from the folder inside.
        assert!(
            all.iter()
                .any(|paths| paths.contains(&a) && paths.contains(&b)),
            "{all:?}"
        );
        for paths in &all {
            let mut sorted = paths.clone();
            sorted.sort();
            assert_eq!(&sorted, paths);
            assert!(paths.iter().all(|p| !p.contains("deep.txt")), "{all:?}");
            assert!(
                paths
                    .iter()
                    .all(|p| p.starts_with(&dir.path().display().to_string())),
                "{all:?}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_is_followed_through_a_save_that_replaces_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.md");
        std::fs::write(&file, "v1").unwrap();
        let watches = FsWatches::default();
        let (send, seen) = collect();
        watches.watch(watch(&file, "f"), send).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        // An editor's save: a new copy renamed over it.
        std::fs::write(dir.path().join(".notes.md.tmp"), "v2").unwrap();
        std::fs::rename(dir.path().join(".notes.md.tmp"), &file).unwrap();
        let path = file.display().to_string();
        wait_until("the save", || changes(&seen, "f").concat().contains(&path)).await;
        let before = changes(&seen, "f").len();
        std::fs::write(&file, "v3").unwrap();
        wait_until("the second save", || changes(&seen, "f").len() > before).await;
        // A neighbour is not this watch's.
        assert!(
            changes(&seen, "f").concat().iter().all(|p| p == &path),
            "{:?}",
            changes(&seen, "f")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ids_are_one_connections_and_unwatch_ends_the_reports() {
        let dir = tempfile::tempdir().unwrap();
        let watches = FsWatches::default();
        let (send, seen) = collect();
        watches
            .watch(watch(dir.path(), "w"), Arc::clone(&send))
            .unwrap();
        let again = watches.watch(watch(dir.path(), "w"), Arc::clone(&send));
        assert!(again.unwrap_err().message.contains("already exists"));
        assert!(
            watches
                .watch(watch(Path::new("relative"), "r"), Arc::clone(&send))
                .is_err()
        );
        assert!(
            watches
                .watch(
                    watch(&dir.path().join("no/such/file"), "m"),
                    Arc::clone(&send)
                )
                .is_err()
        );
        watches
            .unwatch(FsUnwatchParams {
                watch_id: "w".into(),
            })
            .await
            .unwrap();
        // Unknown ids unwatch quietly, as Codex's.
        watches
            .unwatch(FsUnwatchParams {
                watch_id: "w".into(),
            })
            .await
            .unwrap();
        std::fs::write(dir.path().join("after.txt"), "x").unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(changes(&seen, "w").is_empty(), "{:?}", changes(&seen, "w"));
        // The id is free again.
        watches.watch(watch(dir.path(), "w"), send).unwrap();
        watches.stop_all();
        assert!(watches.lock().is_empty());
    }
}
