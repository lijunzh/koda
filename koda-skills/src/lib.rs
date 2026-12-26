//! Skill discovery and loading.
//!
//! Split out of `koda-core` in 0.7.1, which re-exports this crate as
//! `koda_core::skills`. This crate follows koda-cli's version, and its Rust
//! API makes no semver promise of its own: it is published for
//! `cargo install koda-cli`, not as a library to build on.
//!
//! Skills are `SKILL.md` files with YAML frontmatter that inject expertise
//! into the agent's context. Unlike sub-agents, skills don't spawn a
//! separate inference loop — they're prompt injection, zero extra LLM cost.
//!
//! ## Skill file format
//!
//! ```markdown
//! ---
//! name: code-review
//! description: Expert code review with security focus
//! tags: [review, security]
//! ---
//!
//! You are a code review expert. When reviewing code:
//! 1. Check for security vulnerabilities
//! 2. Verify error handling
//! 3. Assess test coverage
//! ```
//!
//! ## Built-in skills
//!
//! `code-review`, `security-audit`, `simplify`, `debug`, `create-agent`,
//! `create-skill` and `koda-docs`, embedded in the binary. As Codex writes its
//! system skills to `$CODEX_HOME/skills/.system`, Koda writes their files to
//! `<config>/skills/.system/` ([`install_builtin_skills`]), so each has a path
//! and the files beside its `SKILL.md` can be read.
//!
//! ## Custom skills
//!
//! - **Project**: `.koda/skills/<name>/SKILL.md`
//! - **Global**: `~/.config/koda/skills/<name>/SKILL.md`
//!
//! Use `/skills` to browse, or ask Koda to "use the code review skill."
//!
//! Discovery order (later overrides earlier):
//! 1. Built-in skills (embedded in the binary)
//! 2. User-global skills (`~/.config/koda/skills/`)
//! 3. Project-local skills (`.koda/skills/`)

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use saphyr::{LoadableYamlNode, Scalar, Yaml};

/// The built-in skills' files, by path under the skills folder: every
/// `<name>/SKILL.md` and the files beside it.
const BUILTIN_FILES: &[(&str, &str)] = &[
    (
        "code-review/SKILL.md",
        include_str!("../skills/code-review/SKILL.md"),
    ),
    (
        "security-audit/SKILL.md",
        include_str!("../skills/security-audit/SKILL.md"),
    ),
    (
        "simplify/SKILL.md",
        include_str!("../skills/simplify/SKILL.md"),
    ),
    ("debug/SKILL.md", include_str!("../skills/debug/SKILL.md")),
    (
        "create-agent/SKILL.md",
        include_str!("../skills/create-agent/SKILL.md"),
    ),
    (
        "create-agent/references/explore.json",
        include_str!("../skills/create-agent/references/explore.json"),
    ),
    (
        "create-agent/references/task.json",
        include_str!("../skills/create-agent/references/task.json"),
    ),
    (
        "create-skill/SKILL.md",
        include_str!("../skills/create-skill/SKILL.md"),
    ),
    (
        "koda-docs/SKILL.md",
        include_str!("../skills/koda-docs/SKILL.md"),
    ),
];

/// The folder under `<config>/skills/` the built-in skills are written to,
/// Codex's name for its own.
const SYSTEM_SKILLS_DIR: &str = ".system";
/// Names the files written there, so they're written again only when they
/// change, as Codex's `.codex-system-skills.marker` does.
const SYSTEM_SKILLS_MARKER: &str = ".koda-system-skills.marker";

/// Write the built-in skills' files to `<koda_home>/skills/.system/` and
/// return that folder, as Codex's `install_system_skills` writes its own to
/// `$CODEX_HOME/skills/.system`. Nothing is written when the folder already
/// holds this build's files. The files go to a folder of their own first and
/// are renamed into place, so another Koda starting at the same time never
/// reads half of them.
pub fn install_builtin_skills(koda_home: &Path) -> std::io::Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STAGING: AtomicU64 = AtomicU64::new(0);

    let skills = koda_home.join("skills");
    let dest = skills.join(SYSTEM_SKILLS_DIR);
    let fingerprint = builtin_fingerprint();
    let installed = |dest: &Path| {
        std::fs::read_to_string(dest.join(SYSTEM_SKILLS_MARKER))
            .is_ok_and(|marker| marker.trim() == fingerprint)
    };
    if installed(&dest) {
        return Ok(dest);
    }
    let staging = skills.join(format!(
        "{SYSTEM_SKILLS_DIR}.{}-{}.tmp",
        std::process::id(),
        STAGING.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        for (relative, contents) in BUILTIN_FILES {
            let path = staging.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, contents)?;
        }
        std::fs::write(
            staging.join(SYSTEM_SKILLS_MARKER),
            format!("{fingerprint}\n"),
        )?;
        match std::fs::remove_dir_all(&dest) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        std::fs::rename(&staging, &dest)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_dir_all(&staging);
        // Another Koda may have put the same files there first.
        if installed(&dest) {
            return Ok(dest);
        }
        return Err(e);
    }
    Ok(dest)
}

/// A hash of the built-in skills' paths and contents.
fn builtin_fingerprint() -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    "v1".hash(&mut hasher);
    BUILTIN_FILES.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

