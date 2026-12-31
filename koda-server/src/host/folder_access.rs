//! Which folders are closed to a thread, as the host knows it: the user's list
//! (`[folder_access]` in `config.toml`) with that of the thread's project over
//! it ([`koda_core::closed_folders`]). Both are read anew for each call, so a
//! changed list, or a thread moved to another project, holds from the next one
//! on.
//!
//! The list comes from the host's own config, never from what a client sent for
//! one thread.
//!
//! What a thread has read stays readable to the others, as in Codex.

use std::collections::BTreeMap;
use std::sync::Weak;

use koda_core::closed_folders::{FolderAccess, FolderAccessSource, FolderRules, Opened};
use koda_state::db::projects::Project;
use koda_state::thread_store::ThreadStore as _;

use super::Host;

/// [`FolderAccessSource`] for one thread: the host, asked as that thread.
pub(super) struct HostFolders {
    host: Weak<Host>,
    thread_id: String,
    opened: Opened,
}

impl HostFolders {
    pub(super) fn new(host: Weak<Host>, thread_id: String) -> Self {
        Self {
            host,
            thread_id,
            opened: Opened::default(),
        }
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
        Ok(rules.opening(&self.opened))
    }

    fn opened(&self) -> &Opened {
        &self.opened
    }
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
    /// The user's list. A config file that can't be read closes everything, unless
    /// it plainly has no list, now or before: a mistake elsewhere in it is no
    /// reason to stop a thread that has nothing closed.
    fn listed_everywhere(&self) -> anyhow::Result<BTreeMap<String, FolderAccess>> {
        use std::sync::atomic::Ordering::Relaxed;
        let file = &self.context.config_file;
        match crate::config_file::load(file) {
            Ok(loaded) => {
                let list = loaded.config.folder_access;
                self.has_folder_list.store(!list.is_empty(), Relaxed);
                Ok(list)
            }
            Err(e) => {
                let text = std::fs::read_to_string(file.path());
                let none = text.is_ok_and(|text| !text.contains("folder_access"));
                match none && !self.has_folder_list.load(Relaxed) {
                    true => Ok(BTreeMap::new()),
                    false => Err(anyhow::anyhow!(e.message)),
                }
            }
        }
    }

    /// Which folders are closed to the threads of `project`, or to those in none.
    pub(super) async fn folder_rules_in(
        &self,
        project: Option<&str>,
    ) -> anyhow::Result<FolderRules> {
        let everywhere = self.listed_everywhere()?;
        let project = match project {
            Some(id) => self.context.db.get_project(id).await?,
            None => None,
        };
        let project = project.as_ref().map(listed).transpose()?;
        FolderRules::new(&everywhere, &project.unwrap_or_default())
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
        // Another mistake stops nothing where there never was a list.
        let bench = Bench::new().await;
        let config = bench.root.join("config.toml");
        std::fs::write(&config, "[tui\n").unwrap();
        let read = bench.call("Read", json!({"file_path": config})).await;
        assert!(read.success, "{}", read.output);
        // One that had a list and lost it to such a mistake keeps everything shut.
        std::fs::write(&config, "[folder_access]\n\"/v\" = \"ask\"\n").unwrap();
        bench.call("Read", json!({"file_path": config})).await;
        std::fs::write(&config, "[tui\n").unwrap();
        let read = bench.call("Read", json!({"file_path": config})).await;
        assert!(!read.success, "{}", read.output);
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

    /// What a thread has read is no secret from the others, as in Codex: also one
    /// from a project that opens the folder, and one from before there was a list.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_thread_that_could_read_more_is_open_to_the_others() {
        let folders = Folders::new().await;
        let bench = &folders.bench;
        let said = [("t1", vec![says("m1", "The okapi is ill.")])];
        let change = json!({"projectId": folders.family, "openToOthers": true});
        bench.request("project/update", change).await.unwrap();
        for project in [None, Some(&folders.family)] {
            let origin = ThreadOrigin {
                project_id: project.cloned(),
                ..cli()
            };
            let id = bench.thread(origin, &said).await;
            let found = bench.found(json!({"query": "okapi"})).await;
            assert!(found.contains(&id), "{project:?}: {found:?}");
            let read = bench.call("ReadThread", json!({"thread_id": id})).await;
            assert!(read.output.contains("okapi"), "{}", read.output);
        }
    }

    /// A job of a project that opens a folder isn't changed or run from a thread
    /// that has it closed: its runs would read the folder for that. And no memory
    /// is made of a thread whose project is closed to the others.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_job_reads_no_closed_folder_for_another_thread() {
        let folders = Folders::new().await;
        let (host, db) = (&folders.bench.host, &folders.bench.db);
        let origin = ThreadOrigin {
            project_id: Some(folders.family.clone()),
            ..cli()
        };
        let maker = db
            .create_thread_from("default", &folders.bench.root, &origin)
            .await
            .unwrap();
        let new = koda_state::db::jobs::NewJob {
            name: "Weekly".into(),
            prompt: "Look for it.".into(),
            description: None,
            until: None,
            request: None,
            schedule: koda_state::db::jobs::JobSchedule::Cron("0 9 * * *".into()),
            next_run_at: Some(4_000_000_000),
            thread_id: None,
            created_by: Some(maker.clone()),
            folder: folders.bench.root.to_string_lossy().into_owned(),
            provider: "lm-studio".into(),
            base_url: None,
            model: "stub".into(),
            effort: None,
        };
        let job = db.create_job(new, 0).await.unwrap().id;
        let job = crate::jobs::read(db, &job).await.unwrap().job;
        let caller = &folders.bench.caller;
        for (project, may) in [(None, false), (Some(&folders.family), true)] {
            folders.move_to(project.map(String::as_str)).await;
            let changed = host.may_change(caller, &job).await;
            assert_eq!(changed.is_ok(), may, "{project:?}: {changed:?}");
        }
        for open in [false, true] {
            let change = json!({"projectId": folders.family, "openToOthers": open});
            let changed = folders.bench.request("project/update", change).await;
            changed.unwrap();
            let stored = db.get_thread(&maker).await.unwrap().unwrap();
            assert_eq!(host.open_to_others(&stored).await.unwrap(), open);
        }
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
