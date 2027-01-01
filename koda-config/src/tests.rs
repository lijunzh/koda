use super::*;
use serde_json::json;

fn file_with(text: &str) -> (tempfile::TempDir, ConfigFile) {
    let dir = tempfile::tempdir().unwrap();
    let file = ConfigFile::in_dir(dir.path());
    std::fs::write(file.path(), text).unwrap();
    (dir, file)
}

fn edit(key_path: &str, value: JsonValue) -> Edit {
    Edit {
        key_path: key_path.to_string(),
        value,
    }
}

fn text(file: &ConfigFile) -> String {
    std::fs::read_to_string(file.path()).unwrap()
}

#[test]
fn a_missing_file_is_an_empty_config() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = ConfigFile::in_dir(dir.path()).load().unwrap();
    assert_eq!(loaded.config, ConfigToml::default());
    assert!(!loaded.exists);
    assert!(loaded.unknown_keys.is_empty());
    assert_eq!(loaded.version, version_of(&toml::Table::new()));
}

#[test]
fn the_file_loads_into_its_typed_form() {
    let (_dir, file) = file_with(
        r#"
model = "claude-opus"
model_provider = "anthropic"

[model_providers.lm-studio]
base_url = "http://192.168.1.20:1234/v1"

[mcp_servers.notes]
command = "notes-mcp"
args = ["--quiet"]
env = { NOTES_KEY = "x" }
required = true
"#,
    );
    let loaded = file.load().unwrap();
    assert!(loaded.exists);
    assert_eq!(loaded.config.model.as_deref(), Some("claude-opus"));
    assert_eq!(loaded.config.model_provider.as_deref(), Some("anthropic"));
    assert_eq!(
        loaded.config.model_providers["lm-studio"]
            .base_url
            .as_deref(),
        Some("http://192.168.1.20:1234/v1")
    );
    let notes = &loaded.config.mcp_servers["notes"];
    assert_eq!(notes.command.as_deref(), Some("notes-mcp"));
    assert_eq!(notes.args, ["--quiet"]);
    assert_eq!(notes.env["NOTES_KEY"], "x");
    assert!(notes.required);
    assert_eq!(
        loaded.key_paths(),
        [
            "mcp_servers.notes.args",
            "mcp_servers.notes.command",
            "mcp_servers.notes.env.NOTES_KEY",
            "mcp_servers.notes.required",
            "model",
            "model_provider",
            "model_providers.lm-studio.base_url",
        ]
    );
}

#[test]
fn a_broken_file_names_the_line() {
    let (_dir, file) = file_with("model = \"x\"\nmodel_provider = \n");
    let err = file.load().unwrap_err().to_string();
    assert!(err.contains("config.toml isn't valid"), "{err}");
    assert!(err.contains("line 2"), "{err}");
}

#[test]
fn a_value_of_the_wrong_type_names_the_line() {
    let (_dir, file) = file_with("model_provider = \"anthropic\"\nmodel = 3\n");
    let err = file.load().unwrap_err().to_string();
    assert!(err.contains("line 2"), "{err}");
}

#[test]
fn unknown_keys_are_loaded_past_and_reported() {
    let (_dir, file) = file_with(
        "modle = \"claude-opus\"\nmodel = \"claude-sonnet\"\n\n[mcp_servers.notes]\ncommand = \"n\"\ntimeout = 5\n",
    );
    let loaded = file.load().unwrap();
    assert_eq!(loaded.config.model.as_deref(), Some("claude-sonnet"));
    assert_eq!(loaded.unknown_keys, ["mcp_servers.notes.timeout", "modle"]);
}

#[test]
fn an_edit_keeps_comments_and_order() {
    let (_dir, file) = file_with(
        "# My Koda settings\nmodel = \"claude-sonnet\" # the daily driver\n\n# Servers\n[mcp_servers.notes]\ncommand = \"notes-mcp\"\n",
    );
    let saved = file
        .edit(
            None,
            &[
                edit("model", json!("claude-opus")),
                edit(
                    "model_providers.anthropic.base_url",
                    json!("https://proxy.example/v1"),
                ),
            ],
        )
        .unwrap();
    let text = text(&file);
    assert!(
        text.starts_with("# My Koda settings\nmodel = \"claude-opus\" # the daily driver\n"),
        "{text}"
    );
    assert!(text.contains("# Servers\n[mcp_servers.notes]"), "{text}");
    assert!(
        text.contains("[model_providers.anthropic]\nbase_url = \"https://proxy.example/v1\""),
        "{text}"
    );
    assert!(
        !text.contains("[model_providers]\n"),
        "an empty parent header: {text}"
    );
    assert_eq!(saved, file.load().unwrap());
}

#[test]
fn a_server_is_written_as_its_own_table() {
    let dir = tempfile::tempdir().unwrap();
    let file = ConfigFile::in_dir(&dir.path().join("koda"));
    let server = json!({
        "command": "notes-mcp",
        "args": ["--quiet"],
        "env": {"NOTES_KEY": "x"},
        "startup_timeout_sec": 10,
    });
    let saved = file
        .edit(None, &[edit("mcp_servers.notes", server)])
        .unwrap();
    let text = text(&file);
    assert!(
        text.contains("[mcp_servers.notes]\ncommand = \"notes-mcp\""),
        "{text}"
    );
    assert!(text.contains("env = { NOTES_KEY = \"x\" }"), "{text}");
    let notes = &saved.config.mcp_servers["notes"];
    assert_eq!(notes.args, ["--quiet"]);
    assert_eq!(notes.startup_timeout_sec, Some(10));
}

