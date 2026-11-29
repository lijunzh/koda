use super::*;

fn folder() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = memory_root(dir.path());
    prepare(&root).unwrap();
    (dir, root)
}

fn source(id: &str, slug: Option<&str>, summary: &str) -> SummarySource {
    SummarySource {
        session_id: id.to_string(),
        // 2026-11-28 09:05:07 UTC, and a day later.
        created_at: 1_795_856_707,
        updated_at: 1_795_943_107,
        cwd: Some("/work/app".to_string()),
        slug: slug.map(str::to_string),
        summary: summary.to_string(),
    }
}

/// A summary with the first line and headings v2 requires.
fn valid(body: &str) -> String {
    format!(
        "v1\n## User Profile\n{body}\n## User preferences\n\n## General Tips\n\n## What's in Memory\n"
    )
}

fn files(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A session's file is named by when the session was made, four
/// characters of its id and its slug, and holds the header a reader
/// needs, then the summary. The name is safe whatever the slug holds.
#[test]
fn a_summary_file_is_named_and_headed_as_codex_does() {
    let plain = source(
        "0f3c9a52-8f0e-4c3b-9a55-1c2d3e4f5a6b",
        Some("fix-flaky_test"),
        "Fixed it.\n\n",
    );
    let stem = summary_file_stem(&plain);
    assert!(
        stem.starts_with("2026-11-28T09-05-07-") && stem.ends_with("-fix-flaky_test"),
        "{stem}"
    );
    assert_eq!(
        stem.len(),
        "2026-11-28T09-05-07-".len() + 4 + "-fix-flaky_test".len()
    );
    assert_eq!(
        summary_file_text(&plain),
        "session_id: 0f3c9a52-8f0e-4c3b-9a55-1c2d3e4f5a6b\n\
         updated_at: 2026-11-29T09:05:07Z\ncwd: /work/app\n\nFixed it.\n"
    );
    // The same session keeps its name when it is used again; another
    // session made in the same second has another.
    let later = SummarySource {
        updated_at: plain.updated_at + 86_400,
        ..plain.clone()
    };
    assert_eq!(summary_file_stem(&later), stem);
    let other = source(
        "7a1b2c3d-0000-4000-8000-000000000001",
        Some("fix-flaky_test"),
        "x",
    );
    assert_ne!(summary_file_stem(&other), stem);

    for (slug, tail) in [
        (None, ""),
        (Some(""), ""),
        (Some("../../etc/passwd"), "-etc_passwd"),
        (Some("A b/c\\d"), "-a_b_c_d"),
        (Some("--"), ""),
    ] {
        let stem = summary_file_stem(&source("s", slug, "x"));
        let (_, after_hash) = stem.split_at("2026-11-28T09-05-07-".len() + 4);
        assert_eq!(after_hash, tail, "{slug:?}");
        assert!(!stem.contains(['/', '\\', '.']), "{stem}");
    }
    let unknown = SummarySource {
        cwd: None,
        ..source("s\nforged: line", None, "x")
    };
    assert!(
        summary_file_text(&unknown).starts_with("session_id: s forged: line\nupdated_at: "),
        "a header field is one line"
    );
    assert!(summary_file_text(&unknown).contains("\ncwd: unknown\n\n"));
}

/// The folder of per-session files follows what it is given: a file for
/// each session, a changed summary rewritten, an unchanged one left
/// untouched, and the file of a session no longer chosen removed.
#[test]
fn the_summary_files_follow_the_selection() {
    let (_dir, root) = folder();
    let folder = root.join(SUMMARIES_DIR);
    let a = source("session-a", Some("alpha"), "About a.");
    let b = source("session-b", None, "About b.");
    let names = sync_summaries(&root, &[a.clone(), b.clone()]).unwrap();
    assert_eq!(files(&folder), {
        let mut sorted = names.clone();
        sorted.sort();
        sorted
    });
    let path_a = folder.join(&names[0]);
    let path_b = folder.join(&names[1]);
    assert!(
        std::fs::read_to_string(&path_a)
            .unwrap()
            .ends_with("\n\nAbout a.\n")
    );
    let untouched = std::fs::metadata(&path_b).unwrap().modified().unwrap();

    // Something a person put there that isn't a summary file stays.
    std::fs::write(folder.join("README.txt"), "mine").unwrap();
    let a2 = SummarySource {
        summary: "About a, again.".to_string(),
        ..a
    };
    let names = sync_summaries(&root, &[a2, b]).unwrap();
    assert!(
        std::fs::read_to_string(&path_a)
            .unwrap()
            .ends_with("\n\nAbout a, again.\n")
    );
    assert_eq!(
        std::fs::metadata(&path_b).unwrap().modified().unwrap(),
        untouched,
        "an unchanged file isn't rewritten"
    );
    assert_eq!(files(&folder).len(), 3);

    // Session a is no longer chosen: deleted, marked or dropped.
    let b_only = [source("session-b", None, "About b.")];
    sync_summaries(&root, &b_only).unwrap();
    assert_eq!(files(&folder), [names[1].clone(), "README.txt".to_string()]);
    sync_summaries(&root, &[]).unwrap();
    assert_eq!(files(&folder), ["README.txt"]);
}

/// A summary is valid as Codex's v2 says, and each way of not being so
/// is named.
#[test]
fn a_summary_must_have_the_first_line_the_headings_and_the_size() {
    assert!(is_valid_summary(&valid("A Rust developer.")));
    assert!(is_valid_summary(
        "v1\n  ## User Profile  \n## User preferences\n## General Tips\n## What's in Memory"
    ));
    let long = valid(&"x".repeat(MAX_SUMMARY_BYTES));
    let just_under = valid(&"x".repeat(MAX_SUMMARY_BYTES - valid("").len() - 1));
    assert_eq!(just_under.len(), MAX_SUMMARY_BYTES - 1);
    assert!(is_valid_summary(&just_under));
    for (summary, why) in [
        (String::new(), "first line"),
        (valid("x").replacen("v1\n", "", 1), "first line"),
        (valid("x").replacen("v1\n", "v2\n", 1), "first line"),
        (format!("\n{}", valid("x")), "first line"),
        (long, "must be under 10000"),
        (format!("{just_under}x"), "must be under 10000"),
        (
            valid("x").replace("## User Profile", "# User Profile"),
            "`## User Profile`",
        ),
        (
            valid("x").replace("## User preferences\n", ""),
            "`## User preferences`",
        ),
        (
            valid("x").replace("## General Tips", "## General tips"),
            "`## General Tips`",
        ),
        (
            valid("x").replace("## What's in Memory", "## Whats in Memory"),
            "`## What's in Memory`",
        ),
        (
            valid("x").replace("## General Tips", "text ## General Tips"),
            "`## General Tips`",
        ),
    ] {
        assert!(!is_valid_summary(&summary), "{why}");
        let said = why_invalid(&summary).unwrap();
        assert!(said.contains(why), "{why}: {said}");
    }
}

/// A draft replaces the summary only when it is valid; a draft that
/// isn't, or is a link, leaves the summary as it was.
#[test]
fn only_a_valid_draft_replaces_the_summary() {
    let (dir, root) = folder();
    let summary = root.join(SUMMARY_FILE);
    let draft = root.join(DRAFT_FILE);
    std::fs::write(&summary, valid("old")).unwrap();
    assert!(!has_draft(&root));
    assert!(
        publish_draft(&root)
            .unwrap_err()
            .to_string()
            .contains("no memory_summary.draft.md")
    );

    std::fs::write(&draft, "not a summary").unwrap();
    assert!(has_draft(&root));
    let error = format!("{:#}", publish_draft(&root).unwrap_err());
    assert!(
        error.contains("not a valid memory summary: its first line"),
        "{error}"
    );
    assert_eq!(std::fs::read_to_string(&summary).unwrap(), valid("old"));

    #[cfg(unix)]
    {
        std::fs::remove_file(&draft).unwrap();
        let outside = dir.path().join("outside.md");
        std::fs::write(&outside, valid("from outside")).unwrap();
        std::os::unix::fs::symlink(&outside, &draft).unwrap();
        let error = format!("{:#}", publish_draft(&root).unwrap_err());
        assert!(error.contains("symbolic link"), "{error}");
        assert_eq!(std::fs::read_to_string(&summary).unwrap(), valid("old"));
        std::fs::remove_file(&draft).unwrap();
    }
    let _ = &dir;

    std::fs::write(&draft, valid("new")).unwrap();
    publish_draft(&root).unwrap();
    assert_eq!(std::fs::read_to_string(&summary).unwrap(), valid("new"));
    assert!(!has_draft(&root));
    assert_eq!(validate_summary(&root, SUMMARY_FILE).unwrap(), valid("new"));
    assert_eq!(files(&root), [SUMMARY_FILE, SUMMARIES_DIR]);
}

/// Getting the folder ready removes what isn't memory: links, wherever
/// they point, and what an earlier run left. A folder that is itself a
/// link is refused.
#[cfg(unix)]
#[test]
fn preparing_removes_links_and_what_a_run_left() {
    let (dir, root) = folder();
    let outside = dir.path().join("outside.txt");
    std::fs::write(&outside, "outside").unwrap();
    std::fs::write(root.join(SUMMARY_FILE), valid("kept")).unwrap();
    std::fs::write(root.join(DIFF_FILE), "old diff").unwrap();
    std::fs::write(root.join(DRAFT_FILE), valid("stale draft")).unwrap();
    std::fs::write(root.join("memory_summary.md.tmp"), "half").unwrap();
    std::fs::write(root.join(SUMMARIES_DIR).join("x.md.tmp"), "half").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("link.md")).unwrap();
    std::os::unix::fs::symlink(dir.path(), root.join(SUMMARIES_DIR).join("up")).unwrap();

    assert_eq!(remove_symlinks(&root).unwrap(), 2);
    std::os::unix::fs::symlink(&outside, root.join("link.md")).unwrap();
    prepare(&root).unwrap();
    assert_eq!(files(&root), [SUMMARY_FILE, SUMMARIES_DIR]);
    assert!(files(&root.join(SUMMARIES_DIR)).is_empty());
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside");
    assert_eq!(remove_symlinks(&root).unwrap(), 0);

    let linked = dir.path().join("linked_root");
    std::os::unix::fs::symlink(&root, &linked).unwrap();
    let error = prepare(&linked).unwrap_err().to_string();
    assert!(error.contains("is a symbolic link"), "{error}");
}