/// Metadata from a SKILL.md frontmatter.
///
/// ## Parity with Claude Code
///
/// These fields map to Claude Code's `FrontmatterData`. Any other is ignored,
/// its `allowed-tools` among them: that approves tools ahead of time and
/// blocks none, and here the trust mode alone decides what asks.
///
/// | CC field | Koda field | Notes |
/// |---|---|---|
/// | `description` | `description` | |
/// | `when_to_use` | `when_to_use` | |
/// | `user-invocable` | `user_invocable` | Default: `true` |
/// | `argument-hint` | `argument_hint` | Usage guidance |
#[derive(Debug, Clone)]
pub struct SkillMeta {
    /// Skill name (derived from filename or frontmatter).
    pub name: String,
    /// One-line description.
    pub description: String,
    /// Searchable tags.
    pub tags: Vec<String>,
    /// Guidance for the model on when to activate this skill.
    /// Surfaced in `ListSkills` output so the model can decide without
    /// hard-coded hints in `instructions.md`.
    pub when_to_use: Option<String>,
    /// Whether users can invoke this skill (e.g. via `/skill-name`).
    /// `true` (default) = shown in user-facing skill list.
    /// `false` = model-only, not surfaced in `/skills` but still activatable.
    /// Mirrors CC's `user-invocable` frontmatter field.
    pub user_invocable: bool,
    /// Usage hint shown when listing the skill (e.g. `"<file_path>"`)
    /// Mirrors CC's `argument-hint` frontmatter field.
    pub argument_hint: Option<String>,
    /// Where this skill was discovered.
    pub source: SkillSource,
    /// Its `SKILL.md`; `None` for a built-in skill whose files couldn't be
    /// written to `<config>/skills/.system/`, or were given no config folder.
    pub path: Option<std::path::PathBuf>,
}

/// A `SKILL.md` that was found but couldn't be loaded, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillError {
    /// The file.
    pub path: std::path::PathBuf,
    /// What's wrong with it.
    pub message: String,
}

/// Where a skill was loaded from.
#[derive(Debug, Clone)]
pub enum SkillSource {
    /// Shipped with koda.
    BuiltIn,
    /// From `~/.config/koda/skills/`.
    User,
    /// From `.koda/skills/` in the project.
    Project,
}

/// A fully loaded skill (metadata + content).
#[derive(Debug, Clone)]
pub struct Skill {
    /// Skill metadata (name, description, tags, source).
    pub meta: SkillMeta,
    /// The full SKILL.md content (after frontmatter).
    pub content: String,
}

/// Registry of discovered skills.
#[derive(Debug, Default)]
pub struct SkillRegistry {
    pub(crate) skills: HashMap<String, Skill>,
    /// The skill files found that couldn't be loaded.
    errors: Vec<SkillError>,
}

impl SkillRegistry {
    /// Discover skills from all standard locations, the user's in
    /// [`koda_config::config_dir`].
    pub fn discover(project_root: &Path) -> Self {
        Self::discover_in(project_root, koda_config::config_dir().ok().as_deref())
    }

    /// [`Self::discover`] with the user's skills in `koda_home`'s `skills/`,
    /// none for `None`: a server passes its own folder, as Codex finds user
    /// skills under its `codex_home`.
    pub fn discover_in(project_root: &Path, koda_home: Option<&Path>) -> Self {
        let mut registry = Self::default();

        // 1. Built-in skills (embedded at compile time), with their files
        //    written out so each has a path, as Codex's system skills do.
        registry.load_builtin();
        if let Some(config_dir) = koda_home {
            match install_builtin_skills(config_dir) {
                Ok(dir) => {
                    for skill in registry.skills.values_mut() {
                        skill.meta.path = Some(dir.join(&skill.meta.name).join("SKILL.md"));
                    }
                }
                Err(e) => tracing::warn!(
                    "couldn't write the built-in skills to {}: {e}",
                    config_dir.join("skills").join(SYSTEM_SKILLS_DIR).display()
                ),
            }
        }

        // 2. User-global skills. `.system` holds no `SKILL.md` of its own, so
        //    it isn't read as one.
        if let Some(config_dir) = koda_home {
            let user_dir = config_dir.join("skills");
            registry.load_directory(&user_dir, SkillSource::User);
        }

        // 3. Project-local skills
        let project_dir = project_root.join(".koda").join("skills");
        registry.load_directory(&project_dir, SkillSource::Project);

        registry
    }

    /// Load built-in skills embedded at compile time, each under its
    /// folder's name.
    fn load_builtin(&mut self) {
        for (relative, content) in BUILTIN_FILES {
            let Some(name) = relative.strip_suffix("/SKILL.md") else {
                continue;
            };
            if let Ok(skill) = parse_skill_md(content, SkillSource::BuiltIn) {
                self.skills.insert(name.to_string(), skill);
            }
        }
    }

    /// Load skills from a directory (each subdirectory with a SKILL.md).
    fn load_directory(&mut self, dir: &Path, source: SkillSource) {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return,
        };