#[test]
fn null_removes_a_key_and_the_tables_it_leaves_empty() {
    let (_dir, file) = file_with(
        "model = \"m\"\n\n[model_providers.lm-studio]\nbase_url = \"http://x\"\n\n[mcp_servers.a]\ncommand = \"a\"\n\n[mcp_servers.b]\ncommand = \"b\"\n",
    );
    file.edit(
        None,
        &[
            edit("model_providers.lm-studio.base_url", JsonValue::Null),
            edit("mcp_servers.a", JsonValue::Null),
            edit("model_provider", JsonValue::Null),
        ],
    )
    .unwrap();
    assert_eq!(
        text(&file),
        "model = \"m\"\n\n[mcp_servers.b]\ncommand = \"b\"\n"
    );
}

#[test]
fn removing_the_first_entry_keeps_the_comment_above_it() {
    let (_dir, file) = file_with(
        "# Ask Ann before you change the gateway.\n\n[mcp_servers.foo]\ncommand = \"foo\"\n",
    );
    file.edit(None, &[edit("mcp_servers.foo", JsonValue::Null)])
        .unwrap();
    assert_eq!(text(&file), "# Ask Ann before you change the gateway.\n\n");
}

#[test]
fn removing_the_last_server_keeps_the_comment_above_its_bare_parent_header() {
    let (_dir, file) =
        file_with("# Ask Ann.\n\n[mcp_servers]\n[mcp_servers.foo]\ncommand = \"foo\"\n");
    file.edit(None, &[edit("mcp_servers.foo", JsonValue::Null)])
        .unwrap();
    assert_eq!(text(&file), "# Ask Ann.\n\n");
}

#[test]
fn comments_kept_from_an_emptied_section_stay_in_their_order() {
    for (before, after) in [
        // The section's comment, then its last setting's.
        (
            "# Ask Ann.\n\n[mcp_servers]\n# Old gateway.\n\nfoo = { command = \"foo\" }\n",
            "# Ask Ann.\n\n# Old gateway.\n\n",
        ),
        // Both go above the next section's own comment.
        (
            "# Ask Ann.\n\n[mcp_servers]\n# Old gateway.\n\n[mcp_servers.foo]\ncommand = \"foo\"\n\n# Look.\n[tui]\nx = 1\n",
            "# Ask Ann.\n\n# Old gateway.\n\n# Look.\n[tui]\nx = 1\n",
        ),
        // Another server is left, so the section and its comment stay.
        (
            "# Ask Ann.\n\n[mcp_servers]\n[mcp_servers.foo]\ncommand = \"foo\"\n[mcp_servers.bar]\ncommand = \"bar\"\n",
            "# Ask Ann.\n\n[mcp_servers]\n[mcp_servers.bar]\ncommand = \"bar\"\n",
        ),
        // Directly above the header, which is indented: it goes with it.
        (
            "# Servers.\n  [mcp_servers]\n  [mcp_servers.foo]\n  command = \"foo\"\n",
            "",
        ),
    ] {
        let (_dir, file) = file_with(before);
        file.edit(None, &[edit("mcp_servers.foo", JsonValue::Null)])
            .unwrap();
        assert_eq!(text(&file), after, "{before:?}");
    }

    // The bare header stands below its server.
    let (_dir, file) = file_with(
        "# Foo.\n\n[mcp_servers.foo]\ncommand = \"foo\"\n\n# Servers.\n\n[mcp_servers]\n",
    );
    file.edit(None, &[edit("mcp_servers.foo", JsonValue::Null)])
        .unwrap();
    let left = text(&file);
    let lines: Vec<&str> = left.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(lines, ["# Foo.", "# Servers."], "{left:?}");
}

