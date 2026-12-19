//! A user's turn input, made into the message the model is sent, as Codex's
//! core resolves a turn's `UserInput` (`core/src/session/turn.rs`,
//! `core/src/plugins/mentions.rs`, the `codex-user-input` crate) while its
//! app server only checks and forwards it. The text parts come first, in
//! order; then each mentioned file's contents (or a folder's listing, or
//! why it wasn't read), each mentioned MCP resource, the instruction files
//! of the mentioned paths' subfolders, each named skill's instructions, and
//! the output schema's instruction. Images go beside the text.

use koda_protocol::turn::UserInput;

use crate::mcp::manager::SharedMcpManager;
use crate::providers::ImageData;
use crate::session::KodaSession;

/// What the model is sent for a user's turn.
#[derive(Debug, Clone)]
pub struct UserMessage {
    /// The message's text.
    pub text: String,
    /// Its images: given, read from a path, or from a mention.
    pub images: Vec<ImageData>,
}

/// Input that can't be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputError {
    /// An `image` part's `url` isn't a base64 `data:` URL.
    ImageUrl,
    /// A `localImage` part's file isn't an image Koda can read.
    NotAnImage(String),
}

impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ImageUrl => {
                f.write_str("an image part's url must be a data: URL with base64 content")
            }
            Self::NotAnImage(path) => write!(f, "{path} isn't an image Koda can read"),
        }
    }
}

impl std::error::Error for InputError {}

/// What making the message needs beyond the session.
pub struct InputContext<'a> {
    /// The config's `file_mentions`: whether a mentioned file is read and
    /// attached, or left for the model to read.
    pub file_mentions: bool,
    /// The session's MCP servers, for an `@server:uri` resource mention.
    pub mcp: Option<&'a SharedMcpManager>,
    /// The turn's output schema, whose instruction ends the message.
    pub output_schema: Option<&'a serde_json::Value>,
}

impl KodaSession {
    /// `input` as the model is sent it. Mentioned files are read here, on
    /// the host's machine, under the Read tool's rules. A subfolder's
    /// instruction file goes once per open session.
    pub async fn user_message(
        &mut self,
        input: &[UserInput],
        context: InputContext<'_>,
    ) -> Result<UserMessage, InputError> {
        use crate::tools::mention::Mentioned;
        let text = koda_protocol::turn::text_of(input);
        let mut images: Vec<ImageData> = Vec::new();
        let mut mentions: Vec<String> = Vec::new();
        let mut skills: Vec<&str> = Vec::new();
        for part in input {
            match part {
                UserInput::Text { .. } => {}
                UserInput::Image { url } => {
                    let (media_type, data) =
                        koda_protocol::turn::data_url(url).ok_or(InputError::ImageUrl)?;
                    images.push(ImageData {
                        media_type: media_type.to_string(),
                        base64: data.to_string(),
                    });
                }
                UserInput::LocalImage { path } => match self.agent.tools.read_mention(path).await {
                    Mentioned::Image(image) => images.push(image),
                    _ => return Err(InputError::NotAnImage(path.clone())),
                },
                UserInput::Skill { name, .. } => skills.push(name),
                UserInput::Mention { path, .. } => mentions.push(path.clone()),
            }
        }
        let message = self
            .with_mentions(&text, &mentions, &mut images, &context)
            .await;
        let message = self.with_skills(message, &text, &skills);
        let text = match context.output_schema {
            Some(schema) => format!("{message}\n\n{}", crate::output_schema::instruction(schema)),
            None => message,
        };
        Ok(UserMessage { text, images })
    }

    /// `input` with each mentioned file's contents after it, or a
    /// directory's listing, or why it wasn't read, unless `file_mentions` is
    /// off, when the model gets the paths to read itself, as Codex leaves
    /// them. Mentioned images join `images`.
    async fn with_mentions(
        &mut self,
        input: &str,
        mentions: &[String],
        images: &mut Vec<ImageData>,
        context: &InputContext<'_>,
    ) -> String {
        use crate::tools::mention::{Mentioned, mention_context};
        if mentions.is_empty() {
            return input.to_string();
        }
        if !context.file_mentions {
            let paths: Vec<&str> = mentions.iter().map(String::as_str).collect();
            return format!(
                "{input}\n\n(Mentioned, not attached; read them if you need them: {})",
                paths.join(", ")
            );
        }
        let mut read = Vec::new();
        let mut resources = Vec::new();
        for mention in mentions {
            if let Some((server, uri)) = resource_mention(context.mcp, mention).await {
                resources.push(read_resource(context.mcp, server, uri, images).await);
                continue;
            }
            match self.agent.tools.read_mention(mention).await {
                Mentioned::Image(image) => images.push(image),
                other => read.push((mention.clone(), other)),
            }
        }
        let mut message = match mention_context(&read) {
            Some(context) => format!("{input}\n\n{context}"),
            None => input.to_string(),
        };
        for resource in resources {
            message.push_str("\n\n");
            message.push_str(&resource);
        }
        for instructions in self.folder_instructions_for(mentions) {
            message.push_str("\n\n");
            message.push_str(&instructions);
        }
        message
    }

