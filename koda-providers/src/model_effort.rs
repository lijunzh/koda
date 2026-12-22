//! Reasoning effort per model: the levels a model takes, and the one Koda
//! sends when nobody chose.
//!
//! The levels come from the Models API once it has answered
//! ([`crate::model_alias::ensure_live_claude_ids`]), as Codex's come from its
//! model catalog, so a new Claude model's levels can be chosen before Koda
//! knows it. The API doesn't say which level is a model's default, so the
//! defaults are a table here, which also has the levels for when there is no
//! answer. A model that isn't in the table gets no effort unless one was
//! chosen, so its server's default applies. A current Claude model that
//! neither knows is taken to have every level, as each line's newest does. Each default is what
//! Claude Code sent for that model when it was added, `medium` for the 5.5 and
//! 5.6 models and `high` for Fable and those before, so Koda thinks as hard as its peer does on the same model.
//! The default is sent, not left out: the API treats a model's own default the
//! same either way, and the log then names the level used.
//!
//! A level someone chose that the model doesn't take is handled by who chose
//! it. One typed for this run ([`crate::model_effort::check_typed`]) is
//! refused with the levels listed, since a person can fix it. One from an
//! agent config, or carried across a model switch, drops to the highest level
//! at or below it, once with a warning ([`crate::model_effort::applied`]),
//! since nobody is there to ask and a 400 would end the run.
//!
//! Koda is built for the current Claude models: the latest model always
//! outranks backward compatibility (`DESIGN.md`). A Claude model missing from
//! the table is treated as current, on its own default effort. The older line
//! ([`crate::model_effort::is_older_claude`]) is recognized only to warn
//! ([`crate::model_effort::older_claude_notice`]).

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use crate::model_alias::ClaudeLines;

/// Effort levels from least to most thinking.
pub const LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// What one model takes.
#[derive(Debug, PartialEq, Eq)]
pub struct ModelEffort {
    /// Levels the model accepts, in [`LEVELS`] order.
    pub levels: &'static [&'static str],
    /// The level sent when nobody chose one.
    pub default: &'static str,
}

/// Claude's adaptive-thinking models take the whole ladder.
const CLAUDE_LADDER: &[&str] = &LEVELS;

/// Claude models whose effort Koda sets, by API id. Claude Code 2.1.296's
/// choices, captured against a local stub on 2026-11-03 (Fable 5.2 on
/// 2026-11-14, with Fable 5.1 as the control), and 2.1.354's for Sonnet 5.6
/// and Opus 5.6, captured the same way on 2026-12-22. These models also reject a
/// `budget_tokens` thinking budget.
const TABLE: &[(&str, ModelEffort)] = &[
    (
        "claude-fable-5-2",
        ModelEffort {
            levels: CLAUDE_LADDER,
            default: "high",
        },
    ),
    (
        "claude-haiku-5-5",
        ModelEffort {
            levels: CLAUDE_LADDER,
            default: "medium",
        },
    ),
    (
        "claude-sonnet-5-6",
        ModelEffort {
            levels: CLAUDE_LADDER,
            default: "medium",
        },
    ),
    (
        "claude-opus-5-6",
        ModelEffort {
            levels: CLAUDE_LADDER,
            default: "medium",
        },
    ),
    (
        "claude-sonnet-5-5",
        ModelEffort {
            levels: CLAUDE_LADDER,
            default: "medium",
        },
    ),
    (
        "claude-opus-5-5",
        ModelEffort {
            levels: CLAUDE_LADDER,
            default: "medium",
        },
    ),
    (
        "claude-fable-5-1",
        ModelEffort {
            levels: CLAUDE_LADDER,
            default: "high",
        },
    ),
    (
        "claude-fable-5",
        ModelEffort {
            levels: CLAUDE_LADDER,
            default: "high",
        },
    ),
    (
        "claude-opus-5",
        ModelEffort {
            levels: CLAUDE_LADDER,
            default: "high",
        },
    ),
    (
        "claude-sonnet-5",
        ModelEffort {
            levels: CLAUDE_LADDER,
            default: "high",
        },
    ),
];

/// `id` without its `-YYYYMMDD` snapshot date, if it has one.
fn undated(id: &str) -> &str {
    match id.rsplit_once('-') {
        Some((base, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => base,
        _ => id,
    }
}

/// The table entry for `model`: an API id, with or without a `-YYYYMMDD`
/// snapshot date, or an alias such as `claude-haiku`.
pub fn lookup(model: &str) -> Option<&'static ModelEffort> {
    let resolved = crate::model_alias::resolve(model).map(|r| r.model_id);
    let id = undated(resolved.as_deref().unwrap_or(model));
    TABLE.iter().find(|(name, _)| *name == id).map(|(_, e)| e)
}

/// The levels `model` takes, in [`LEVELS`] order: the Models API's when it
/// has answered this run and lists the model, else the table's, else every
/// level for a Claude model newer than both. Empty for a model that takes
/// none; `None` for an older Claude model or another maker's.
pub fn levels(model: &str) -> Option<&'static [&'static str]> {
    levels_with(model, crate::model_alias::live_lines())
}