#[test]
fn removing_an_entry_keeps_the_comment_above_it_however_it_is_written() {
    for (key, before, after) in [
        // Dotted: alone, before another server, and before a section.
        (
            "mcp_servers.foo",
            "# Ask Ann.\n\nmcp_servers.foo.command = \"foo\"\n",
            "# Ask Ann.\n\n",
        ),
        (
            "mcp_servers.foo",
            "# Ask Ann.\n\n# Foo.\nmcp_servers.foo.command = \"foo\"\n# Args.\n\nmcp_servers.foo.args = []\n\n# Bar.\nmcp_servers.bar.command = \"bar\"\n",
            "# Ask Ann.\n\n# Args.\n\n# Bar.\nmcp_servers.bar.command = \"bar\"\n",
        ),
        (
            "mcp_servers.foo",
            "# Ask Ann.\n\nmcp_servers.foo.command = \"foo\"\n\n# Look.\n[tui]\nx = 1\n",
            "# Ask Ann.\n\n# Look.\n[tui]\nx = 1\n",
        ),
        // Inline: the whole section goes, or another server stays in it.
        (
            "mcp_servers.foo",
            "# Ask Ann.\n\nmcp_servers = { foo = { command = \"foo\" } }\n",
            "# Ask Ann.\n\n",
        ),
        (
            "mcp_servers.foo",
            "# Ask Ann.\n\nmcp_servers = { foo = { command = \"foo\" } }\n\nmodel = \"a\"\n",
            "# Ask Ann.\n\nmodel = \"a\"\n",
        ),
        (
            "mcp_servers.foo",
            "# Ask Ann.\n\nmcp_servers = { foo = { command = \"foo\" }, bar = { command = \"bar\" } }\n",
            "# Ask Ann.\n\nmcp_servers = { bar = { command = \"bar\" } }\n",
        ),
        // A quoted name with a dot in it, as a section and as a setting.
        (
            "mcp_servers.a.b",
            "# Ask Ann.\n\n[mcp_servers.\"a.b\"]\ncommand = \"ab\"\n",
            "# Ask Ann.\n\n",
        ),
        (
            "mcp_servers.a.b",
            "[mcp_servers]\n# Ask Ann.\n\n\"a.b\" = { command = \"ab\" }\nc = { command = \"c\" }\n",
            "[mcp_servers]\n# Ask Ann.\n\nc = { command = \"c\" }\n",
        ),
        // A section inside the removed one, below it or without it.
        (
            "mcp_servers.foo",
            "# Foo.\n\n[mcp_servers.foo]\ncommand = \"foo\"\n\n# Ask Ann.\n\n# Its keys.\n[mcp_servers.foo.env]\nK = \"x\"\n\n# Look.\n[tui]\nx = 1\n",
            "# Foo.\n\n# Ask Ann.\n\n# Look.\n[tui]\nx = 1\n",
        ),
        (
            "mcp_servers.foo",
            "# Ask Ann.\n\n[mcp_servers.foo.env]\nK = \"x\"\n",
            "# Ask Ann.\n\n",
        ),
        // Directly above, or on a setting inside the section: it goes too.
        (
            "mcp_servers.foo",
            "# Foo.\nmcp_servers.foo.command = \"foo\"\n",
            "",
        ),
        (
            "mcp_servers.foo",
            "[mcp_servers.foo]\ncommand = \"foo\"\n# Quiet.\n\nargs = []\n",
            "",
        ),
        // Array of tables: comment before a removed entry stops above it,
        // comment separated by a blank line above it stays, direct comment
        // goes with it, and comments inside it don't move.
        (
            "mcp_servers.foo",
            "# Ask Ann.\n\n[mcp_servers.foo]\ncommand = \"foo\"\n\n[[mac_apps.mail.accounts]]\n# Inside.\n\nname = \"work\"\n\n# Look.\n[tui]\nx = 1\n",
            "# Ask Ann.\n\n[[mac_apps.mail.accounts]]\n# Inside.\n\nname = \"work\"\n\n# Look.\n[tui]\nx = 1\n",
        ),
        (
            "mcp_servers.foo",
            "# First.\n\n[mcp_servers.foo]\ncommand = \"foo\"\n\n# Second.\n\n[mcp_servers.foo.env]\nK = \"x\"\n\n[[mac_apps.mail.accounts]]\nname = \"work\"\n",
            "# First.\n\n# Second.\n\n[[mac_apps.mail.accounts]]\nname = \"work\"\n",
        ),
        (
            "mac_apps.mail.accounts",
            "# Ask Ann.\n\n[[mac_apps.mail.accounts]]\nname = \"work\"\n\n[[mac_apps.mail.accounts]]\nname = \"home\"\n",
            "# Ask Ann.\n\n",
        ),
        (
            "mac_apps.mail.accounts",
            "# Accounts.\n[[mac_apps.mail.accounts]]\nname = \"work\"\n",
            "",
        ),
        // Nothing is there to remove.
        (
            "mcp_servers.foo",
            "# Ask Ann.\n\n[mcp_servers.bar]\ncommand = \"bar\"\n",
            "# Ask Ann.\n\n[mcp_servers.bar]\ncommand = \"bar\"\n",
        ),
    ] {
        let (_dir, file) = file_with(before);
        file.edit(None, &[edit(key, JsonValue::Null)]).unwrap();
        assert_eq!(text(&file), after, "{before:?}");
    }
}

#[test]
fn a_kept_comment_does_not_follow_a_section_made_in_the_same_batch() {
    let (_dir, file) = file_with(
        "[mcp_servers.p]\ncommand = \"p\"\n\n[tui]\nx = 1\n\n# Ask Ann.\n\n[mcp_servers.old]\ncommand = \"old\"\n",
    );
    file.edit(
        None,
        &[
            edit("mcp_servers.new", json!({"command": "new"})),
            edit("mcp_servers.old", JsonValue::Null),
        ],
    )
    .unwrap();
    let left = text(&file);
    assert!(left.ends_with("[tui]\nx = 1\n\n# Ask Ann.\n\n"), "{left}");
    assert!(
        left.contains("[mcp_servers.new]\ncommand = \"new\"\n"),
        "{left}"
    );
}

#[test]
fn removing_the_first_setting_keeps_the_comment_above_it() {
    let (_dir, file) = file_with("# Ask Ann.\n\nmodel = \"a\"\nother = 1\n");
    file.edit(None, &[edit("model", JsonValue::Null)]).unwrap();
    assert_eq!(text(&file), "# Ask Ann.\n\nother = 1\n");
}

#[test]
fn removing_the_last_setting_keeps_its_comment_at_the_end_of_the_file() {
    let (_dir, file) = file_with("x = 1\n\n# Ask Ann.\n\nmodel = \"a\"\n");
    file.edit(None, &[edit("model", JsonValue::Null)]).unwrap();
    assert_eq!(text(&file), "x = 1\n\n# Ask Ann.\n\n");
}

