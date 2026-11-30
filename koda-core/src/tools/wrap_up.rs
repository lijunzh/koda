//! WrapUp tool — the next-step box at the end of a turn.
//!
//! Claude Code's desktop app gives its model a tool to call when a turn's
//! work is done: a two- or three-sentence recap and, when the turn leaves the
//! user a decision, one question with one or two answers, the recommended one
//! first. The app draws a box under the turn's last message: the recap dimmed,
//! the question, and a button per answer, the first the primary one; a button
//! sends its words as the user's next message. Codex has no counterpart, so
//! this follows Claude's app (Koda follows Claude Code for what the user sees).
//!
//! The call changes nothing: the front ends read its arguments from the
//! turn's tool-call item, as they read `TodoWrite`'s. Its result tells the
//! model to write its closing message next, as Claude's does, so the box
//! never stands in for the answer.

use crate::providers::ToolDefinition;
use crate::tools::{Tool, ToolEffect, ToolExecCtx, ToolResult};
use async_trait::async_trait;
use serde_json::{Value, json};

/// The tool's name.
pub const NAME: &str = "WrapUp";

/// The most answers a question may have, as Claude's box allows.
pub const MAX_ANSWERS: usize = 2;

/// Return tool definitions for the LLM.
pub fn definitions() -> Vec<ToolDefinition> {
    vec![ToolDefinition {
        name: NAME.to_string(),
        description: "Fill the next-step box shown under your answer: a short recap and, \
            when the next move is the user's call, one question with buttons that answer it. \
            Every turn in which you changed files, ran commands or did multi-step work ends \
            with one call, made once the work is done and before your closing message. Skip \
            it for short answers, conversation and a quick read-and-explain turn. Most turns \
            leave no question: send the recap alone and no box is drawn. After the call, write \
            your closing message, your answer in full: the box never replaces it."
            .to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "recap": {
                    "type": "string",
                    "description": "Two or three short sentences to the user, about 300 \
                        characters: what is now true or changed, then where it stands, \
                        including what is not done or not verified. No recommendation here."
                },
                "ask": {
                    "type": "string",
                    "description": "One question, only when the next move is the user's call: \
                        a choice of approach, a go-ahead or an approval. The decision alone, in \
                        one short sentence, without reasons, a recommendation or the options \
                        the answers give. Omit it when nothing waits on the user."
                },
                "answers": {
                    "type": "array",
                    "items": { "type": "string" },
                    "maxItems": MAX_ANSWERS,
                    "description": "The buttons that answer `ask`, required with it: 1 to 3 \
                        words each, as the user would reply (\"Yes, fix it\", \"Not now\"). \
                        The first accepts your recommendation and is the primary button; add a \
                        second only when it is a realistic alternative. A click sends the \
                        words as the user's next message."
                }
            },
            "required": ["recap"]
        }),
    }]
}

/// A call's arguments, checked: the recap, and the question with its answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextStep {
    /// What is now true, and where it stands.
    pub recap: String,
    /// The one question and its answers, the recommended one first.
    pub ask: Option<(String, Vec<String>)>,
}

/// Read a call's arguments, or say what is wrong with them.
pub fn parse(args: &Value) -> Result<NextStep, String> {
    let text = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let recap = text("recap").ok_or("`recap` is required: two or three sentences.")?;
    let answers: Vec<String> = args
        .get("answers")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let ask = match text("ask") {
        None => None,
        Some(_) if answers.is_empty() => {
            return Err("`ask` needs one or two `answers`, the recommended one first.".into());
        }
        Some(_) if answers.len() > MAX_ANSWERS => {
            return Err(format!("At most {MAX_ANSWERS} `answers`."));
        }
        Some(ask) => Some((ask, answers)),
    };
    Ok(NextStep { recap, ask })
}

/// `WrapUp` — the next-step box.
pub struct WrapUpTool;

#[async_trait]
impl Tool for WrapUpTool {
    fn name(&self) -> &'static str {
        NAME
    }
    fn definition(&self) -> ToolDefinition {
        definitions().remove(0)
    }
    fn classify(&self, _args: &Value) -> ToolEffect {
        // It changes nothing: the front ends draw it from the call.
        ToolEffect::ReadOnly
    }
    async fn execute(&self, _ctx: &ToolExecCtx<'_>, args: &Value) -> ToolResult {
        let (output, success) = match parse(args) {
            Ok(NextStep { ask: Some(_), .. }) => (
                "Shown in the next-step box with your question. Now write your closing \
                 message: your answer in full, the last thing you say this turn. Don't \
                 repeat the question in it."
                    .to_string(),
                true,
            ),
            Ok(NextStep { ask: None, .. }) => (
                "Nothing waits on the user, so no box is drawn. Now write your closing \
                 message: your answer in full, the last thing you say this turn."
                    .to_string(),
                true,
            ),
            Err(why) => (why, false),
        };
        ToolResult {
            output,
            success,
            full_output: None,
            images: Vec::new(),
            exit_code: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recap_alone_draws_no_box() {
        let step = parse(&json!({"recap": " Done. "})).unwrap();
        assert_eq!(step.recap, "Done.");
        assert_eq!(step.ask, None);
    }

    #[test]
    fn a_question_keeps_its_answers_in_order() {
        let step = parse(&json!({
            "recap": "Built.",
            "ask": "Merge it?",
            "answers": ["Yes, merge", "Not yet"]
        }))
        .unwrap();
        assert_eq!(
            step.ask,
            Some((
                "Merge it?".to_string(),
                vec!["Yes, merge".to_string(), "Not yet".to_string()]
            ))
        );
    }

    #[test]
    fn a_question_needs_one_or_two_answers() {
        assert!(parse(&json!({"recap": "x", "ask": "Go?"})).is_err());
        assert!(parse(&json!({"recap": "x", "ask": "Go?", "answers": ["a", "b", "c"]})).is_err());
        assert!(parse(&json!({"ask": "Go?", "answers": ["a"]})).is_err());
    }

    #[test]
    fn the_schema_asks_for_the_recommended_answer_first() {
        let def = definitions().remove(0);
        assert_eq!(def.name, "WrapUp");
        assert_eq!(def.parameters["required"], json!(["recap"]));
        let answers = def.parameters["properties"]["answers"]["description"]
            .as_str()
            .unwrap();
        assert!(answers.contains("accepts your recommendation"), "{answers}");
    }
}
