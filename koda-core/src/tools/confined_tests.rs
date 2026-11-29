//! A confined registry ([`ToolRegistry::confined`]): what it runs, and
//! what it refuses before anything of the call happens.

use super::*;
use serde_json::json;
use tempfile::TempDir;

const TOOLS: [&str; 5] = ["Read", "Write", "Edit", "Glob", "Grep"];

/// A folder to be confined to, with a file to read, a file under a
/// hidden name, and a file beside the folder that holds a secret.
fn bench() -> (TempDir, PathBuf, ToolRegistry) {
    let dir = TempDir::new().unwrap();
    let root = dir.path().canonicalize().unwrap().join("memory");
    std::fs::create_dir_all(root.join("summaries")).unwrap();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join("summaries/one.md"), "the inside line\n").unwrap();
    std::fs::write(root.join(".git/config"), "the hidden line\n").unwrap();
    std::fs::write(
        root.parent().unwrap().join("secret.md"),
        "the outside line\n",
    )
    .unwrap();
    let tools: Vec<String> = TOOLS.iter().map(|tool| tool.to_string()).collect();
    let registry = ToolRegistry::new(root.clone(), 100_000)
        .confined(&tools, &[".git"], &["draft.md"])
        .unwrap();
    (dir, root, registry)
}

async fn run(registry: &ToolRegistry, name: &str, args: serde_json::Value) -> ToolResult {
    registry.execute(name, &args.to_string(), None, None).await
}

/// Every file under `dir`, with its text, so a test can say nothing
/// changed.
fn snapshot(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() && !path.is_symlink() {
                folders.push(path);
            } else {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                files.push((path, text));
            }
        }
    }
    files.sort();
    files
}

/// Only the file tools can be confined: a registry asked to confine a
/// command, a fetch or a sub-agent is not made.
#[test]
fn only_file_tools_can_be_confined() {
    let dir = TempDir::new().unwrap();
    for tool in ["Bash", "WebFetch", "InvokeAgent", "List", "MemoryWrite"] {
        let tools = vec!["Read".to_string(), tool.to_string()];
        let Err(refused) =
            ToolRegistry::new(dir.path().to_path_buf(), 100_000).confined(&tools, &[], &[])
        else {
            panic!("{tool} was confined");
        };
        assert_eq!(
            refused.to_string(),
            format!("{tool} can't be confined to a folder")
        );
    }
}

/// Every tool Koda has but the agent's five is refused by name, whatever
/// the model was offered: a command isn't run, nothing is fetched, no
/// agent is started, no note is written.
#[tokio::test]
async fn every_other_tool_is_refused_before_it_runs() {
    let (dir, root, registry) = bench();
    let before = snapshot(dir.path());
    let marker = root.parent().unwrap().join("ran");
    let others: Vec<String> = registry
        .all_builtin_tool_names()
        .into_iter()
        .filter(|name| !TOOLS.contains(&name.as_str()))
        .collect();
    for expected in ["Bash", "WebFetch", "WebSearch", "List", "MemoryWrite"] {
        assert!(others.iter().any(|name| name == expected), "{expected}");
    }
    for name in others.iter().map(String::as_str).chain(["InvokeAgent"]) {
        let args = match name {
            "Bash" => json!({"command": format!("touch {}", marker.display())}),
            "WebFetch" => json!({"url": "http://127.0.0.1:9/"}),
            "List" => json!({"path": root.parent().unwrap()}),
            "MemoryWrite" => json!({"fact": "remember this"}),
            _ => json!({}),
        };
        let result = run(&registry, name, args.clone()).await;
        assert!(!result.success, "{name} ran: {}", result.output);
        let expected = format!(
            "Error: {name} is not available to this agent. Its tools are Read, Write, Edit, \
             Glob, Grep, in {} only.",
            root.display()
        );
        assert_eq!(result.output, expected);
        assert_eq!(
            registry.refusal(name, &args.to_string()),
            Some(expected["Error: ".len()..].to_string()),
            "the loop asks the same question before it dispatches"
        );
    }
    assert!(!marker.exists(), "the command ran");
    assert_eq!(snapshot(dir.path()), before, "something was written");
}