#[test]
fn removing_the_last_setting_of_a_table_keeps_its_comment_at_the_end_of_the_file() {
    let (_dir, file) = file_with("[t]\nx = 1\n\n# Ask Ann.\n\nmodel = \"a\"\n");
    file.edit(None, &[edit("t.model", JsonValue::Null)])
        .unwrap();
    assert_eq!(text(&file), "[t]\nx = 1\n\n# Ask Ann.\n\n");
}

#[test]
fn removing_a_setting_keeps_its_comment_above_a_dotted_key() {
    let (_dir, file) = file_with("# Ask Ann.\n\nmodel = \"a\"\nb.c = 2\n");
    file.edit(None, &[edit("model", JsonValue::Null)]).unwrap();
    assert_eq!(text(&file), "# Ask Ann.\n\nb.c = 2\n");
}

#[test]
fn a_stale_version_is_refused_and_nothing_is_written() {
    let (_dir, file) = file_with("model = \"a\"\n");
    let read = file.load().unwrap();
    std::fs::write(file.path(), "model = \"b\"\n").unwrap();
    let err = file
        .edit(Some(&read.version), &[edit("model", json!("c"))])
        .unwrap_err();
    assert!(
        matches!(err, ConfigError::VersionConflict { .. }),
        "{err:?}"
    );
    assert_eq!(text(&file), "model = \"b\"\n");

    let now = file.load().unwrap();
    file.edit(Some(&now.version), &[edit("model", json!("c"))])
        .unwrap();
    assert_eq!(text(&file), "model = \"c\"\n");
}

#[test]
fn comments_and_layout_dont_change_the_version() {
    let (_dir, a) = file_with("model = \"m\"\n[model_providers.x]\nbase_url = \"u\"\n");
    let (_dir2, b) = file_with(
        "# hello\nmodel_providers = { x = { base_url = \"u\" } }\nmodel = \"m\" # same values\n",
    );
    assert_eq!(a.load().unwrap().version, b.load().unwrap().version);
}

#[test]
fn an_edit_that_wouldnt_load_or_adds_an_unknown_key_is_refused() {
    let (_dir, file) = file_with("model = \"a\"\nlegacy = 1\n");
    let wrong_type = file.edit(None, &[edit("model", json!(3))]).unwrap_err();
    assert!(matches!(wrong_type, ConfigError::Edit(_)), "{wrong_type:?}");
    let unknown = file
        .edit(
            None,
            &[edit("model", json!("b")), edit("modle", json!("c"))],
        )
        .unwrap_err();
    assert_eq!(unknown.to_string(), "unknown config key `modle`");
    assert_eq!(
        text(&file),
        "model = \"a\"\nlegacy = 1\n",
        "nothing written"
    );
    // A key that was already unknown doesn't block other edits.
    file.edit(None, &[edit("model", json!("b"))]).unwrap();
    assert_eq!(text(&file), "model = \"b\"\nlegacy = 1\n");
}

#[test]
fn a_bad_key_path_is_refused() {
    let (_dir, file) = file_with("");
    for path in ["", "a..b", ".a", "a."] {
        assert!(
            matches!(
                file.edit(None, &[edit(path, json!("x"))]),
                Err(ConfigError::Edit(_))
            ),
            "{path:?}"
        );
    }
    let (_dir2, not_a_table) = file_with("model = \"a\"\n");
    let err = not_a_table
        .edit(None, &[edit("model.inner", json!("x"))])
        .unwrap_err();
    assert_eq!(err.to_string(), "`model` isn't a table");
}

#[test]
fn the_server_key_order_matches_the_struct() {
    let server = McpServerToml {
        command: Some("c".into()),
        args: vec!["a".into()],
        env: BTreeMap::from([("K".into(), "v".into())]),
        env_vars: vec!["N".into()],
        cwd: Some("d".into()),
        url: Some("u".into()),
        bearer_token_env_var: Some("T".into()),
        http_headers: BTreeMap::from([("H".into(), "v".into())]),
        startup_timeout_sec: Some(1),
        tool_timeout_sec: Some(2),
        required: true,
        enabled_tools: Some(vec![]),
        disabled_tools: Some(vec![]),
        tool_input_schema_max_bytes: Some(3),
        omit_tools_from: Some(vec![]),
        scopes: Some(vec![]),
    };
    // Serializing a struct writes its fields in declaration order; read the
    // keys back in that order (a `serde_json::Map` would sort them).
    struct Keys(Vec<String>);
    impl<'de> Deserialize<'de> for Keys {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> serde::de::Visitor<'de> for V {
                type Value = Keys;
                fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                    f.write_str("a map")
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(
                    self,
                    mut map: A,
                ) -> Result<Keys, A::Error> {
                    let mut keys = Vec::new();
                    while let Some((key, _)) = map.next_entry::<String, serde::de::IgnoredAny>()? {
                        keys.push(key);
                    }
                    Ok(Keys(keys))
                }
            }
            d.deserialize_map(V)
        }
    }
    let Keys(keys) = serde_json::from_str(&serde_json::to_string(&server).unwrap()).unwrap();
    assert_eq!(keys, SERVER_KEY_ORDER);
}

#[test]
fn replacing_a_server_keeps_its_place_and_header_comment() {
    let (_dir, file) = file_with(
        "[mcp_servers.a]\ncommand = \"a\"\n\n# The notes server\n[mcp_servers.b]\ncommand = \"b\"\n\n[mcp_servers.c]\ncommand = \"c\"\n",
    );
    file.edit(
        None,
        &[edit(
            "mcp_servers.b",
            json!({"url": "https://b", "command": null}),
        )],
    )
    .unwrap();
    assert_eq!(
        text(&file),
        "[mcp_servers.a]\ncommand = \"a\"\n\n# The notes server\n[mcp_servers.b]\nurl = \"https://b\"\n\n[mcp_servers.c]\ncommand = \"c\"\n"
    );
}