/// One consolidation holds the folder at a time: a second is told it is
/// busy, at once, until the first lets go. The lock is beside the
/// folder, not in it.
#[test]
fn the_folder_is_held_by_one_consolidation_at_a_time() {
    let (dir, root) = folder();
    let held = WorkspaceLock::try_acquire(&root).unwrap();
    let busy = WorkspaceLock::try_acquire(&root).unwrap_err();
    assert_eq!(busy.kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(
        WorkspaceLock::path(&root),
        dir.path().join("memories_v2.lock")
    );
    assert!(WorkspaceLock::path(&root).is_file());
    assert_eq!(files(&root), [SUMMARIES_DIR], "nothing of it in the folder");
    drop(held);
    // Free again, once any child process another test's thread was
    // starting at that moment has let go of its copy of the lock's file.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while let Err(busy) = WorkspaceLock::try_acquire(&root) {
        assert_eq!(busy.kind(), std::io::ErrorKind::WouldBlock);
        assert!(std::time::Instant::now() < deadline, "still held");
        std::thread::yield_now();
    }
}

/// The diff file lists what changed and carries the diff; with nothing
/// changed it says so.
#[test]
fn the_diff_file_lists_what_changed() {
    let (_dir, root) = folder();
    write_diff_file(&root, &BaselineDiff::default()).unwrap();
    let none = std::fs::read_to_string(root.join(DIFF_FILE)).unwrap();
    assert!(none.ends_with("## Status\n- none\n"), "{none}");
    let diff = BaselineDiff {
        changes: vec![
            crate::baseline::Change {
                status: 'A',
                path: "session_summaries/a.md".into(),
            },
            crate::baseline::Change {
                status: 'D',
                path: "session_summaries/b.md".into(),
            },
        ],
        unified_diff: "+about a\n-about b".into(),
    };
    write_diff_file(&root, &diff).unwrap();
    let text = std::fs::read_to_string(root.join(DIFF_FILE)).unwrap();
    assert!(
        text.ends_with(
            "## Status\n- A session_summaries/a.md\n- D session_summaries/b.md\n\n\
             ## Diff\n\n```diff\n+about a\n-about b\n```\n"
        ),
        "{text}"
    );
}