        for entry in entries.flatten() {
            // A link to a folder is followed, as Codex follows them in user
            // and repo skill roots, so skills kept in one place can be linked in.
            if !entry.path().is_dir() {
                continue;
            }
            // A folder without a SKILL.md isn't a skill. A SKILL.md that is
            // itself a link is skipped, as Codex skips one.
            let skill_file = entry.path().join("SKILL.md");
            if !std::fs::symlink_metadata(&skill_file).is_ok_and(|m| m.is_file()) {
                continue;
            }
            let loaded = std::fs::read_to_string(&skill_file)
                .map_err(|e| format!("couldn't read it: {e}"))
                .and_then(|content| parse_skill_md(&content, source.clone()));
            match loaded {
                Ok(mut skill) => {
                    skill.meta.path = Some(skill_file);
                    self.skills.insert(skill.meta.name.clone(), skill);
                }
                Err(message) => {
                    tracing::warn!("skipped skill {}: {message}", skill_file.display());
                    self.errors.push(SkillError {
                        path: skill_file,
                        message,
                    });
                }
            }
        }
    }

    /// The skill files found that couldn't be loaded, and why.
    pub fn errors(&self) -> &[SkillError] {
        &self.errors
    }

    /// List all discovered skills (name + description).
    pub fn list(&self) -> Vec<&SkillMeta> {
        let mut metas: Vec<&SkillMeta> = self.skills.values().map(|s| &s.meta).collect();
        metas.sort_by_key(|m| &m.name);
        metas
    }

    /// List only user-invocable skills (excludes model-only skills).
    ///
    /// Used by the `/skills` REPL command and `ListSkills` when called
    /// by the user (vs. the model discovering skills autonomously).
    pub fn list_user_invocable(&self) -> Vec<&SkillMeta> {
        let mut metas: Vec<&SkillMeta> = self
            .skills
            .values()
            .filter(|s| s.meta.user_invocable)
            .map(|s| &s.meta)
            .collect();
        metas.sort_by_key(|m| &m.name);
        metas
    }

    /// Search skills by query (matches name, description, tags).
    pub fn search(&self, query: &str) -> Vec<&SkillMeta> {
        let q = query.to_lowercase();
        let mut results: Vec<&SkillMeta> = self
            .skills
            .values()
            .filter(|s| {
                s.meta.name.to_lowercase().contains(&q)
                    || s.meta.description.to_lowercase().contains(&q)
                    || s.meta.tags.iter().any(|t| t.to_lowercase().contains(&q))
            })
            .map(|s| &s.meta)
            .collect();
        results.sort_by_key(|m| &m.name);
        results
    }

    /// Activate a skill by name — returns the full content for context injection.
    pub fn activate(&self, name: &str) -> Option<&str> {
        self.skills.get(name).map(|s| s.content.as_str())
    }

    /// Get the full skill metadata + content by name.
    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.get(name)
    }

    /// Inject a built-in skill programmatically (e.g. from a downstream CLI).
    ///
    /// This lets host applications (like `koda-cli`) embed their own
    /// documentation as a skill without coupling `koda-core` to any
    /// application-specific content.  Call after [`Self::discover`].
    ///
    /// `when_to_use` is shown in `ListSkills` output so the model knows
    /// when to activate this skill without hard-coded `instructions.md` hints.
    ///
    /// Overwrites any previously registered skill with the same name.
    pub fn add_builtin(
        &mut self,
        name: &str,
        description: &str,
        when_to_use: Option<&str>,
        content: &str,
    ) {
        let skill = Skill {
            meta: SkillMeta {
                name: name.to_string(),
                description: description.to_string(),
                tags: vec![],
                when_to_use: when_to_use.map(str::to_string),
                user_invocable: true,
                argument_hint: None,
                source: SkillSource::BuiltIn,
                path: None,
            },
            content: content.to_string(),
        };
        self.skills.insert(name.to_string(), skill);
    }

    /// Add `skill` under its name, replacing one of the same name.
    pub fn insert(&mut self, skill: Skill) {
        self.skills.insert(skill.meta.name.clone(), skill);
    }

    /// Number of discovered skills.
    pub fn len(&self) -> usize {
        self.skills.len()
    }

    /// Returns `true` if no skills were discovered.
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }
}

/// Parse a SKILL.md file with YAML frontmatter.
///
/// Format:
/// ```text
/// ---
/// name: code-review
/// description: Senior code review
/// tags: [review, quality]
/// ---
///
/// # Skill content here...
/// ```
fn parse_skill_md(raw: &str, source: SkillSource) -> Result<Skill, String> {
    let trimmed = raw.trim_start();
    if !trimmed.starts_with("---") {
        return Err("it doesn't start with a `---` frontmatter block".to_string());
    }

    // Find closing ---
    #[expect(
        clippy::string_slice,
        reason = "trimmed starts with the ASCII \"---\" checked above, so byte 3 is a boundary"
    )]
    let after_open = &trimmed[3..];
    let close_pos = after_open
        .find("\n---")
        .ok_or("its frontmatter has no closing `---`")?;
    #[expect(
        clippy::string_slice,
        reason = "close_pos is the start of an ASCII \"\\n---\" match from find, so it is a boundary"
    )]
    let frontmatter = &after_open[..close_pos];
    #[expect(
        clippy::string_slice,
        reason = "close_pos + 4 is the end of the ASCII \"\\n---\" match from find, so it is a boundary"
    )]
    let content = after_open[close_pos + 4..].trim_start().to_string();

    let mut name = String::new();
    let mut description = String::new();
    let mut tags = Vec::new();
    let mut when_to_use: Option<String> = None;
    let mut user_invocable = true;
    let mut argument_hint: Option<String> = None;

    for field in fields(frontmatter) {
        match field.key {
            "name" => name = field.text(),
            "description" => description = field.text(),
            "when_to_use" => when_to_use = Some(field.text()).filter(|text| !text.is_empty()),
            "user_invocable" | "user-invocable" => user_invocable = field.text() != "false",
            "argument_hint" | "argument-hint" => {
                argument_hint = Some(field.text()).filter(|text| !text.is_empty());
            }
            "tags" => tags = field.list(),
            _ => {}
        }
    }

    if name.is_empty() {
        return Err("its frontmatter has no `name:`".to_string());
    }

    Ok(Skill {
        meta: SkillMeta {
            name,
            description,
            tags,
            when_to_use,
            user_invocable,
            argument_hint,
            source,
            path: None,
        },
        content,
    })
}

/// One field of a frontmatter: its name, and its lines as they are written.
struct Field<'a> {
    key: &'a str,
    lines: Vec<&'a str>,
}

