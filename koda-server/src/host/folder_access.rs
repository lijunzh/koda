//! Which folders are closed to a thread, as the host knows it: the user's list
//! (`[folder_access]` in `config.toml`) with that of the thread's project over
//! it ([`koda_core::closed_folders`]). Both are read anew for each call, so a
//! changed list, or a thread moved to another project, holds from the next one
//! on.
//!
//! The list comes from the host's own config, never from what a client sent for
//! one thread.
//!
//! **What a thread could read is kept with it.** Its conversation can quote any
//! folder that was open to it once, so the store has the folders that were closed
//! in all of its turns, and another thread's model reads it only if that takes in
//! all that is closed to the other. A thread from before such a list was kept
//! counts as one that could read everything.

use std::collections::BTreeMap;
use std::sync::Weak;

use koda_core::closed_folders::{FolderAccess, FolderAccessSource, FolderRules};
use koda_state::db::projects::Project;
use koda_state::thread_store::{ThreadInfo, ThreadStore as _};

use super::Host;

/// [`FolderAccessSource`] for one thread: the host, asked as that thread.
pub(super) struct HostFolders {
    host: Weak<Host>,
    thread_id: String,
}

impl HostFolders {
    pub(super) fn new(host: Weak<Host>, thread_id: String) -> Self {
        Self { host, thread_id }
    }
}

#[async_trait::async_trait]
impl FolderAccessSource for HostFolders {
    async fn rules(&self) -> anyhow::Result<FolderRules> {
        let host = self.host.upgrade();
        let host = host.ok_or_else(|| anyhow::anyhow!("Koda is shutting down."))?;
        let db = &host.context.db;
        let stored = db.get_thread(&self.thread_id).await?;
        let stored = stored.ok_or_else(|| anyhow::anyhow!("this thread isn't stored"))?;
        let rules = host.folder_rules_in(stored.project_id.as_deref()).await?;
        // Before the call, whose result may be the first thing it reads there.
        if let Some(before) = ran_under(&stored)
            && !rules.close_all_of(&before)
        {
            host.keep_rules(&self.thread_id, &before.both(&rules))
                .await?;
        }
        Ok(rules)
    }
}

/// The folders that were closed to `stored` in all its turns, if that is known.
fn ran_under(stored: &ThreadInfo) -> Option<FolderRules> {
    let kept = stored.folder_rules.as_deref()?;
    serde_json::from_str(kept)
        .inspect_err(|e| tracing::warn!("the folder rules of thread {}: {e}", stored.id))
        .ok()
}

/// Whether what `stored` holds may be read by a thread that `rules` hold.
pub(super) fn may_be_read(stored: &ThreadInfo, rules: &FolderRules) -> bool {
    !rules.closes_any() || ran_under(stored).is_some_and(|ran| ran.close_all_of(rules))
}

/// A project's list, as the store has it.
pub(crate) fn listed(project: &Project) -> anyhow::Result<BTreeMap<String, FolderAccess>> {
    let list = project.project.folder_access.iter();
    list.map(|(path, access)| {
        let access = match access.as_str() {
            "open" => FolderAccess::Open,
            "ask" => FolderAccess::Ask,
            "deny" => FolderAccess::Deny,
            other => anyhow::bail!("{path}: {other:?} is none of open, ask and deny"),
        };
        Ok((path.clone(), access))
    })
    .collect()
}

impl Host {
    /// Which folders are closed to the threads of `project`, or to those in none.
    pub(super) async fn folder_rules_in(
        &self,
        project: Option<&str>,
    ) -> anyhow::Result<FolderRules> {
        let everywhere = crate::config_file::load(&self.context.config_file)
            .map_err(|e| anyhow::anyhow!(e.message))?
            .config
            .folder_access;
        let project = match project {
            Some(id) => self.context.db.get_project(id).await?,
            None => None,
        };
        let project = project.as_ref().map(listed).transpose()?;
        FolderRules::new(&everywhere, &project.unwrap_or_default())
    }

    /// Note which folders are closed to thread `id`, which has just been made
    /// and has read nothing yet.
    pub(super) async fn keep_first_rules(&self, id: &str) -> anyhow::Result<()> {
        let stored = self.context.db.get_thread(id).await?;
        let project = stored.and_then(|stored| stored.project_id);
        let rules = self.folder_rules_in(project.as_deref()).await?;
        self.keep_rules(id, &rules).await
    }

    async fn keep_rules(&self, id: &str, rules: &FolderRules) -> anyhow::Result<()> {
        let rules = serde_json::to_string(rules)?;
        self.context.db.set_folder_rules(id, &rules).await
    }
}

#[cfg(test)]
mod tests {
    use super::super::thread_archive::tests::{Bench, cli, says};
    use koda_state::thread_store::{ThreadOrigin, ThreadStore as _};
    use serde_json::{Value, json};