#[cfg(unix)]
#[test]
fn the_file_is_written_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let mode =
        |file: &ConfigFile| std::fs::metadata(file.path()).unwrap().permissions().mode() & 0o777;
    let dir = tempfile::tempdir().unwrap();
    let file = ConfigFile::in_dir(dir.path());
    file.edit(None, &[edit("model", json!("a"))]).unwrap();
    assert_eq!(mode(&file), 0o600);

    std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
    file.edit(None, &[edit("model", json!("b"))]).unwrap();
    assert_eq!(mode(&file), 0o600);
}

/// A file kept in a folder of dotfiles is written there, and the link to it
/// stays: also through another link, a relative one, and before the file is
/// there.
#[cfg(unix)]
#[test]
fn a_linked_file_is_written_where_the_link_leads() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let dir = tempfile::tempdir().unwrap();
    let dotfiles = dir.path().join("dotfiles");
    let config = dir.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let link = config.join("config.toml");
    symlink("../between.toml", &link).unwrap();
    symlink("dotfiles/koda/config.toml", dir.path().join("between.toml")).unwrap();
    let file = ConfigFile::new(&link);
    for model in ["one", "two"] {
        file.edit(None, &[edit("model", json!(model))]).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        let written = dotfiles.join("koda/config.toml");
        let text = std::fs::read_to_string(&written).unwrap();
        assert_eq!(text, format!("model = \"{model}\"\n"));
        let mode = std::fs::metadata(&written).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // A link to itself is an error, and stays.
    std::fs::remove_file(&link).unwrap();
    symlink("config.toml", &link).unwrap();
    file.edit(None, &[edit("model", json!("m"))]).unwrap_err();
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
}

#[test]
fn servers_written_inline_by_hand_take_an_edit() {
    let (_dir, file) = file_with("mcp_servers = { a = { command = \"a\" } }\n");
    let saved = file
        .edit(
            None,
            &[
                edit("mcp_servers.b", json!({"command": "b"})),
                edit("mcp_servers.a", JsonValue::Null),
            ],
        )
        .unwrap();
    assert_eq!(saved.config.mcp_servers.keys().collect::<Vec<_>>(), ["b"]);
}

#[test]
fn the_settings_keys_load() {
    let (_dir, file) = file_with(
        r#"
model_reasoning_effort = "high"
model_context_window = 131072
model_post_turn_compact_threshold_percent = 80
mode = "plan"

[model_providers.anthropic]
request_max_retries = 6
stream_max_retries = 3
stream_idle_timeout_ms = 600000

[tui]
syntax_highlight = false
notifications = ["approval-requested"]
notification_method = "bel"
notification_condition = "always"
view_mode = "focus"
vim_mode_default = true

[sandbox]
allow_local_binding = true
"#,
    );
    let config = file.load().unwrap().config;
    assert_eq!(config.model_reasoning_effort.as_deref(), Some("high"));
    assert_eq!(config.model_context_window, Some(131_072));
    assert_eq!(config.model_post_turn_compact_threshold_percent, Some(80));
    assert_eq!(config.mode, Some(TrustMode::Plan));
    let anthropic = &config.model_providers["anthropic"];
    assert_eq!(anthropic.request_max_retries, Some(6));
    assert_eq!(anthropic.stream_max_retries, Some(3));
    assert_eq!(anthropic.stream_idle_timeout_ms, Some(600_000));
    assert_eq!(config.tui.syntax_highlight, Some(false));
    assert_eq!(
        config.tui.notifications,
        Some(crate::Notifications::Custom(vec![
            "approval-requested".into()
        ]))
    );
    assert_eq!(
        config.tui.notification_method,
        Some(crate::NotificationMethod::Bel)
    );
    assert_eq!(
        config.tui.notification_condition,
        Some(crate::NotificationCondition::Always)
    );
    assert_eq!(config.tui.view_mode, Some(crate::ViewMode::Focus));
    assert_eq!(config.tui.vim_mode_default, Some(true));
    assert_eq!(config.sandbox.allow_local_binding, Some(true));

    let (_dir2, bad) = file_with("mode = \"yolo\"\n");
    let err = bad.load().unwrap_err().to_string();
    assert!(err.contains("line 1"), "{err}");
}

/// `[sandbox.network.domains]`, as Codex's `network.domains`: a host
/// pattern to `"allow"` or `"deny"`.
#[test]
fn network_domains_are_allowed_or_denied() {
    let (_dir, file) = file_with(
        r#"
[sandbox.network.domains]
"github.com" = "allow"
"*.example.com" = "allow"
"pypi.org" = "deny"
"#,
    );
    let loaded = file.load().unwrap();
    assert!(loaded.unknown_keys.is_empty(), "{:?}", loaded.unknown_keys);
    let config = loaded.config;
    let (allowed, denied) = config.sandbox.network.split();
    assert_eq!(allowed, ["*.example.com", "github.com"]);
    assert_eq!(denied, ["pypi.org"]);

    let (_dir2, bad) = file_with(
        "[sandbox.network.domains]
\"github.com\" = \"maybe\"\n",
    );
    assert!(bad.load().is_err());
}