/// [`levels`] against an explicit Models API answer.
fn levels_with<'a>(model: &str, live: Option<&'a ClaudeLines>) -> Option<&'a [&'static str]> {
    let resolved = crate::model_alias::resolve(model).map(|r| r.model_id);
    let id = resolved.as_deref().unwrap_or(model);
    live.and_then(|lines| {
        // As listed, else by its name without the snapshot date, which the
        // id or the listing may have.
        lines.efforts.get(id).or_else(|| {
            let same = |listed: &str| undated(listed) == undated(id);
            lines
                .efforts
                .iter()
                .find_map(|(listed, levels)| same(listed).then_some(levels))
        })
    })
    .map(Vec::as_slice)
    .or_else(|| lookup(model).map(|entry| entry.levels))
    .or_else(|| (id.starts_with("claude-") && !is_older_claude(id)).then_some(CLAUDE_LADDER))
}

/// Claude models that take a task budget (`task-budgets-2026-03-13`), by
/// API id, from the Claude API's task budgets page (2026-12-22). Sonnet 5,
/// Opus 4.6, Sonnet 4.6 and Haiku 4.5 don't.
const TASK_BUDGET_MODELS: &[&str] = &[
    "claude-fable-5-2",
    "claude-mythos-5-2",
    "claude-fable-5-1",
    "claude-mythos-5-1",
    "claude-fable-5",
    "claude-mythos-5",
    "claude-mythos-preview",
    "claude-opus-5-6",
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-sonnet-5-6",
    "claude-sonnet-5-5",
    "claude-haiku-5-5",
    "claude-opus-4-8",
    "claude-opus-4-7",
];

/// Whether `model` (an API id, a snapshot or an alias) takes the Claude
/// API's task budget.
pub fn takes_task_budget(model: &str) -> bool {
    let resolved = crate::model_alias::resolve(model).map(|r| r.model_id);
    let id = undated(resolved.as_deref().unwrap_or(model));
    TASK_BUDGET_MODELS.contains(&id)
}

/// Whether `model` (an API id, a snapshot or an alias) takes the Claude
/// API's tool search tool, so its MCP tools can be deferred: Claude Haiku,
/// Sonnet and Opus 4.5 and later, and every Claude 5 model.
pub fn takes_tool_search(model: &str) -> bool {
    let resolved = crate::model_alias::resolve(model).map(|r| r.model_id);
    let id = resolved.as_deref().unwrap_or(model);
    let Some(rest) = id.strip_prefix("claude-") else {
        return false;
    };
    let mut parts = rest.split('-');
    let family = parts.next().unwrap_or_default();
    let major: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let minor: u32 = parts
        .next()
        .filter(|p| p.len() < 3)
        .and_then(|p| p.parse().ok())
        .unwrap_or(0);
    match family {
        "fable" | "mythos" => true,
        "opus" | "sonnet" | "haiku" => (major, minor) >= (4, 5),
        _ => false,
    }
}

/// The level to send to `model`, given the one chosen for the session, if
/// any. `None` sends nothing: for a model that isn't in the table when no
/// level was chosen, and for one with no levels ([`levels`]).
///
/// A chosen level the model doesn't take drops to the highest it takes at or
/// below, and one that isn't a level at all falls back to the default. Either
/// way a warning is logged once per model and level.
pub fn applied(model: &str, chosen: Option<&str>) -> Option<&'static str> {
    applied_with(model, chosen, crate::model_alias::live_lines())
}

/// [`applied`] against an explicit Models API answer.
fn applied_with(
    model: &str,
    chosen: Option<&str>,
    live: Option<&ClaudeLines>,
) -> Option<&'static str> {
    let levels = levels_with(model, live).unwrap_or_default();
    let default = lookup(model)
        .map(|entry| entry.default)
        .filter(|level| levels.contains(level));
    let Some(chosen) = chosen else {
        return default;
    };
    if let Some(level) = levels.iter().find(|l| **l == chosen) {
        return Some(level);
    }
    let applied = match LEVELS.iter().position(|l| *l == chosen) {
        Some(rank) => levels
            .iter()
            .rev()
            .find(|l| LEVELS.iter().position(|x| x == *l) <= Some(rank))
            .copied()
            .or(default),
        None => default,
    };
    let instead = applied.unwrap_or("none, so the model's own default applies");
    warn_once(
        model,
        chosen,
        &format!("{model} doesn't take effort {chosen:?}; sending {instead}"),
    );
    applied
}

