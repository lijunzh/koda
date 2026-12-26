//! AskUser tool — explicit clarification requests from the model.
//!
//! When the model needs information it cannot infer from context, it calls
//! this tool instead of guessing or stalling. The user picks one of the
//! choices, or types an answer.
//!
//! ## Parameters
//!
//! - **`question`** (required) — The question to ask the user
//! - **`options`** (optional) — Answers to offer
//!
//! ## When the model should use this
//!
//! - Ambiguous instructions ("fix the tests" — which tests?)
//! - Missing context (API keys, environment details)
//! - Design decisions that need human input
//!
//! ## When the model should NOT use this
//!
//! - Information available in the codebase (use Read/Grep instead)
//! - Binary yes/no confirmations (the approval flow handles those)
//!
//! Classified as `ReadOnly` — no side effects, no approval prompt.
//! Handled directly in `execute_tools_sequential` (needs `sink` + `cmd_rx`).

use crate::providers::ToolDefinition;
use koda_protocol::item::UserInputOption;
use serde_json::json;

/// What the model is told when the user answered a question with nothing.
pub const NO_ANSWER: &str = "User did not provide an answer.";

/// Return tool definitions for the LLM.
pub fn definitions() -> Vec<ToolDefinition> {
    vec![ToolDefinition {
        name: "AskUser".to_string(),
        description: "Ask the user a specific question when you need clarification \
            before proceeding. Use this instead of guessing. \
            Keep the question to one short, direct sentence. What the user needs to \
            see to decide, such as a draft or what you found, goes in your message \
            before the call. \
            Provide options when the answer is one of a known set of choices, \
            with the one you recommend first."
            .to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "question": {
                    "type": "string",
                    "description": "The question to ask the user"
                },
                "options": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "label": {
                                "type": "string",
                                "description": "The choice, in 1-5 words"
                            },
                            "description": {
                                "type": "string",
                                "description": "One short sentence on what you will do if the \
                                    user picks it: what you change, run or send, and any \
                                    cost"
                            }
                        },
                        "required": ["label", "description"]
                    },
                    "description": "Answer choices, in display order. Put the recommended \
                        choice first and end its label with \" (Recommended)\"; it starts \
                        selected. Don't include an \"Other\" choice: the user can always \
                        type their own answer. Omit for a free-text question."
                }
            },
            "required": ["question"]
        }),
    }]
}

/// The call's answer choices. One given as plain text, as a model may still
/// send it, is a label with nothing to explain it; one without a label is
/// left out.
pub(crate) fn options(args: &serde_json::Value) -> Vec<UserInputOption> {
    let text = |value: &serde_json::Value| value.as_str().unwrap_or("").trim().to_string();
    args["options"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|option| match option {
            serde_json::Value::String(label) => label.trim().into(),
            option => UserInputOption {
                label: text(&option["label"]),
                description: text(&option["description"]),
            },
        })
        .filter(|option| !option.label.is_empty())
        .collect()
}

// =============================================================
// Tool trait implementation (#1265 item 5, PR-8/N).
//
// `AskUser` is **special** — it's intercepted by
// `execute_tools_sequential` (which has the sink + cmd_rx needed
// to wait on user input). The trait impl below preserves the
// pre-#1265 "this branch should not be reached in normal flow"
// failure path: the dispatch fast path will only ever invoke this
// if something has gone wrong upstream. Same shape as `InvokeAgent`.
// =============================================================

use crate::tools::{Tool, ToolEffect, ToolExecCtx, ToolResult};
use async_trait::async_trait;

/// `AskUser` — prompt the user for input mid-conversation.
pub struct AskUserTool;

#[async_trait]
impl Tool for AskUserTool {
    fn name(&self) -> &'static str {
        "AskUser"
    }
    fn definition(&self) -> ToolDefinition {
        definitions()
            .into_iter()
            .find(|d| d.name == "AskUser")
            .expect("ask_user::definitions() must contain AskUser")
    }
    fn classify(&self, _args: &serde_json::Value) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    async fn execute(&self, _ctx: &ToolExecCtx<'_>, _args: &serde_json::Value) -> ToolResult {
        ToolResult {
            output: "AskUser is handled by the inference loop.".to_string(),
            success: false,
            full_output: None,
            images: Vec::new(),
            exit_code: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def() -> ToolDefinition {
        definitions().remove(0)
    }

    #[test]
    fn test_definitions_returns_exactly_one_tool() {
        assert_eq!(definitions().len(), 1);
    }

    #[test]
    fn test_tool_name_is_ask_user() {
        assert_eq!(def().name, "AskUser");
    }

    #[test]
    fn test_description_is_non_empty() {
        assert!(!def().description.is_empty());
    }

    #[test]
    fn test_question_is_required() {
        let required = def().parameters["required"].clone();
        let required_fields: Vec<&str> = required
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(required_fields.contains(&"question"));
    }

    #[test]
    fn test_options_is_not_required() {
        let required = def().parameters["required"].clone();
        let required_fields: Vec<&str> = required
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(!required_fields.contains(&"options"));
    }

    #[test]
    fn test_options_is_array_type() {
        let options_type = &def().parameters["properties"]["options"]["type"];
        assert_eq!(options_type.as_str().unwrap(), "array");
    }

    #[test]
    fn options_put_the_recommended_choice_first() {
        // As Codex's `request_user_input` asks: first, marked "(Recommended)".
        let options = def().parameters["properties"]["options"]["description"].clone();
        let options = options.as_str().unwrap();
        assert!(options.contains("recommended choice first"), "{options}");
        assert!(options.contains("(Recommended)"), "{options}");
    }

    #[test]
    fn test_question_is_string_type() {
        let q_type = &def().parameters["properties"]["question"]["type"];
        assert_eq!(q_type.as_str().unwrap(), "string");
    }
}