#[test]
fn overrides_parse_as_toml_or_as_text() {
    let o = parse_override("model_context_window=65536").unwrap();
    assert_eq!(o.value, toml::Value::Integer(65_536));
    let o = parse_override("model=claude-opus").unwrap();
    assert_eq!(o.value, toml::Value::String("claude-opus".into()));
    let o = parse_override("model=\"claude-opus\"").unwrap();
    assert_eq!(o.value, toml::Value::String("claude-opus".into()));
    let o = parse_override("sandbox.allow_local_binding=true").unwrap();
    assert_eq!(o.key_path, "sandbox.allow_local_binding");
    assert_eq!(o.value, toml::Value::Boolean(true));
    assert!(parse_override("model").is_err());
    assert!(parse_override("=x").is_err());
    assert!(parse_override("a..b=x").is_err());
}

#[test]
fn overrides_sit_over_the_file_and_are_never_written() {
    let (_dir, file) = file_with(
        "# mine\nmodel = \"claude-sonnet\"\n\n[model_providers.lm-studio]\nbase_url = \"http://a\"\n",
    );
    let file = file.with_overrides(vec![
        parse_override("model=claude-opus").unwrap(),
        parse_override("model_providers.lm-studio.request_max_retries=9").unwrap(),
    ]);
    let loaded = file.load().unwrap();
    assert_eq!(loaded.config.model.as_deref(), Some("claude-opus"));
    let lm = &loaded.config.model_providers["lm-studio"];
    assert_eq!(
        lm.base_url.as_deref(),
        Some("http://a"),
        "the file's sibling stays"
    );
    assert_eq!(lm.request_max_retries, Some(9));
    assert_eq!(
        loaded.flag_key_paths(),
        ["model", "model_providers.lm-studio.request_max_retries"]
    );
    // The file's own version and values are the file's alone.
    assert_eq!(loaded.values["model"].as_str(), Some("claude-sonnet"));

    // An edit writes the file only; the flags still win in what it returns.
    let saved = file
        .edit(None, &[edit("model", json!("claude-haiku"))])
        .unwrap();
    assert_eq!(saved.config.model.as_deref(), Some("claude-opus"));
    assert!(text(&file).contains("model = \"claude-haiku\""));
    assert!(!text(&file).contains("request_max_retries"));
}

#[test]
fn an_unknown_or_mistyped_override_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let unknown = ConfigFile::in_dir(dir.path())
        .with_overrides(vec![parse_override("modle=x").unwrap()])
        .load()
        .unwrap_err();
    assert!(matches!(unknown, ConfigError::Override(_)), "{unknown:?}");
    assert!(unknown.to_string().contains("`modle`"), "{unknown}");

    let mistyped = ConfigFile::in_dir(dir.path())
        .with_overrides(vec![parse_override("model_context_window=lots").unwrap()])
        .load()
        .unwrap_err();
    assert!(matches!(mistyped, ConfigError::Override(_)), "{mistyped:?}");
}

#[test]
fn an_override_replaces_the_whole_value_at_its_key_path() {
    let (_dir, file) = file_with(
        "[model_providers.lm-studio]\nbase_url = \"http://a\"\nrequest_max_retries = 2\n",
    );
    let loaded = file
        .with_overrides(vec![
            parse_override("model_providers.lm-studio={ base_url = \"http://b\" }").unwrap(),
        ])
        .load()
        .unwrap();
    let lm = &loaded.config.model_providers["lm-studio"];
    assert_eq!(lm.base_url.as_deref(), Some("http://b"));
    assert_eq!(lm.request_max_retries, None, "replaced, as Codex's -c is");
}

#[test]
fn the_run_keys_load() {
    let (_dir, file) = file_with(
        "model_max_output_tokens = 4096\nmodel_temperature = 0.2\n\
         model_thinking_budget = 2048\nagent = \"reviewer\"\n",
    );
    let config = file.load().unwrap().config;
    assert_eq!(config.model_max_output_tokens, Some(4096));
    assert_eq!(config.model_temperature, Some(0.2));
    assert_eq!(config.model_thinking_budget, Some(2048));
    assert_eq!(config.agent.as_deref(), Some("reviewer"));
}

// ── config_dir ─────────────────────────────────────────────────────────

/// Serialize tests that mutate XDG_CONFIG_HOME (in the runtime-env map).
static XDG_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn test_config_dir_with_xdg() {
    let _guard = XDG_MUTEX.lock().unwrap();
    // **#1109 F1**: was `unsafe { std::env::set_var(...) }`. Now uses
    // the thread-safe runtime-env map; production `config_dir` reads
    // via [`crate::runtime_env::get`] so the override is observed.
    crate::runtime_env::set("XDG_CONFIG_HOME", "/tmp/test_xdg_config");
    let dir = crate::config_dir().unwrap();
    crate::runtime_env::remove("XDG_CONFIG_HOME");
    // Always ends with "koda"
    assert!(dir.ends_with("koda"), "got: {dir:?}");
    assert!(
        dir.to_string_lossy().contains("test_xdg_config"),
        "should use XDG_CONFIG_HOME: {dir:?}"
    );
}

/// The database, keys included, would be made in whatever folder Koda runs in.
#[test]
fn an_empty_or_relative_xdg_folder_is_ignored() {
    let _guard = XDG_MUTEX.lock().unwrap();
    crate::runtime_env::set("HOME", "/home/someone");
    for wrong in ["", ".", "config"] {
        crate::runtime_env::set("XDG_CONFIG_HOME", wrong);
        let dir = crate::config_dir().unwrap();
        assert_eq!(dir, std::path::Path::new("/home/someone/.config/koda"));
    }
    crate::runtime_env::remove("XDG_CONFIG_HOME");
    crate::runtime_env::remove("HOME");
}