    /// The instruction files of the subfolders holding the mentioned paths
    /// that this session hasn't sent yet, as Claude Code adds the `CLAUDE.md`
    /// of an `@` file's folder and the folders above it: root first, each
    /// once.
    fn folder_instructions_for(&mut self, mentions: &[String]) -> Vec<String> {
        let root = self.agent.project_root.clone();
        let shown_root = root.canonicalize().unwrap_or_else(|_| root.clone());
        let mut found = Vec::new();
        for mention in mentions {
            let path = std::path::Path::new(mention);
            for file in crate::memory::nested_instruction_files(&root, path) {
                if !self.sent_folder_instructions.insert(file.clone()) {
                    continue;
                }
                let Ok(content) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let shown = file.strip_prefix(&shown_root).unwrap_or(&file);
                let folder = shown.parent().unwrap_or(shown);
                found.push(crate::prompt::folder_instructions_context(
                    &shown.display().to_string(),
                    &folder.display().to_string(),
                    &content,
                ));
            }
        }
        found
    }

    /// `message` with the instructions of each skill the user named after it,
    /// as Codex sends a `$name` skill: those picked (`skill` parts), then each
    /// `$name` in `input` that names one. A model-only skill
    /// (`user_invocable: false`) isn't the user's to load, and a `$name` that
    /// names no skill stays text.
    fn with_skills(&self, message: String, input: &str, picked: &[&str]) -> String {
        let registry = &self.agent.tools.skill_registry;
        let mut names: Vec<&str> = picked.to_vec();
        for name in crate::skills::mentioned_names(input) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let blocks: Vec<String> = names
            .into_iter()
            .filter_map(|name| registry.get(name))
            .filter(|skill| skill.meta.user_invocable)
            .map(crate::skills::mention_block)
            .collect();
        if blocks.is_empty() {
            return message;
        }
        format!("{message}\n\n{}", blocks.join("\n\n"))
    }
}

/// An `@server:uri` mention's server and URI, as Claude Code names an MCP
/// resource: one of the session's connected servers, a colon, and a URI
/// with a scheme. Anything else is a path.
async fn resource_mention<'a>(
    mcp: Option<&SharedMcpManager>,
    path: &'a str,
) -> Option<(&'a str, &'a str)> {
    let (server, uri) = path.split_once(':')?;
    if !uri.contains("://") {
        return None;
    }
    mcp?.read()
        .await
        .is_connected(server)
        .then_some((server, uri))
}

/// Read MCP resource `uri` from `server` for the model, as Claude Code
/// attaches a mentioned resource: its text, marked as data, as MCP results
/// are; an image goes with the turn's images.
async fn read_resource(
    mcp: Option<&SharedMcpManager>,
    server: &str,
    uri: &str,
    images: &mut Vec<ImageData>,
) -> String {
    use crate::mcp::client::ResourceContent;
    /// The most of a resource's text sent, as Read's own cap keeps a
    /// mention from filling the window.
    const MAX_CHARS: usize = 100_000;
    let open = format!("<resource server=\"{server}\" uri=\"{uri}\">");
    let Some(mcp) = mcp else {
        return format!("{open}\nNo MCP servers.\n</resource>");
    };
    let contents = match mcp.read().await.read_resource(server, uri).await {
        Ok(contents) => contents,
        Err(e) => return format!("{open}\nNot read: {e:#}\n</resource>"),
    };
    let mut parts = Vec::new();
    for content in contents {
        match content {
            ResourceContent::Text { text, .. } => {
                let total = text.chars().count();
                let mut text: String = text.chars().take(MAX_CHARS).collect();
                if total > MAX_CHARS {
                    text.push_str(&format!("\n[Cut at {MAX_CHARS} of {total} characters.]"));
                }
                parts.push(crate::untrusted::wrap(&format!("{server}:{uri}"), &text));
            }
            ResourceContent::Blob {
                mime_type: Some(mime),
                blob,
            } if mime.starts_with("image/") => {
                let (ready, _) = crate::tools::media::prepare_mcp_images(vec![(mime, blob)]);
                parts.push(if ready.is_empty() {
                    "An image that couldn't be read, not attached.".to_string()
                } else {
                    "An image, attached.".to_string()
                });
                images.extend(ready);
            }
            ResourceContent::Blob { mime_type, blob } => parts.push(format!(
                "Binary content ({}, about {} bytes), not attached.",
                mime_type.as_deref().unwrap_or("unknown type"),
                blob.len() / 4 * 3
            )),
        }
    }
    if parts.is_empty() {
        parts.push("It's empty.".to_string());
    }
    format!("{open}\n{}\n</resource>", parts.join("\n"))
}