    const SECRET: &str = "SECRET-MARKER-731";

    /// A host with the made-up folders `family` and `club`, both closed by the
    /// user's list, and two projects: Family, which opens the one, and Work.
    struct Folders {
        bench: Bench,
        family: String,
        work: String,
    }

    impl Folders {
        async fn new() -> Self {
            let bench = Bench::new().await;
            for folder in ["family", "club"] {
                std::fs::create_dir(bench.root.join(folder)).unwrap();
                std::fs::write(bench.root.join(folder).join("note.md"), SECRET).unwrap();
            }
            let folders = Self {
                family: project(&bench, "Family", &["family"]).await,
                work: project(&bench, "Work", &[]).await,
                bench,
            };
            folders.list(&[("family", "ask"), ("club", "ask")]);
            folders
        }

        /// Write the user's list.
        fn list(&self, folders: &[(&str, &str)]) {
            let mut text = String::from("[folder_access]\n");
            for (folder, access) in folders {
                let path = self.bench.root.join(folder);
                text.push_str(&format!("{:?} = {access:?}\n", path.display().to_string()));
            }
            std::fs::write(self.bench.root.join("config.toml"), text).unwrap();
        }

        /// Put the caller in `project`.
        async fn move_to(&self, project: Option<&str>) {
            let params = json!({
                "threadId": self.bench.caller, "projectId": project.unwrap_or_default(),
            });
            let moved = self.bench.request("thread/metadata/update", params).await;
            moved.unwrap();
        }

        /// Whether the caller's model gets what is in `folder`.
        async fn reads(&self, folder: &str) -> bool {
            let path = self.bench.root.join(folder).join("note.md");
            let read = self.bench.call("Read", json!({"file_path": path})).await;
            let output = &read.output;
            assert_eq!(read.success, output.contains(SECRET), "{output}");
            read.success
        }
    }

    async fn project(bench: &Bench, name: &str, open: &[&str]) -> String {
        let open = open.iter().map(|folder| {
            let path = bench.root.join(folder).display().to_string();
            (path, json!("open"))
        });
        let access: serde_json::Map<String, Value> = open.collect();
        let new = json!({"name": name, "roots": [], "folderAccess": access});
        let made = bench.request("project/create", new).await.unwrap();
        made["project"]["id"].as_str().unwrap().to_string()
    }