/// The top-level fields of a frontmatter, each with the lines that belong to
/// it: the ones indented further than the first field, and a list's `- ` ones
/// and closing bracket.
///
/// Each is read as YAML by itself, so a line YAML refuses, as skills in the
/// wild have (`description: Build for AWS: ECS`), is taken as it stands and
/// leaves the other fields alone. Codex quotes such lines and reads the whole
/// again (`repair_frontmatter_scalar_fields`).
fn fields(frontmatter: &str) -> Vec<Field<'_>> {
    let mut fields: Vec<Field<'_>> = Vec::new();
    let written = |line: &&str| !line.trim().is_empty() && !line.trim_start().starts_with('#');
    let first = frontmatter.lines().find(written).unwrap_or_default();
    let indent = first.strip_suffix(first.trim_start()).unwrap_or_default();
    for line in frontmatter.lines() {
        let line = line.strip_prefix(indent).unwrap_or(line.trim_start());
        if line.starts_with('#') {
            continue;
        }
        let inside =
            line.is_empty() || line.starts_with([' ', '\t', ']']) || line.starts_with("- ");
        if inside {
            if let Some(field) = fields.last_mut() {
                field.lines.push(line);
            }
        } else if let Some((key, _)) = line.split_once(':') {
            fields.push(Field {
                key: key.trim_end(),
                lines: vec![line],
            });
        }
    }
    fields
}

impl Field<'_> {
    /// What `read` makes of the field's value as YAML, if it is YAML.
    fn yaml<T>(&self, read: impl Fn(&Yaml<'_>) -> Option<T>) -> Option<T> {
        let source = self.lines.join("\n");
        let documents = Yaml::load_from_str(&source).ok()?;
        let (_, value) = documents.first()?.as_mapping()?.iter().next()?;
        read(value)
    }

    /// The value as it is written, on one line, without comments, as Codex
    /// keeps them apart from what it quotes.
    fn raw(&self) -> String {
        let (first, more) = self.lines.split_first().unwrap_or((&"", &[]));
        let first = first.split_once(':').map_or("", |(_, value)| value).trim();
        // In quotes, or in a block, a `#` may be part of the text.
        let plain = !first.starts_with(['"', '\'', '>', '|']);
        let lines = std::iter::once(first).chain(more.iter().copied());
        let texts = lines.map(|line| if plain { without_comment(line) } else { line });
        one_line(&texts.collect::<Vec<_>>().join(" "))
    }

    /// The value as a text on one line, as Codex reads it
    /// (`sanitize_single_line`). What isn't a text in YAML, such as the list
    /// in `argument_hint: [issue]`, is taken as it is written.
    fn text(&self) -> String {
        self.yaml(|value| match value {
            Yaml::Value(Scalar::String(text)) => Some(one_line(text)),
            Yaml::Value(Scalar::Boolean(value)) => Some(value.to_string()),
            _ => None,
        })
        .unwrap_or_else(|| self.raw())
    }

    /// The value as a list of texts, none for anything but a list.
    fn list(&self) -> Vec<String> {
        let items = self.yaml(|value| {
            let items = value.as_sequence()?.iter();
            items
                .map(|item| match item {
                    Yaml::Value(Scalar::String(text)) => Some(one_line(text)),
                    Yaml::Value(Scalar::Integer(number)) => Some(number.to_string()),
                    Yaml::Value(Scalar::FloatingPoint(number)) => Some(number.to_string()),
                    Yaml::Value(Scalar::Boolean(value)) => Some(value.to_string()),
                    _ => None,
                })
                .collect()
        });
        items.unwrap_or_else(|| {
            let raw = self.raw();
            let inner = raw.strip_prefix('[').and_then(|s| s.strip_suffix(']'));
            let items = inner.into_iter().flat_map(|inner| inner.split(','));
            let items = items.map(one_line);
            items.filter(|item| !item.is_empty()).collect()
        })
    }
}

/// `line` up to its comment: a `#` at the start or after a space.
fn without_comment(line: &str) -> &str {
    let mut before = ' ';
    for (at, c) in line.char_indices() {
        if c == '#' && before.is_whitespace() {
            return line.get(..at).unwrap_or(line);
        }
        before = c;
    }
    line
}

/// `text` with each run of spaces and line ends as one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether `c` can be part of a skill's name in a `$name` mention, as
/// Codex's mention parser has it: ASCII letters and digits, `_`, `-`, `:`.
pub fn is_mention_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':')
}

/// Shell variables a `$` in a message more likely means than a skill, which
/// Codex's parser skips.
fn is_common_env_var(name: &str) -> bool {
    matches!(
        name.to_ascii_uppercase().as_str(),
        "PATH"
            | "HOME"
            | "USER"
            | "SHELL"
            | "PWD"
            | "TMPDIR"
            | "TEMP"
            | "TMP"
            | "LANG"
            | "TERM"
            | "XDG_CONFIG_HOME"
    )
}

/// The names a message mentions with `$name`, in order, each once, as
/// Codex reads `$` mentions: a `$` followed by name characters
/// ([`is_mention_name_char`]), anywhere in the text, except common shell
/// variables such as `$PATH`. Whether a name is a skill is the caller's to
/// check.
pub fn mentioned_names(text: &str) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        #[expect(
            clippy::string_slice,
            reason = "at is the start of a '$' match from find, and '$' is one byte, so at + 1 is a boundary"
        )]
        let after = &rest[at + 1..];
        let end = after
            .char_indices()
            .find(|(_, c)| !is_mention_name_char(*c))
            .map_or(after.len(), |(i, _)| i);
        #[expect(
            clippy::string_slice,
            reason = "end is a char_indices offset or after.len(), so it is a boundary"
        )]
        let name = &after[..end];
        if !name.is_empty() && !is_common_env_var(name) && !names.contains(&name) {
            names.push(name);
        }
        #[expect(
            clippy::string_slice,
            reason = "end is a char_indices offset or after.len(), so it is a boundary"
        )]
        let next = &after[end..];
        rest = next;
    }
    names
}