#[test]
fn test_config_dir_with_home() {
    let _guard = XDG_MUTEX.lock().unwrap();
    // **#1109 F1**: mask hides any developer-exported XDG_CONFIG_HOME
    // from production code so we exercise the HOME fallback branch.
    // Uses the runtime-env mask facility — no `unsafe`, no std::env mutation.
    crate::runtime_env::remove("XDG_CONFIG_HOME");
    crate::runtime_env::mask("XDG_CONFIG_HOME");
    let dir = crate::config_dir().unwrap();
    crate::runtime_env::unmask("XDG_CONFIG_HOME");
    // Should end with koda regardless of base path
    assert!(dir.ends_with("koda"), "got: {dir:?}");
}

#[test]
fn notifications_take_a_bool_or_a_list_from_the_command_line() {
    let (_dir, file) = file_with("[tui]\nnotifications = true\n");
    let off = file
        .clone()
        .with_overrides(vec![parse_override("tui.notifications=false").unwrap()])
        .load()
        .unwrap();
    assert_eq!(
        off.config.tui.notifications,
        Some(crate::Notifications::Enabled(false))
    );
    let some = file
        .with_overrides(vec![
            parse_override(r#"tui.notifications=["agent-turn-complete"]"#).unwrap(),
            parse_override("tui.notification_method=osc777").unwrap(),
        ])
        .load()
        .unwrap();
    assert_eq!(
        some.config.tui.notifications,
        Some(crate::Notifications::Custom(vec![
            "agent-turn-complete".into()
        ]))
    );
    assert_eq!(
        some.config.tui.notification_method,
        Some(crate::NotificationMethod::Osc777)
    );
}

/// `turn_token_budget` reads as a number of tokens, and one under the
/// Claude API's smallest task budget is refused with the reason.
#[test]
fn a_turn_token_budget_must_be_at_least_twenty_thousand() {
    let dir = tempfile::tempdir().unwrap();
    let file = ConfigFile::in_dir(dir.path());
    std::fs::write(file.path(), "turn_token_budget = 200000\n").unwrap();
    assert_eq!(file.load().unwrap().config.turn_token_budget, Some(200_000));
    std::fs::write(file.path(), "turn_token_budget = 5000\n").unwrap();
    let error = file.load().unwrap_err().to_string();
    assert!(error.contains("at least 20000"), "{error}");
}

/// `[memories]` is off when unset, takes Codex's defaults, and brings a
/// value outside its range to the nearest end of it, as Codex's does.
#[test]
fn memories_are_off_by_default_and_their_limits_are_clamped() {
    let (_dir, file) = file_with("");
    let unset = MemoriesConfig::from(file.load().unwrap().config.memories);
    assert_eq!(unset, MemoriesConfig::default());
    assert!(!unset.generate_memories && !unset.use_memories);
    assert_eq!(
        (
            unset.max_threads_per_startup,
            unset.min_thread_idle_hours,
            unset.max_thread_age_days,
            unset.max_unused_days,
            unset.max_raw_memories_for_consolidation,
            unset.local_idle,
        ),
        (2, 6, 10, 30, 256, std::time::Duration::from_secs(15 * 60))
    );

    let (_dir, file) = file_with(
        "[memories]\ngenerate_memories = true\nuse_memories = true\n\
         extract_model = \" small \"\nconsolidation_model = \"\"\n",
    );
    let loaded = file.load().unwrap();
    assert!(loaded.unknown_keys.is_empty(), "{:?}", loaded.unknown_keys);
    let set = MemoriesConfig::from(loaded.config.memories);
    assert!(set.generate_memories && set.use_memories);
    assert_eq!(set.extract_model.as_deref(), Some("small"));
    assert_eq!(set.consolidation_model, None, "an empty name is no name");

    // (key, a value under its range, the low end, one over, the high end)
    for (key, under, low, over, high) in [
        ("max_threads_per_startup", 0, 1, 129, 128),
        ("min_thread_idle_hours", 0, 1, 49, 48),
        ("max_thread_age_days", -1, 0, 91, 90),
        ("max_unused_days", -1, 0, 366, 365),
        ("max_raw_memories_for_consolidation", 0, 1, 4097, 4096),
        ("local_idle_minutes", 0, 1, 1441, 1440),
    ] {
        let read = |value: i64| {
            let file = ConfigFile::new("unused")
                .with_overrides(vec![Override::new(format!("memories.{key}"), value)]);
            let config = MemoriesConfig::from(file.load().unwrap().config.memories);
            match key {
                "max_threads_per_startup" => config.max_threads_per_startup as i64,
                "min_thread_idle_hours" => config.min_thread_idle_hours,
                "max_thread_age_days" => config.max_thread_age_days,
                "max_unused_days" => config.max_unused_days,
                "max_raw_memories_for_consolidation" => {
                    config.max_raw_memories_for_consolidation as i64
                }
                _ => (config.local_idle.as_secs() / 60) as i64,
            }
        };
        assert_eq!(read(under), low, "{key} = {under}");
        assert_eq!(read(over), high, "{key} = {over}");
        assert_eq!(read(low), low, "{key} = {low}");
    }
    // Codex's name for a key is Koda's with "thread" for "rollout".
    let (_dir, file) = file_with("[memories]\nmax_rollouts_per_startup = 4\n");
    assert_eq!(
        file.load().unwrap().unknown_keys,
        ["memories.max_rollouts_per_startup"]
    );
}

/// `notes_vault`: `~` is the home folder, an absolute path is kept, and
/// anything relative or empty is refused with the reason.
#[test]
fn notes_vault_expands_home_and_must_be_absolute() {
    for (value, want) in [
        ("~/notes", Ok("/home/me/notes")),
        ("~", Ok("/home/me")),
        ("  /srv/notes  ", Ok("/srv/notes")),
        ("notes", Err("isn't an absolute path")),
        ("~other/notes", Err("isn't an absolute path")),
        ("", Err("is empty")),
    ] {
        let got = expand_notes_vault(value, Some("/home/me"));
        match want {
            Ok(path) => assert_eq!(got, Ok(PathBuf::from(path)), "{value:?}"),
            Err(why) => assert!(
                got.as_ref().is_err_and(|e| e.contains(why)),
                "{value:?}: {got:?}"
            ),
        }
    }
    assert!(
        expand_notes_vault("~/notes", None).is_err_and(|e| e.contains("HOME")),
        "no home to expand"
    );
}

/// `notes_vault` is a known key: it loads, and `-c` sets it for a run.
#[test]
fn notes_vault_loads_from_the_file_and_from_c() {
    let (_dir, file) = file_with("notes_vault = \"~/notes\"\n");
    let loaded = file.load().unwrap();
    assert_eq!(loaded.config.notes_vault.as_deref(), Some("~/notes"));
    assert!(loaded.unknown_keys.is_empty());
    let over = file
        .with_overrides(vec![parse_override("notes_vault=/srv/notes").unwrap()])
        .load()
        .unwrap();
    assert_eq!(over.config.notes_vault.as_deref(), Some("/srv/notes"));
}

/// `shutdown_grace_secs` is a known key: it loads from the file, and
/// `koda serve -c shutdown_grace_secs=5` sets it for that server, which
/// reads its grace from this file.
#[test]
fn shutdown_grace_secs_loads_from_the_file_and_from_c() {
    let (_dir, file) = file_with("shutdown_grace_secs = 120\n");
    let loaded = file.load().unwrap();
    assert_eq!(loaded.config.shutdown_grace_secs, Some(120));
    assert!(loaded.unknown_keys.is_empty());
    let over = file
        .with_overrides(vec![parse_override("shutdown_grace_secs=5").unwrap()])
        .load()
        .unwrap();
    assert_eq!(over.config.shutdown_grace_secs, Some(5));
}

/// The manual's sample file, uncommented, is a valid config with no key
/// Koda doesn't know, and has every setting the file can hold.
#[test]
fn the_manual_sample_has_every_setting() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/src/config-sample.md");
    let page = std::fs::read_to_string(path).expect("config-sample.md");
    let sample = page.split("```toml\n").nth(1).expect("the sample");
    let sample = sample.split("```").next().unwrap();
    // A commented-out setting or table; every other comment is prose.
    let is_setting = |line: &&str| {
        let key = line.split(" = ").next().unwrap();
        line.starts_with('[')
            || line.contains(" = ") && (key.starts_with('"') || !key.contains([' ', ',']))
    };
    let settings: Vec<&str> = sample
        .lines()
        .filter_map(|line| line.strip_prefix("# "))
        .filter(is_setting)
        .collect();
    let (_dir, file) = file_with(&settings.join("\n"));
    let loaded = file.load().expect("the sample is valid");
    assert!(loaded.unknown_keys.is_empty(), "{:?}", loaded.unknown_keys);

    // Every field of each table's struct, by its place in the file.
    let source = include_str!("lib.rs");
    for (table, name) in [
        ("", "ConfigToml"),
        ("[model_providers.", "ModelProviderToml"),
        ("[mcp_servers.", "McpServerToml"),
        ("[tui]", "TuiToml"),
        ("[sandbox]", "SandboxToml"),
        ("[sandbox.network.", "SandboxNetworkToml"),
        ("[memories]", "MemoriesToml"),
    ] {
        let body = source
            .split(&format!("pub struct {name} {{"))
            .nth(1)
            .unwrap_or_else(|| panic!("{name} not found"));
        let body = body.split("\n}").next().unwrap();
        let mut current = "";
        let mut keys = std::collections::BTreeSet::new();
        for line in &settings {
            if line.starts_with('[') {
                current = line;
                // A table is itself a key of the one above it.
                let inner = line.trim_matches(['[', ']']);
                let above = if table.is_empty() {
                    Some(inner)
                } else {
                    inner.strip_prefix(table.trim_matches(['[', ']']).trim_end_matches('.'))
                };
                if let Some(rest) = above {
                    let rest = rest.trim_start_matches('.');
                    keys.insert(rest.split('.').next().unwrap());
                }
            } else if table.is_empty() && current.is_empty()
                || !table.is_empty() && current.starts_with(table)
            {
                keys.insert(line.split(" = ").next().unwrap());
            }
        }
        let missing: Vec<&str> = body
            .lines()
            .filter_map(|line| line.trim().strip_prefix("pub ")?.split_once(':'))
            .map(|(field, _)| field)
            .filter(|field| !keys.contains(field))
            .collect();
        assert!(
            missing.is_empty(),
            "docs/src/config-sample.md doesn't have {missing:?} of {name}"
        );
    }
}