/// Check a level typed for this run. `Err` says which levels `model` takes.
/// A model whose levels aren't known takes whatever its server takes, so it
/// passes.
pub fn check_typed(model: &str, level: &str) -> Result<(), String> {
    match levels(model) {
        Some([]) => Err(format!("{model} doesn't take an effort.")),
        Some(levels) if !levels.contains(&level) => Err(format!(
            "{model} doesn't take effort {level:?}. Use one of: {}.",
            levels.join(", ")
        )),
        _ => Ok(()),
    }
}

/// A thinking budget reached a Claude request, from an agent file or a
/// setting meant for Gemini: it isn't sent, since current Claude models take
/// effort and refuse a budget. Logged once per model.
pub fn warn_ignored_thinking_budget(model: &str) {
    warn_once(
        model,
        "thinking budget",
        &format!("{model} takes no thinking budget, so it isn't sent; set the effort instead"),
    );
}

/// Whether `model` is from the older Claude line, which Koda no longer
/// adapts to: Claude 2 and 3, Instant, and the 4.x Haiku, Sonnet and Opus.
pub fn is_older_claude(model: &str) -> bool {
    let id = model.to_ascii_lowercase();
    ["claude-2", "claude-3", "claude-instant"]
        .iter()
        .any(|prefix| id.starts_with(prefix))
        || ["haiku", "sonnet", "opus"]
            .iter()
            .any(|line| id.starts_with(&format!("claude-{line}-4")))
}

/// The warning for an older Claude model, the first time it's used in this
/// process; `None` for a current model, or one already warned about.
pub fn older_claude_notice(model: &str) -> Option<String> {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    if !is_older_claude(model) {
        return None;
    }
    let first = SEEN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(model.to_string());
    first.then(|| {
        format!(
            "{model} is an older Claude model. Koda is built for the current ones and no \
             longer adapts to older models, so requests may fail. Pick a current model with /model."
        )
    })
}

/// The effort a request to `provider` carries, for the log: on Anthropic
/// what [`applied`] gives, the chosen one passed through elsewhere.
pub fn sent(provider: &str, model: &str, chosen: Option<&str>) -> Option<String> {
    match provider {
        "anthropic" => applied(model, chosen).map(str::to_string),
        _ => chosen.map(str::to_string),
    }
}