/// The agent's own tools are refused wherever a path leaves the folder,
/// goes under a hidden name, is a link, or isn't a file it writes; each
/// refusal says why, and nothing on disk changes.
#[tokio::test]
async fn a_path_outside_hidden_linked_or_not_writable_is_refused() {
    let (dir, root, registry) = bench();
    let outside = root.parent().unwrap().join("secret.md");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, root.join("link.md")).unwrap();
        std::os::unix::fs::symlink(root.parent().unwrap(), root.join("up")).unwrap();
    }
    let before = snapshot(dir.path());
    let outside = outside.display().to_string();
    let cases = [
        ("Read", json!({"file_path": outside}), "is outside"),
        ("Read", json!({"path": outside}), "is outside"),
        ("Read", json!({"file_path": "../secret.md"}), "is outside"),
        (
            "Read",
            json!({"file_path": "summaries/../../secret.md"}),
            "is outside",
        ),
        (
            "Read",
            json!({"file_path": ".git/config"}),
            "is not this agent's to open",
        ),
        #[cfg(unix)]
        (
            "Read",
            json!({"file_path": "link.md"}),
            "is a symbolic link",
        ),
        #[cfg(unix)]
        ("Read", json!({"file_path": "up/secret.md"}), "is outside"),
        (
            "Write",
            json!({"file_path": outside, "content": "x"}),
            "is outside",
        ),
        (
            "Write",
            json!({"file_path": "../new.md", "content": "x"}),
            "is outside",
        ),
        (
            "Write",
            json!({"file_path": "summaries/one.md", "content": "x", "overwrite": true}),
            "may not be changed",
        ),
        (
            "Write",
            json!({"file_path": "other.md", "content": "x"}),
            "may not be changed",
        ),
        (
            "Write",
            json!({"file_path": ".git/config", "content": "x", "overwrite": true}),
            "is not this agent's to open",
        ),
        (
            "Edit",
            json!({"file_path": "summaries/one.md", "old_str": "inside", "new_str": "x"}),
            "may not be changed",
        ),
        (
            "Edit",
            json!({"file_path": outside, "old_str": "outside", "new_str": "x"}),
            "is outside",
        ),
        (
            "Glob",
            json!({"pattern": "*.md", "path": root.parent().unwrap()}),
            "is outside",
        ),
        (
            "Glob",
            json!({"pattern": "../*.md"}),
            "leaves the folder it searches",
        ),
        (
            "Glob",
            json!({"pattern": format!("{}/*.md", root.parent().unwrap().display())}),
            "leaves the folder it searches",
        ),
        (
            "Glob",
            json!({"pattern": "*", "path": ".git"}),
            "is not this agent's to open",
        ),
        (
            "Grep",
            json!({"pattern": "line", "path": root.parent().unwrap()}),
            "is outside",
        ),
        (
            "Grep",
            json!({"pattern": "line", "path": ".git"}),
            "is not this agent's to open",
        ),
    ];
    for (name, args, why) in cases {
        let result = run(&registry, name, args.clone()).await;
        assert!(!result.success, "{name} {args} ran: {}", result.output);
        assert!(
            result
                .output
                .starts_with(&format!("Error: {name} refused: "))
                && result.output.contains(why),
            "{name} {args}: {}",
            result.output
        );
        assert!(
            !result.output.contains("the outside line")
                && !result.output.contains("the hidden line"),
            "{name} {args} told what it may not read: {}",
            result.output
        );
        assert!(registry.refusal(name, &args.to_string()).is_some());
    }
    assert_eq!(snapshot(dir.path()), before, "something was written");
}

/// Inside the folder the tools work: files are read and searched, the one
/// writable file is written and edited, and a search neither lists nor
/// reads what is hidden, linked or outside.
#[tokio::test]
async fn inside_the_folder_the_file_tools_work() {
    let (_dir, root, registry) = bench();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        root.parent().unwrap().join("secret.md"),
        root.join("link.md"),
    )
    .unwrap();

    let read = run(&registry, "Read", json!({"file_path": "summaries/one.md"})).await;
    assert!(
        read.success && read.output.contains("the inside line"),
        "{}",
        read.output
    );
    let by_full_path = root.join("summaries/one.md").display().to_string();
    let read = run(&registry, "Read", json!({"file_path": by_full_path})).await;
    assert!(read.success, "{}", read.output);

    let globbed = run(&registry, "Glob", json!({"pattern": "**/*"})).await;
    assert!(globbed.success, "{}", globbed.output);
    assert!(globbed.output.contains("one.md"), "{}", globbed.output);
    for hidden in ["config", "link.md", "secret.md"] {
        assert!(!globbed.output.contains(hidden), "{}", globbed.output);
    }

    let found = run(
        &registry,
        "Grep",
        json!({"pattern": "the \\w+ line", "output_mode": "content"}),
    )
    .await;
    assert!(found.success, "{}", found.output);
    assert!(found.output.contains("the inside line"), "{}", found.output);
    for line in ["the hidden line", "the outside line"] {
        assert!(!found.output.contains(line), "{}", found.output);
    }

    let written = run(
        &registry,
        "Write",
        json!({"file_path": "draft.md", "content": "v1\nfirst\n"}),
    )
    .await;
    assert!(written.success, "{}", written.output);
    let edited = run(
        &registry,
        "Edit",
        json!({"file_path": "draft.md", "old_str": "first", "new_str": "second"}),
    )
    .await;
    assert!(edited.success, "{}", edited.output);
    assert_eq!(
        std::fs::read_to_string(root.join("draft.md")).unwrap(),
        "v1\nsecond\n"
    );
    for (name, args) in [
        ("Read", json!({"file_path": "summaries/one.md"})),
        ("Write", json!({"file_path": "draft.md", "content": "x"})),
        ("Glob", json!({"pattern": "**/*.md"})),
        ("Grep", json!({"pattern": "line"})),
    ] {
        assert_eq!(registry.refusal(name, &args.to_string()), None, "{name}");
    }
}

/// A registry that isn't confined refuses nothing here.
#[test]
fn a_registry_that_is_not_confined_refuses_nothing() {
    let registry = ToolRegistry::new(PathBuf::from("/home/user/project"), 100_000);
    for name in ["Bash", "Read", "WebFetch", "NoSuchTool"] {
        assert_eq!(
            registry.refusal(name, r#"{"file_path": "/etc/hosts"}"#),
            None
        );
    }
}