    /// The user's list closes a folder to every thread; a project opens one to
    /// its own. A changed list, a changed project and a thread that is moved hold
    /// from the next call on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_project_opens_a_folder_to_its_own_threads_only() {
        let folders = Folders::new().await;
        for (project, family) in [
            (None, false),
            (Some(&folders.work), false),
            (Some(&folders.family), true),
            (None, false),
        ] {
            folders.move_to(project.map(String::as_str)).await;
            assert_eq!(folders.reads("family").await, family, "{project:?}");
            assert!(!folders.reads("club").await, "{project:?}");
        }
        // Closed for good is closed to every project.
        folders.move_to(Some(&folders.family)).await;
        folders.list(&[("family", "deny")]);
        assert!(!folders.reads("family").await);
        assert!(folders.reads("club").await, "it is on no list now");
        // A project closes a folder that others have open.
        let club = folders.bench.root.join("club").display().to_string();
        let change = json!({"projectId": folders.family, "folderAccess": {(club): "ask"}});
        let changed = folders.bench.request("project/update", change).await;
        changed.unwrap();
        assert!(!folders.reads("club").await);
        folders.move_to(Some(&folders.work)).await;
        assert!(folders.reads("club").await);
    }

    /// A list that can't be read closes everything, and one that names no folder
    /// isn't taken from a client.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_broken_list_opens_nothing() {
        let folders = Folders::new().await;
        let config = folders.bench.root.join("config.toml");
        for text in [
            "[folder_access]\n\"family\" = \"ask\"\n",
            "[folder_access]\n\"/family\" = \"closed\"\n",
            "[folder_access\n",
        ] {
            std::fs::write(&config, text).unwrap();
            let open = json!({"file_path": folders.bench.root.join("config.toml")});
            let read = folders.bench.call("Read", open).await;
            assert!(!read.success, "{text}: {}", read.output);
        }
        for path in ["family", "/v/*", "/"] {
            let new = json!({"name": "Odd", "roots": [], "folderAccess": {(path): "ask"}});
            let refused = folders.bench.request("project/create", new).await;
            assert!(
                refused.unwrap_err().message.contains("folder_access"),
                "{path}"
            );
        }
    }

    /// What is wrong with the list is said as Koda starts: a folder that isn't
    /// there closes nothing, and a path that can't be one closes everything.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_mistake_in_the_list_is_said() {
        let folders = Folders::new().await;
        let said = |file: &koda_config::ConfigFile| {
            let loaded = crate::config_file::load(file).unwrap();
            let warnings = crate::config_file::warnings(file, &loaded).into_iter();
            warnings.map(|warning| warning.summary).collect::<Vec<_>>()
        };
        let file = &folders.bench.host.context.config_file;
        assert_eq!(said(file), Vec::<String>::new());
        folders.list(&[("family", "ask"), ("famly", "ask")]);
        let missing = said(file);
        assert!(
            missing.len() == 1 && missing[0].contains("famly"),
            "{missing:?}"
        );
        let config = folders.bench.root.join("config.toml");
        std::fs::write(config, "[folder_access]\n\"family\" = \"ask\"\n").unwrap();
        let broken = said(file);
        assert!(
            broken.len() == 1 && broken[0].contains("must start with"),
            "{broken:?}"
        );
    }

    /// A thread that could read a folder isn't read by one that can't, wherever
    /// it is now; nor is one of which that isn't known. A copy is as its source.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_thread_that_could_read_more_is_closed_to_the_others() {
        let folders = Folders::new().await;
        let (bench, db) = (&folders.bench, &folders.bench.db);
        let said = [("t1", vec![says("m1", "The okapi is ill.")])];
        // One of the user's, with the caller's words in it, as `start_thread`
        // makes it, in each project and in none.
        let mut threads = Vec::new();
        for project in [None, Some(&folders.work), Some(&folders.family)] {
            let origin = ThreadOrigin {
                project_id: project.cloned(),
                ..cli()
            };
            let id = bench.thread(origin, &said).await;
            bench.host.keep_first_rules(&id).await.unwrap();
            // Only the folders decide here, not the projects.
            db.set_thread_project(&id, None).await.unwrap();
            threads.push(id);
        }
        let old = bench.thread(cli(), &said).await;
        let copy = db
            .fork_thread(&threads[2], "Copy", &bench.root, &cli())
            .await
            .unwrap();
        threads.extend([old, copy]);
        for (project, seen) in [
            (None, [true, true, false, false, false]),
            (Some(&folders.work), [true, true, false, false, false]),
            (Some(&folders.family), [true, true, true, false, true]),
        ] {
            folders.move_to(project.map(String::as_str)).await;
            let found = bench.found(json!({"query": "okapi"})).await;
            for (id, seen) in threads.iter().zip(seen) {
                let read = bench.call("ReadThread", json!({"thread_id": id})).await;
                let output = &read.output;
                assert_eq!(read.success, seen, "{project:?}: {output}");
                assert_eq!(read.success, output.contains("okapi"), "{output}");
                // A copy says nothing that its source, found too, doesn't.
                let found = found.contains(id);
                assert_eq!(found, seen && *id != threads[4], "{project:?}, {id}");
            }
        }
        // With nothing closed every thread is read, as before there was a list.
        folders.list(&[]);
        folders.move_to(None).await;
        for id in &threads {
            let read = bench.call("ReadThread", json!({"thread_id": id})).await;
            assert!(read.success, "{}", read.output);
        }
    }

    /// Once open, always known: a thread that was in the project for one call
    /// is closed to the others when it is out of it again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_call_with_a_folder_open_is_remembered() {
        let folders = Folders::new().await;
        let db = &folders.bench.db;
        let mine = async || db.get_thread(&folders.bench.caller).await.unwrap().unwrap();
        let rules = folders.bench.host.folder_rules_in(None).await.unwrap();
        folders.reads("family").await;
        let before = mine().await;
        // The caller was made before there was a list, and ran with nothing
        // closed.
        assert!(!super::may_be_read(&before, &rules));
        folders
            .bench
            .host
            .keep_first_rules(&before.id)
            .await
            .unwrap();
        folders.reads("family").await;
        assert!(super::may_be_read(&mine().await, &rules));
        folders.move_to(Some(&folders.family)).await;
        folders.reads("family").await;
        folders.move_to(None).await;
        folders.reads("family").await;
        assert!(!super::may_be_read(&mine().await, &rules));
    }

    /// No turn starts in a folder that is closed to the thread.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_thread_doesnt_work_in_a_closed_folder() {
        let folders = Folders::new().await;
        let family = folders.bench.root.join("family");
        let id = folders
            .bench
            .open_at("lm-studio", "http://127.0.0.1:9/v1", &family)
            .await;
        let turn = json!({"threadId": id, "input": [{"type": "text", "text": "Hi"}]});
        let refused = folders.bench.request("turn/start", turn).await;
        let refused = refused.unwrap_err().message;
        assert!(refused.contains("is closed to this thread"), "{refused}");
    }
}