/// Log `message` once per model and `what`: a setting that's corrected on
/// every request shouldn't fill the log.
fn warn_once(model: &str, what: &str, message: &str) {
    static SEEN: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();
    let first = SEEN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((model.to_string(), what.to_string()));
    if first {
        tracing::warn!(model, "{message}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_claude_code() {
        for (model, level) in [
            ("claude-haiku-5-5", "medium"),
            ("claude-sonnet-5-6", "medium"),
            ("claude-opus-5-6", "medium"),
            ("claude-sonnet-5-5", "medium"),
            ("claude-opus-5-5", "medium"),
            ("claude-fable-5-2", "high"),
            ("claude-fable-5-1", "high"),
            ("claude-opus-5", "high"),
            ("claude-sonnet-5", "high"),
        ] {
            assert_eq!(applied(model, None), Some(level), "{model}");
        }
    }

    #[test]
    fn lookup_reads_snapshots_and_aliases() {
        let haiku = lookup("claude-haiku-5-5");
        assert!(haiku.is_some());
        assert_eq!(lookup("claude-haiku-5-5-20261001"), haiku);
        assert_eq!(lookup("claude-haiku"), haiku);
        // `claude-opus-5` must not be found as a prefix of `claude-opus-5-5`.
        assert_eq!(applied("claude-opus-5-5", None), Some("medium"));
        assert_eq!(applied("claude-opus-5", None), Some("high"));
    }

    #[test]
    fn task_budgets_go_to_the_models_that_take_them() {
        assert!(takes_task_budget("claude-haiku-5-5"));
        assert!(takes_task_budget("claude-haiku-5-5-20261001"));
        assert!(takes_task_budget("claude-opus-5"));
        assert!(takes_task_budget("claude-opus-5-6"));
        assert!(takes_task_budget("claude-sonnet-5-6"));
        assert!(!takes_task_budget("claude-sonnet-5"));
        assert!(!takes_task_budget("claude-opus-4-6"));
        assert!(!takes_task_budget("qwen3.8-flash-next"));
    }

    #[test]
    fn tool_search_goes_to_claude_4_5_and_later() {
        for model in [
            "claude-haiku-5-5",
            "claude-sonnet-5",
            "claude-opus-5-5",
            "claude-opus-4-6",
            "claude-haiku-4-5-20251001",
            "claude-sonnet-4-5-20250929",
            "claude-fable-5-2",
            "claude-haiku",
        ] {
            assert!(takes_tool_search(model), "{model}");
        }
        for model in [
            "claude-opus-4-1",
            "claude-sonnet-4-20250514",
            "claude-3-7-sonnet",
            "qwen3.8-flash-next",
            "gpt-5",
        ] {
            assert!(!takes_tool_search(model), "{model}");
        }
    }

    #[test]
    fn a_model_not_in_the_table_gets_nothing() {
        assert_eq!(applied("claude-opus-9", None), None);
        assert_eq!(applied("ornith", Some("high")), None);
        assert!(check_typed("ornith", "anything").is_ok());
    }

    /// With no answer from the Models API about it, a current Claude model
    /// Koda has no entry for still gets the level chosen; an older one, or
    /// another maker's, gets none.
    #[test]
    fn a_chosen_level_reaches_a_claude_model_nobody_knows() {
        let other = ClaudeLines::default();
        for live in [None, Some(&other)] {
            for (model, chosen, sent) in [
                ("claude-opus-9", Some("high"), Some("high")),
                ("claude-opus-9", Some("minimal"), None),
                ("claude-opus-9", None, None),
                ("claude-haiku-4-5-20251001", Some("high"), None),
                ("ornith", Some("high"), None),
            ] {
                assert_eq!(
                    applied_with(model, chosen, live),
                    sent,
                    "{model} {chosen:?}"
                );
            }
        }
    }

    /// The Models API's levels hold for a model Koda has no entry for, and
    /// win over the table's for one it has.
    #[test]
    fn the_models_apis_levels_come_before_the_tables() {
        let live = ClaudeLines {
            efforts: [
                ("claude-opus-9".to_string(), vec!["low", "medium", "high"]),
                ("claude-haiku-5-5".to_string(), vec!["low", "medium"]),
                ("claude-haiku-9-20270101".to_string(), vec![]),
                ("claude-opus-5-5".to_string(), vec!["high"]),
            ]
            .into(),
            ..Default::default()
        };
        for (model, chosen, sent) in [
            ("claude-opus-9", Some("high"), Some("high")),
            ("claude-opus-9-20270101", Some("low"), Some("low")),
            // Not a level it takes: the highest below it.
            ("claude-opus-9", Some("max"), Some("high")),
            // Nobody chose, or not a level at all: the API's own default.
            ("claude-opus-9", None, None),
            ("claude-opus-9", Some("minimal"), None),
            ("claude-haiku-5-5", Some("max"), Some("medium")),
            // Listed as taking none, by its dated id.
            ("claude-haiku-9", Some("high"), None),
            ("claude-haiku-9-20270101", Some("high"), None),
            // The table's default isn't one of the API's levels.
            ("claude-opus-5-5", None, None),
            // Not in the answer: the table's.
            ("claude-sonnet-5-6", Some("max"), Some("max")),
        ] {
            assert_eq!(
                applied_with(model, chosen, Some(&live)),
                sent,
                "{model} {chosen:?}"
            );
        }
    }

    #[test]
    fn a_chosen_level_is_sent_and_an_unknown_one_falls_back() {
        assert_eq!(applied("claude-sonnet-5-5", Some("high")), Some("high"));
        assert_eq!(applied("claude-sonnet-5-5", Some("max")), Some("max"));
        assert_eq!(
            applied("claude-sonnet-5-5", Some("minimal")),
            Some("medium")
        );
    }

    #[test]
    fn a_typed_level_the_model_does_not_take_is_refused_with_the_list() {
        assert!(check_typed("claude-haiku-5-5", "xhigh").is_ok());
        // One Koda doesn't know has every current model's levels.
        assert!(check_typed("claude-opus-9", "max").is_ok());
        assert!(check_typed("claude-opus-9", "minimal").is_err());
        let err = check_typed("claude-haiku-5-5", "ultra").unwrap_err();
        assert!(err.contains("low, medium, high, xhigh, max"), "{err}");
    }

    #[test]
    fn the_older_line_is_recognized_and_warned_about_once() {
        for older in [
            "claude-haiku-4-5-20251001",
            "claude-sonnet-4-6",
            "claude-opus-4-8",
            "claude-3-5-sonnet-20241022",
            "claude-3-opus-20240229",
            "claude-2.1",
            "claude-instant-1.2",
        ] {
            assert!(is_older_claude(older), "{older}");
        }
        for current in [
            "claude-haiku-5-5",
            "claude-sonnet-5",
            "claude-opus-5-5",
            "claude-fable-5-2",
            "claude-opus-9",
            "claude-mythos-5",
        ] {
            assert!(!is_older_claude(current), "{current}");
        }
        assert!(older_claude_notice("claude-opus-4-7").is_some());
        assert!(older_claude_notice("claude-opus-4-7").is_none(), "once");
        assert!(older_claude_notice("claude-opus-5-5").is_none());
    }
}