/// A skill as the model gets it when a person names it, Codex's block: its
/// name, where it came from and its instructions.
pub fn mention_block(skill: &Skill) -> String {
    let path = skill
        .meta
        .path
        .as_ref()
        .map_or_else(|| "built-in".to_string(), |p| p.display().to_string());
    format!(
        "<skill>\n<name>{}</name>\n<path>{path}</path>\n{}\n</skill>",
        skill.meta.name,
        skill.content.trim_end()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_skill_md() {
        let raw = r#"---
name: code-review
description: Senior code review
tags: [review, quality]
when_to_use: Use when asked to review code or a PR.
---

# Code Review

Do the review.
"#;
        let skill = parse_skill_md(raw, SkillSource::BuiltIn).unwrap();
        assert_eq!(skill.meta.name, "code-review");
        assert_eq!(skill.meta.description, "Senior code review");
        assert_eq!(skill.meta.tags, vec!["review", "quality"]);
        assert_eq!(
            skill.meta.when_to_use.as_deref(),
            Some("Use when asked to review code or a PR.")
        );
        assert!(skill.meta.user_invocable);
        assert!(skill.meta.argument_hint.is_none());
        assert!(skill.content.contains("# Code Review"));
        assert!(skill.content.contains("Do the review."));
    }

    #[test]
    fn test_parse_user_invocable_false() {
        let raw = "---\nname: model-only\ndescription: hidden\ntags: []\nuser_invocable: false\n---\ncontent";
        let skill = parse_skill_md(raw, SkillSource::BuiltIn).unwrap();
        assert!(!skill.meta.user_invocable);
    }

    #[test]
    fn test_parse_user_invocable_hyphenated() {
        let raw = "---\nname: model-only\ndescription: hidden\ntags: []\nuser-invocable: false\n---\ncontent";
        let skill = parse_skill_md(raw, SkillSource::BuiltIn).unwrap();
        assert!(!skill.meta.user_invocable);
    }

    #[test]
    fn test_parse_user_invocable_default_true() {
        let raw = "---\nname: visible\ndescription: shown\ntags: []\n---\ncontent";
        let skill = parse_skill_md(raw, SkillSource::BuiltIn).unwrap();
        assert!(skill.meta.user_invocable);
    }

    #[test]
    fn test_parse_argument_hint() {
        let raw = "---\nname: pdf\ndescription: Generate PDF\ntags: []\nargument_hint: <file_path>\n---\ncontent";
        let skill = parse_skill_md(raw, SkillSource::BuiltIn).unwrap();
        assert_eq!(skill.meta.argument_hint.as_deref(), Some("<file_path>"));
    }

    #[test]
    fn test_parse_argument_hint_hyphenated() {
        let raw = "---\nname: pdf\ndescription: Generate PDF\ntags: []\nargument-hint: <output_dir>\n---\ncontent";
        let skill = parse_skill_md(raw, SkillSource::BuiltIn).unwrap();
        assert_eq!(skill.meta.argument_hint.as_deref(), Some("<output_dir>"));
    }

    #[test]
    fn test_list_user_invocable_excludes_model_only() {
        let mut registry = SkillRegistry::default();
        registry.add_builtin("user-skill", "for users", None, "content");
        // Manually insert a model-only skill
        registry.skills.insert(
            "model-skill".to_string(),
            Skill {
                meta: SkillMeta {
                    name: "model-skill".to_string(),
                    description: "model only".to_string(),
                    tags: vec![],
                    when_to_use: None,
                    user_invocable: false,
                    argument_hint: None,
                    source: SkillSource::BuiltIn,
                    path: None,
                },
                content: "secret".to_string(),
            },
        );
        assert_eq!(registry.list().len(), 2);
        assert_eq!(registry.list_user_invocable().len(), 1);
        assert_eq!(registry.list_user_invocable()[0].name, "user-skill");
    }

    #[test]
    fn test_get_returns_full_skill() {
        let mut registry = SkillRegistry::default();
        registry.add_builtin("test", "desc", None, "body");
        let skill = registry.get("test").unwrap();
        assert_eq!(skill.meta.name, "test");
        assert_eq!(skill.content, "body");
    }

    /// A field's value is YAML, on one line or several. What YAML refuses, or
    /// takes for something other than a text, is read as it is written.
    #[test]
    fn a_field_is_read_as_yaml() {
        let folded = "Checks a pull request before review.";
        for (written, read) in [
            (">\n  Checks a pull request\n  before review.", folded),
            (">-\n  Checks a pull request\n\n  before review.\n", folded),
            ("|\n  Checks a pull request\n  before review.", folded),
            ("Checks a pull request\n  before review.", folded),
            ("\n  Checks a pull request before review.", folded),
            ("\"Checks a pull request\n  before review.\"", folded),
            ("\"Before a merge\"", "Before a merge"),
            ("'It''s before a merge'", "It's before a merge"),
            (r#""Say \"go\": it runs""#, r#"Say "go": it runs"#),
            ("Before a merge # not after", "Before a merge"),
            ("Build for AWS: ECS", "Build for AWS: ECS"),
            ("Build for C#: now # soon", "Build for C#: now"),
            ("[issue] [pr] # either", "[issue] [pr]"),
            ("# to be written", ""),
            (
                r#"Use on a merge. Phrases: "merge it", "ship: now"."#,
                r#"Use on a merge. Phrases: "merge it", "ship: now"."#,
            ),
            (">\n  name: not a field", "name: not a field"),
            ("[issue description]", "[issue description]"),
            ("[file] [line]", "[file] [line]"),
            ("<file_path>", "<file_path>"),
            ("\"a\" or \"b\"", "\"a\" or \"b\""),
            ("*.rs files", "*.rs files"),
            ("`cargo` runs", "`cargo` runs"),
            ("1.10", "1.10"),
            ("", ""),
        ] {
            let raw = format!(
                "---\nname: demo\ndescription: {written}\nwhen_to_use: {written}\n\
                 argument-hint: {written}\nuser_invocable: false # hidden\n---\ncontent"
            );
            let meta = parse_skill_md(&raw, SkillSource::User).unwrap().meta;
            let some = (!read.is_empty()).then_some(read);
            assert_eq!(meta.name, "demo", "{written}");
            assert_eq!(meta.description, read, "{written}");
            assert_eq!(meta.when_to_use.as_deref(), some, "{written}");
            assert_eq!(meta.argument_hint.as_deref(), some, "{written}");
            assert!(!meta.user_invocable, "{written}");
        }
    }

    /// Front matter may be indented as a whole.
    #[test]
    fn indented_front_matter_has_the_same_fields() {
        for indent in ["  ", "\t"] {
            let raw = [
                "---",
                "",
                "name: demo",
                "description: >",
                "  A skill",
                "  for tests",
                "user_invocable: false",
            ]
            .join(&format!("\n{indent}"));
            let meta = parse_skill_md(&format!("{raw}\n---\ncontent"), SkillSource::User)
                .unwrap()
                .meta;
            assert_eq!(meta.name, "demo", "{indent:?}");
            assert_eq!(meta.description, "A skill for tests", "{indent:?}");
            assert!(!meta.user_invocable, "{indent:?}");
        }
    }

    /// A list of tags is read in each of YAML's ways, and a field Koda doesn't
    /// know changes none that it does, whatever is in it.
    #[test]
    fn tags_are_a_yaml_list_and_other_fields_are_left_alone() {
        for (tags, read) in [
            ("[a, 'b c']", &["a", "b c"][..]),
            ("\n  - a\n  - b c", &["a", "b c"]),
            ("\n- a\n# note: x\n- b c", &["a", "b c"]),
            ("[\n  a,\n  b c,\n]", &["a", "b c"]),
            ("[a, 2]", &["a", "2"]),
            ("\n  - a\n  - 3", &["a", "3"]),
            ("[]", &[]),
            ("a, b", &[]),
        ] {
            let raw = format!(
                "---\nname: demo\n# a comment: here\nallowed-tools: Bash(git: *), \"\n\
                 metadata:\n  name: other\n  description: other\ntags: {tags}\n\
                 description: Mine\n---\ncontent"
            );
            let meta = parse_skill_md(&raw, SkillSource::User).unwrap().meta;
            assert_eq!(meta.tags, read, "{tags}");
            assert_eq!(
                (&*meta.name, &*meta.description),
                ("demo", "Mine"),
                "{tags}"
            );
        }
    }

    #[test]
    fn test_parse_when_to_use_absent() {
        let raw = "---\nname: minimal\ndescription: minimal skill\ntags: []\n---\ncontent";
        let skill = parse_skill_md(raw, SkillSource::BuiltIn).unwrap();
        assert!(skill.meta.when_to_use.is_none());
    }

    #[test]
    fn test_parse_no_frontmatter() {
        assert!(parse_skill_md("# Just markdown", SkillSource::BuiltIn).is_err());
    }

    #[test]
    fn test_parse_no_name() {
        let raw = "---\ndescription: no name\n---\ncontent";
        assert!(parse_skill_md(raw, SkillSource::BuiltIn).is_err());
    }

    #[test]
    fn test_builtin_skills_load() {
        let mut registry = SkillRegistry::default();
        registry.load_builtin();
        assert!(registry.len() >= 2);
        assert!(registry.activate("code-review").is_some());
        assert!(registry.activate("security-audit").is_some());
        assert!(registry.activate("simplify").is_some());
        assert!(registry.activate("debug").is_some());
        assert!(registry.activate("create-agent").is_some());
        assert!(registry.activate("create-skill").is_some());
        assert!(registry.activate("koda-docs").is_some());
    }

    #[test]
    fn each_built_in_skill_is_named_as_its_folder() {
        let mut registry = SkillRegistry::default();
        registry.load_builtin();
        let folders: Vec<&str> = BUILTIN_FILES
            .iter()
            .filter_map(|(path, _)| path.strip_suffix("/SKILL.md"))
            .collect();
        assert_eq!(registry.len(), folders.len(), "every SKILL.md parses");
        for folder in folders {
            assert_eq!(registry.get(folder).unwrap().meta.name, folder);
        }
    }

    #[test]
    fn built_in_skills_are_written_to_disk_once_and_given_their_paths() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let registry = SkillRegistry::discover_in(project.path(), Some(home.path()));

        let system = home.path().join("skills/.system");
        for (relative, contents) in BUILTIN_FILES {
            assert_eq!(
                &std::fs::read_to_string(system.join(relative)).unwrap(),
                contents
            );
        }
        let review = registry.get("create-agent").unwrap();
        assert_eq!(
            review.meta.path.as_deref(),
            Some(system.join("create-agent/SKILL.md").as_path())
        );
        assert!(mention_block(review).contains(".system/create-agent/SKILL.md</path>"));
        assert!(
            registry.errors().is_empty(),
            "`.system` isn't read as a user skill"
        );
        assert_eq!(
            registry.list().len(),
            BUILTIN_FILES
                .iter()
                .filter(|(p, _)| p.ends_with("/SKILL.md"))
                .count()
        );

        // The same build leaves them alone...
        std::fs::write(system.join("left-alone"), "").unwrap();
        install_builtin_skills(home.path()).unwrap();
        assert!(system.join("left-alone").exists());
        // ...and another build's are replaced whole.
        std::fs::write(system.join(SYSTEM_SKILLS_MARKER), "another build\n").unwrap();
        install_builtin_skills(home.path()).unwrap();
        assert!(!system.join("left-alone").exists());
        assert!(system.join("debug/SKILL.md").is_file());
        let leftovers: Vec<_> = std::fs::read_dir(home.path().join("skills"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, [std::ffi::OsString::from(".system")]);
    }

    #[test]
    fn built_in_skills_keep_working_when_they_cant_be_written() {
        let home = tempfile::tempdir().unwrap();
        // A file where the skills folder should be.
        std::fs::write(home.path().join("skills"), "").unwrap();
        let project = tempfile::tempdir().unwrap();
        let registry = SkillRegistry::discover_in(project.path(), Some(home.path()));
        let debug = registry.get("debug").unwrap();
        assert_eq!(debug.meta.path, None);
        assert!(mention_block(debug).contains("<path>built-in</path>"));
    }

    /// A file of the repository, from its root.
    fn repo_file(relative: &str) -> String {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        std::fs::read_to_string(root.join(relative)).expect(relative)
    }

    #[test]
    fn create_agent_ships_the_built_in_agents_as_they_are() {
        for name in ["explore", "task"] {
            let agent = repo_file(&format!("koda-core/agents/{name}.json"));
            let shipped = BUILTIN_FILES
                .iter()
                .find(|(p, _)| *p == format!("create-agent/references/{name}.json"))
                .unwrap()
                .1;
            assert_eq!(shipped, agent, "copy koda-core/agents/{name}.json again");
        }
    }

    #[test]
    fn koda_docs_lists_every_page_of_the_manual() {
        let summary = repo_file("docs/src/SUMMARY.md");
        let pages =
            |text: &str, prefix: &str, suffix: &str| -> std::collections::BTreeSet<String> {
                text.split(prefix)
                    .skip(1)
                    .filter_map(|rest| rest.split_once(suffix).map(|(page, _)| page.to_string()))
                    .collect()
            };
        let manual = pages(&summary, "](./", ".md)");
        let mut registry = SkillRegistry::default();
        registry.load_builtin();
        let skill = &registry.get("koda-docs").unwrap().content;
        let listed = pages(skill, "https://lijunzh.github.io/koda/", ".html");
        assert_eq!(
            listed, manual,
            "koda-docs' pages and docs/src/SUMMARY.md differ"
        );
    }

    /// Pin the create-agent + create-skill bundled skills so they don't get
    /// silently broken. Each assertion maps to a specific user-facing failure:
    /// missing front-matter field => skill won't load; missing key guidance
    /// in the body => generated agents/skills will have known footguns.
    #[test]
    fn test_creation_skills_are_complete() {
        let mut registry = SkillRegistry::default();
        registry.load_builtin();

        // ── create-agent ────────────────────────────────────────
        let agent = registry
            .get("create-agent")
            .expect("create-agent skill must load");
        assert!(
            agent.meta.when_to_use.is_some(),
            "create-agent needs when_to_use for auto-activation"
        );
        // The body must include the trust footgun warning — this is
        // the #1 thing that breaks generated agents if missing (#1250).
        // Pre-#1250 the equivalent footgun was `write_access`; post-#1250
        // the canonical mechanism is the `trust` field.
        let agent_body = registry.activate("create-agent").unwrap();
        assert!(
            agent_body.contains("trust"),
            "create-agent must teach the trust field (post-#1250)"
        );
        assert!(
            agent_body.contains("footgun") || agent_body.contains("silently"),
            "create-agent must warn about the trust default-deny footgun"
        );
        // Both scope paths documented + correct personal path.
        assert!(
            agent_body.contains(".koda/agents/"),
            "create-agent must document project-scope path"
        );
        assert!(
            agent_body.contains("~/.config/koda/agents/"),
            "create-agent must document personal-scope path (~/.config/koda/, NOT ~/.koda/)"
        );
        // Reference to a canonical example so the model can crib, one that
        // ships beside the skill.
        assert!(
            agent_body.contains("references/explore.json"),
            "create-agent must point at a reference example"
        );

        // ── create-skill ────────────────────────────────────────
        let skill = registry
            .get("create-skill")
            .expect("create-skill skill must load");
        assert!(
            skill.meta.when_to_use.is_some(),
            "create-skill needs when_to_use for auto-activation"
        );
        let skill_body = registry.activate("create-skill").unwrap();
        // Frontmatter fields the model must teach.
        assert!(
            skill_body.contains("when_to_use"),
            "create-skill must teach the when_to_use field"
        );
        // Both scope paths documented + correct personal path.
        assert!(
            skill_body.contains(".koda/skills/"),
            "create-skill must document project-scope path"
        );
        assert!(
            skill_body.contains("~/.config/koda/skills/"),
            "create-skill must document personal-scope path"
        );
        // Reference to a canonical example so the model can crib: a built-in
        // skill beside it, never a path in Koda's source tree.
        assert!(
            skill_body.contains("../security-audit/SKILL.md"),
            "create-skill must point at a reference example"
        );
        for body in [&agent_body, &skill_body] {
            assert!(!body.contains("koda-skills/") && !body.contains("koda-core/"));
        }
    }

    #[test]
    fn test_search() {
        let mut registry = SkillRegistry::default();
        registry.load_builtin();

        let results = registry.search("review");
        // code-review and simplify both contain "review" in their metadata
        assert!(!results.is_empty());
        assert!(results.iter().any(|s| s.name == "code-review"));

        let results = registry.search("security");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "security-audit");
    }

    #[test]
    fn test_search_by_tag() {
        let mut registry = SkillRegistry::default();
        registry.load_builtin();

        let results = registry.search("owasp");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "security-audit");
    }

    #[test]
    fn test_add_builtin_injects_skill() {
        let mut registry = SkillRegistry::default();
        registry.add_builtin(
            "my-app-docs",
            "My app user manual",
            Some("Use when the user asks about the app."),
            "# My App\n\nDo stuff.",
        );
        assert_eq!(registry.len(), 1);
        let content = registry.activate("my-app-docs").unwrap();
        assert!(content.contains("Do stuff."));
        // Source must be BuiltIn
        let meta = registry.list();
        assert!(matches!(meta[0].source, SkillSource::BuiltIn));
        assert_eq!(
            meta[0].when_to_use.as_deref(),
            Some("Use when the user asks about the app.")
        );
    }

    #[test]
    fn test_add_builtin_overwrites_same_name() {
        let mut registry = SkillRegistry::default();
        registry.add_builtin("docs", "v1", None, "version one");
        registry.add_builtin("docs", "v2", None, "version two");
        assert_eq!(registry.len(), 1);
        assert!(registry.activate("docs").unwrap().contains("version two"));
    }

    #[test]
    fn test_list_sorted() {
        let mut registry = SkillRegistry::default();
        registry.load_builtin();

        let list = registry.list();
        let names: Vec<&str> = list.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "code-review",
                "create-agent",
                "create-skill",
                "debug",
                "koda-docs",
                "security-audit",
                "simplify"
            ]
        );
    }

    #[test]
    fn test_directory_discovery() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("my-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: my-skill\ndescription: test\ntags: []\n---\n# Test",
        )
        .unwrap();

        let mut registry = SkillRegistry::default();
        registry.load_directory(tmp.path(), SkillSource::Project);
        assert_eq!(registry.len(), 1);
        assert!(registry.activate("my-skill").is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_skill_folder_is_followed_but_a_linked_skill_file_is_not() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let write = |dir: &Path, name: &str| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: test\n---\n# {name}"),
            )
            .unwrap();
        };
        write(&elsewhere.path().join("shared"), "shared");
        write(&elsewhere.path().join("file-only"), "file-only");
        std::os::unix::fs::symlink(elsewhere.path().join("shared"), root.path().join("shared"))
            .unwrap();
        let linked_file = root.path().join("linked-file");
        std::fs::create_dir_all(&linked_file).unwrap();
        std::os::unix::fs::symlink(
            elsewhere.path().join("file-only/SKILL.md"),
            linked_file.join("SKILL.md"),
        )
        .unwrap();
        // A link to itself doesn't stop discovery.
        std::os::unix::fs::symlink(root.path(), root.path().join("loop")).unwrap();

        let mut registry = SkillRegistry::default();
        registry.load_directory(root.path(), SkillSource::User);

        let shared = registry.get("shared").expect("the linked folder's skill");
        assert_eq!(
            shared.meta.path.as_deref(),
            Some(root.path().join("shared/SKILL.md").as_path())
        );
        assert!(registry.get("file-only").is_none());
        assert_eq!(registry.len(), 1);
        assert!(registry.errors().is_empty());
    }

    #[test]
    fn a_skill_file_that_doesnt_parse_is_reported_with_its_reason() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("good");
        let broken = dir.path().join("broken");
        let not_a_skill = dir.path().join("notes");
        for d in [&good, &broken, &not_a_skill] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(
            good.join("SKILL.md"),
            "---\nname: good\ndescription: Works\n---\nBody",
        )
        .unwrap();
        std::fs::write(
            broken.join("SKILL.md"),
            "---\ndescription: no name\n---\nBody",
        )
        .unwrap();

        let mut registry = SkillRegistry::default();
        registry.load_directory(dir.path(), SkillSource::Project);

        let loaded = registry.get("good").unwrap();
        assert_eq!(
            loaded.meta.path.as_deref(),
            Some(good.join("SKILL.md").as_path())
        );
        assert_eq!(
            registry.errors(),
            [SkillError {
                path: broken.join("SKILL.md"),
                message: "its frontmatter has no `name:`".into(),
            }]
        );
    }

    #[test]
    fn dollar_mentions_are_read_as_codex_reads_them() {
        assert_eq!(
            mentioned_names("use $review-pr on this, then $lint:fix and $review-pr again"),
            vec!["review-pr", "lint:fix"]
        );
        assert_eq!(mentioned_names("$deploy"), vec!["deploy"]);
        assert_eq!(
            mentioned_names("costs $5"),
            vec!["5"],
            "the caller checks it's a skill"
        );
        assert!(
            mentioned_names("echo $PATH and $home").is_empty(),
            "shell variables"
        );
        assert!(mentioned_names("a lone $ sign, $ and $").is_empty());
        assert_eq!(mentioned_names("(see $notes.)"), vec!["notes"]);
        assert_eq!(
            mentioned_names("héllo $café"),
            vec!["caf"],
            "ASCII names only"
        );
    }

    #[test]
    fn a_mentioned_skill_is_sent_in_codexs_block() {
        let raw = "---\nname: checklist\ndescription: d\ntags: []\n---\nCheck the tests.\n\n";
        let mut skill = parse_skill_md(raw, SkillSource::Project).unwrap();
        assert_eq!(
            mention_block(&skill),
            "<skill>\n<name>checklist</name>\n<path>built-in</path>\nCheck the tests.\n</skill>"
        );
        skill.meta.path = Some("/p/.koda/skills/checklist/SKILL.md".into());
        assert!(mention_block(&skill).contains("<path>/p/.koda/skills/checklist/SKILL.md</path>"));
    }

    /// The manual's page on skills has every built-in skill, and every field
    /// of a `SKILL.md`.
    #[test]
    fn the_manual_lists_every_skill_and_field() {
        let page = repo_file("docs/src/skills.md");
        let table = page
            .split("## Built-in skills")
            .nth(1)
            .expect("the section");
        let (built_in, rest) = table.split_once("\n## ").expect("a section after it");
        for (file, _) in BUILTIN_FILES {
            let name = file.split('/').next().unwrap();
            assert!(built_in.contains(&format!("`{name}`")), "no skill {name}");
        }
        let source = include_str!("lib.rs");
        let body = source.split("pub struct SkillMeta {").nth(1).unwrap();
        for line in body.split("\n}").next().unwrap().lines() {
            let Some((field, _)) = line
                .trim()
                .strip_prefix("pub ")
                .and_then(|l| l.split_once(':'))
            else {
                continue;
            };
            // Koda fills these in; no `SKILL.md` has them.
            if !["source", "path"].contains(&field) {
                assert!(rest.contains(&format!("| `{field}` |")), "no field {field}");
            }
        }
    }
}
