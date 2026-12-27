//! Input processing: `@path` mentions, dragged-in images and pastes.
//!
//! An `@path` mention stays in the text as typed and goes to the host as a
//! path, which reads it on its own machine under the Read tool's rules, as
//! Claude Code includes an `@` file. An image dragged in as a bare path is
//! the client's own file, so the client loads it and sends its bytes.

use koda_client::protocol::pasted;
use koda_client::protocol::turn::UserInput;
use std::path::{Path, PathBuf};

// ── @file pre-processor ────────────────────────────────────────

/// An image dragged in as a bare path, sent with the prompt as the
/// protocol's `ImageInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageData {
    /// MIME type (e.g. "image/png", "image/jpeg").
    pub media_type: String,
    /// Base64-encoded image bytes.
    pub base64: String,
}

/// Result of processing user input.
#[derive(Debug)]
pub struct ProcessedInput {
    /// The prompt: the input as typed, `@path` mentions included; only
    /// dragged-in images leave it.
    pub prompt: String,
    /// The paths mentioned with `@`, in order, each once: sent as the
    /// protocol's `mentions` for the host to read.
    pub mentions: Vec<String>,
    /// Images dragged in as bare paths, base64-encoded.
    pub images: Vec<ImageData>,
}

/// Image file extensions we recognize for multi-modal input.
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// Detect if a file path refers to an image by extension.
fn is_image_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    IMAGE_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

/// Determine MIME type from file extension.
fn mime_type_for(path: &str) -> &'static str {
    let lower = path.to_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".bmp") {
        "image/bmp"
    } else {
        "application/octet-stream"
    }
}

/// Strip surrounding quotes from a token (terminals often quote dragged paths).
fn strip_quotes(s: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = s
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    s
}

/// Remove shell escape backslashes from a path (POSIX only).
///
/// Handles paths like `/Users/foo/Screenshot\ 2026-04-09\ at\ 4.37.01\u{202f}PM.png`
/// by stripping single backslashes used as escape chars while preserving
/// literal backslashes (`\\` → `\`).
///
/// Borrowed from Gemini CLI's `unescapePath` and Claude Code's
/// `stripBackslashEscapes`.
fn unescape_path(path: &str) -> String {
    if cfg!(windows) {
        // On Windows, backslashes are path separators — don't strip them.
        return path.to_string();
    }
    let mut result = String::with_capacity(path.len());
    let mut chars = path.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            // Backslash: consume the next char literally (space, parens, etc.)
            if let Some(next) = chars.next() {
                result.push(next);
            } else {
                // Trailing backslash — keep it
                result.push(c);
            }
        } else {
            result.push(c);
        }
    }
    result
}

/// One piece of the user's input.
#[derive(Debug, PartialEq)]
enum Piece {
    Token(String),
    Space(String),
    /// A paste, with the mark it came with.
    Pasted(String),
}

/// The `[Image #N]` markers in `text`, in their order.
pub(crate) fn image_markers(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices("[Image #").filter_map(|(at, start)| {
        let rest = text.get(at + start.len()..)?;
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        (digits > 0 && rest.get(digits..)?.starts_with(']'))
            .then(|| text.get(at..at + start.len() + digits + 1))
            .flatten()
    })
}

/// Shell-aware tokenizer that keeps backslash-escaped and quoted paths intact.
///
/// Unlike `split_whitespace()`, this handles:
/// - Backslash-escaped spaces: `path\ with\ spaces` → single token
/// - Quoted strings: `"path with spaces"` or `'path with spaces'` → single token
/// - Regular whitespace splitting for everything else
///
/// Whitespace comes back too, as its own pieces, so the pieces joined are
/// exactly the input.
///
/// Inspired by Gemini CLI's regex-based `@path` parsing and Claude Code's
/// `stripBackslashEscapes`.
fn split_shell_aware(input: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();

    while let Some(&c) = chars.peek() {
        match c {
            // ── Whitespace: flush current token ──
            ' ' | '\t' | '\n' | '\r' => {
                if !current.is_empty() {
                    pieces.push(Piece::Token(std::mem::take(&mut current)));
                }
                match pieces.last_mut() {
                    Some(Piece::Space(space)) => space.push(c),
                    _ => pieces.push(Piece::Space(c.to_string())),
                }
                chars.next();
            }
            // ── Backslash: escape the next character ──
            '\\' => {
                chars.next(); // consume '\\'
                // Keep the backslash + next char as-is in the token
                // (unescape_path strips them later for path tokens)
                current.push('\\');
                if let Some(&next) = chars.peek() {
                    current.push(next);
                    chars.next();
                }
            }
            // ── Quoted string: consume until matching close quote ──
            // The apostrophe of "what's in @README.md" is a letter of the word,
            // and opens none.
            '"' | '\'' if quoted_len(&current, chars.clone()).is_some() => {
                let len = quoted_len(&current, chars.clone()).unwrap_or(1);
                current.extend(chars.by_ref().take(len));
            }
            // ── Regular character ──
            _ => {
                current.push(c);
                chars.next();
            }
        }
    }
    if !current.is_empty() {
        pieces.push(Piece::Token(current));
    }
    pieces
}

/// How many characters the quoted text has that `rest` starts with, its quotes
/// included, after `word`; `None` where the quote mark opens none. It has to be
/// closed. A single one is an apostrophe between letters: such a one opens
/// nothing, and closes nothing.
fn quoted_len(word: &str, rest: impl Iterator<Item = char>) -> Option<usize> {
    let mut rest = rest.enumerate().peekable();
    let (_, quote) = rest.next()?;
    let single = quote == '\'';
    if single && word.ends_with(char::is_alphanumeric) {
        return None;
    }
    while let Some((at, c)) = rest.next() {
        let within_a_word = single && rest.peek().is_some_and(|(_, next)| next.is_alphanumeric());
        if c == quote && !within_a_word {
            return Some(at + 1);
        }
    }
    None
}

/// The pieces of `input`, each marked paste as one of its own.
fn pieces(input: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut rest = 0;
    for paste in pasted::find(input) {
        let (start, end) = (paste.at.start, paste.at.end);
        pieces.extend(split_shell_aware(
            input.get(rest..start).unwrap_or_default(),
        ));
        let whole = input.get(start..end).unwrap_or_default();
        pieces.push(Piece::Pasted(whole.to_string()));
        rest = end;
    }
    pieces.extend(split_shell_aware(input.get(rest..).unwrap_or_default()));
    pieces
}

/// Check if a token looks like a bare file path (absolute, ~/, or ./ prefixed).
fn looks_like_file_path(token: &str) -> bool {
    let cleaned = strip_quotes(token);
    // Also try with backslash escapes removed
    let unescaped = unescape_path(cleaned);
    let check = |s: &str| -> bool {
        s.starts_with('/')
            || s.starts_with("~/")
            || s.starts_with("./")
            || s.starts_with("..")
            // Windows absolute paths: C:\\ or D:\\
            || (s.len() >= 3
                && s.as_bytes()[0].is_ascii_alphabetic()
                && s.as_bytes()[1] == b':'
                && (s.as_bytes()[2] == b'\\' || s.as_bytes()[2] == b'/'))
    };
    check(cleaned) || check(&unescaped)
}

/// The images `--image` names, read in order: a path that isn't an image
/// file, or can't be read, stops the start, as Codex's
/// `--image` does.
pub fn load_images(paths: &[PathBuf]) -> anyhow::Result<Vec<ImageData>> {
    paths
        .iter()
        .map(|path| {
            let shown = path.display().to_string();
            anyhow::ensure!(is_image_file(&shown), "--image {shown}: not an image file");
            let bytes = std::fs::read(path)
                .map_err(|e| anyhow::anyhow!("--image {shown}: couldn't read it: {e}"))?;
            use base64::Engine;
            Ok(ImageData {
                media_type: mime_type_for(&shown).to_string(),
                base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
            })
        })
        .collect()
}

/// Try to load an image file, returning the ImageData if successful.
fn try_load_image(path: &Path, display_path: &str) -> Option<ImageData> {
    match std::fs::read(path) {
        Ok(bytes) => {
            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            let media_type = mime_type_for(display_path).to_string();
            Some(ImageData {
                media_type,
                base64: b64,
            })
        }
        Err(_) => {
            eprintln!("  \x1b[33m\u{26a0} Could not read image: {display_path}\x1b[0m");
            None
        }
    }
}

/// Resolve a bare path token to an absolute path, expanding ~ and
/// stripping shell escapes.
fn resolve_bare_path(token: &str) -> Option<PathBuf> {
    let cleaned = strip_quotes(token);
    let unescaped = unescape_path(cleaned);
    let path_str = unescaped.as_str();
    if let Some(rest) = path_str.strip_prefix("~/") {
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .ok()?;
        Some(PathBuf::from(home).join(rest))
    } else {
        let p = PathBuf::from(path_str);
        if p.is_absolute() {
            Some(p)
        } else {
            // Relative paths like ./foo or ../foo — resolve from cwd
            std::env::current_dir().ok().map(|cwd| cwd.join(path_str))
        }
    }
}

/// Remove the spaces an attachment leaves behind, stopping at a newline.
fn drop_trailing_spaces(prompt: &mut String) {
    prompt.truncate(prompt.trim_end_matches([' ', '\t']).len());
}

/// The image a paste names when the paste is just one image file's path,
/// as a terminal pastes a file dropped on it; `None` for anything else.
pub(crate) fn dropped_image(pasted: &str) -> Option<ImageData> {
    let token = pasted.trim();
    let unescaped = unescape_path(strip_quotes(token));
    if token.is_empty() || !looks_like_file_path(token) || !is_image_file(&unescaped) {
        return None;
    }
    let resolved = resolve_bare_path(token)?;
    if !resolved.is_file() {
        return None;
    }
    try_load_image(&resolved, &resolved.display().to_string())
}

/// The images whose `[Image #N]` markers are still in `text`, in the order
/// the markers appear. One deleted from the text is left out, as in Claude
/// Code and Codex.
pub(crate) fn images_by_marker(text: &str, pasted: &[(String, ImageData)]) -> Vec<ImageData> {
    let mut found: Vec<(usize, &ImageData)> = pasted
        .iter()
        .filter_map(|(marker, image)| text.find(marker.as_str()).map(|at| (at, image)))
        .collect();
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, image)| image.clone()).collect()
}

/// The markers of a prompt that was sent as `text` with `images`, each with its
/// image: what [`images_by_marker`] put in order, the images dragged in as paths
/// after them. None at all when they don't add up, as after a prompt that was
/// sent without one of its images: a wrong image is worse than none.
pub(crate) fn images_by_their_markers(
    text: &str,
    images: Vec<ImageData>,
) -> Vec<(String, ImageData)> {
    let mut markers: Vec<&str> = Vec::new();
    for marker in image_markers(text) {
        if !markers.contains(&marker) {
            markers.push(marker);
        }
    }
    let dragged_in = process_input(text).images.len();
    if images.len() != markers.len() + dragged_in {
        return Vec::new();
    }
    let markers = markers.into_iter().map(str::to_string);
    markers.zip(images).collect()
}

/// The path an `@` token names: unquoted and unescaped, without the
/// punctuation that ends a sentence or clause around it (`@a.rs,` or
/// `(see @a.rs).`). A quoted path is taken as written. Whether it exists is
/// the host's to say, so nothing here looks.
fn mention_path(raw: &str) -> String {
    let quoted = raw.starts_with(['"', '\'']);
    let mut path = unescape_path(strip_quotes(raw));
    if quoted {
        return path;
    }
    loop {
        let trimmed = path.trim_end_matches([',', ';', ':', '!', '?', ')']);
        // A final `.` ends a sentence, unless it is part of `.` or `..`.
        let trimmed = match trimmed.strip_suffix('.') {
            Some(rest) if !rest.is_empty() && !rest.ends_with(['.', '/']) => rest,
            _ => trimmed,
        };
        if trimmed.len() == path.len() || trimmed.is_empty() {
            return path;
        }
        path = trimmed.to_string();
    }
}

/// Scan input for `@path` mentions and bare image paths (drag-and-drop):
/// the mentions are collected for the host, the images loaded here.
///
/// The prompt keeps the input's text exactly, newlines and indentation
/// included, `@path` mentions too. A dragged-in image leaves with the spaces
/// before it, or the whitespace after it when it opens the prompt. A paste that
/// is marked already, in a prompt the user rewound to, stays as it is: a path
/// taken out of it would make its mark's length wrong.
pub fn process_input(input: &str) -> ProcessedInput {
    let mut prompt = String::new();
    let mut mentions: Vec<String> = Vec::new();
    let mut images = Vec::new();

    for piece in pieces(input) {
        let token = match piece {
            Piece::Token(token) => token,
            Piece::Pasted(pasted) => {
                prompt.push_str(&pasted);
                continue;
            }
            Piece::Space(space) => {
                let opens_prompt = prompt.is_empty() && !input.starts_with(&space);
                if !opens_prompt {
                    prompt.push_str(&space);
                }
                continue;
            }
        };

        // ── @path mentions ────────────────────────────────────
        // Kept in the text as typed; the host reads the file.
        if let Some(raw_path) = token.strip_prefix('@') {
            if !raw_path.is_empty() {
                let path = mention_path(raw_path);
                if !mentions.contains(&path) {
                    mentions.push(path);
                }
            }
            prompt.push_str(&token);
            continue;
        }

        // ── Bare image paths (drag-and-drop) ──────────────────
        // Detect absolute/relative paths to image files pasted directly.
        // After shell-aware tokenization, paths with escaped spaces like
        // `/Users/foo/Screenshot\ 2026-04-09.png` arrive as one token.
        let unescaped = unescape_path(strip_quotes(&token));
        if looks_like_file_path(&token)
            && is_image_file(&unescaped)
            && let Some(resolved) = resolve_bare_path(&token)
            && resolved.exists()
        {
            let display = resolved.display().to_string();
            if let Some(img) = try_load_image(&resolved, &display) {
                images.push(img);
                drop_trailing_spaces(&mut prompt);
                continue;
            }
        }

        prompt.push_str(&token);
    }

    // Only a dragged-in image, with no words: say what to do with it.
    let prompt = if prompt.trim().is_empty() && !images.is_empty() {
        "Describe and analyze this image.".to_string()
    } else {
        prompt
    };

    ProcessedInput {
        prompt,
        mentions,
        images,
    }
}

/// A message's parts, in the order the model is sent them: the text, then
/// what it mentions and its images.
pub(crate) fn parts(text: String, mentions: Vec<String>, images: Vec<ImageData>) -> Vec<UserInput> {
    std::iter::once(UserInput::typed(text))
        .chain(mentions.into_iter().map(UserInput::mention))
        .chain(
            images
                .into_iter()
                .map(|image| UserInput::image(&image.media_type, &image.base64)),
        )
        .collect()
}

/// A paste of more than this many characters goes in the input box as a
/// marker, as Claude Code collapses one: "more than 800 characters or more
/// than three lines" (see [`PASTE_MARKER_LINES`]).
pub(crate) const PASTE_MARKER_CHARS: usize = 800;

/// A paste of more than this many lines goes in as a marker too.
pub(crate) const PASTE_MARKER_LINES: usize = 3;

/// Pasted text with its lines ended by `\n`: iTerm2 and tmux send `\r`, which
/// ran them together, as Codex notes.
pub(crate) fn pasted_lines(pasted: &str) -> String {
    pasted.replace("\r\n", "\n").replace('\r', "\n")
}

/// Whether `pasted` goes in the input box as a marker rather than as text.
pub(crate) fn is_large_paste(pasted: &str) -> bool {
    pasted.chars().count() > PASTE_MARKER_CHARS || pasted.lines().count() > PASTE_MARKER_LINES
}

/// The marker for paste number `n`, as Claude Code labels one:
/// `[Pasted text #1 +120 lines]`, or its characters for a single line.
pub(crate) fn paste_marker(n: usize, pasted: &str) -> String {
    match pasted.lines().count() {
        0 | 1 => format!("[Pasted text #{n} {} chars]", pasted.chars().count()),
        lines => format!("[Pasted text #{n} +{lines} lines]"),
    }
}

/// `text` with each paste's marker replaced by the paste, where the marker
/// is, tagged as pasted so the model can tell it from what was typed (the
/// system prompt says a paste can carry instructions the user didn't write).
/// A paste whose marker was deleted is left out. More than 40,000
/// characters of one paste are cut, with a note.
pub(crate) fn expand_pastes(text: &str, pastes: &[(String, String)]) -> String {
    // All are looked for in what the user typed, never in a paste, whether it
    // goes in here or came back with a prompt they rewound to. One put inside
    // another could end that one's mark early, and pass for typed from there.
    let already = pasted::find(text);
    let mut found: Vec<(usize, &str, &str)> = Vec::new();
    for (marker, content) in pastes {
        let free = |at: &usize| {
            !already.iter().any(|paste| paste.at.contains(at))
                && !found.iter().any(|(taken, ..)| taken == at)
        };
        let place = text
            .match_indices(marker.as_str())
            .map(|(at, _)| at)
            .find(free);
        if let Some(at) = place {
            found.push((at, marker, content));
        }
    }
    found.sort_by_key(|(at, ..)| *at);
    let mut out = text.to_string();
    // From the last to the first, so that the places before stay right.
    for (at, marker, content) in found.into_iter().rev() {
        out.replace_range(at..at + marker.len(), &pasted::mark(content));
    }
    out
}

/// Pastes as `(marker, text)`, oldest first.
pub(crate) type PasteList = Vec<(String, String)>;

/// The pastes behind the input box's `[Pasted text #N]` markers.
#[derive(Debug, Default)]
pub(crate) struct Pastes {
    /// Each marker and the paste behind it, oldest first.
    pub list: Vec<(String, String)>,
    /// The last paste number used this thread.
    count: usize,
}

impl Pastes {
    /// Put `pasted` in `textarea` as a marker at the cursor.
    pub(crate) fn insert(
        &mut self,
        textarea: &mut crate::composer::textarea::TextArea,
        pasted: &str,
    ) {
        self.count += 1;
        let marker = paste_marker(self.count, pasted);
        textarea.insert_element(&marker);
        self.list.push((marker, pasted.to_string()));
    }

    /// Set `textarea` to `text`, its markers marked again, with `pastes`
    /// behind them: a recalled or restored prompt.
    pub(crate) fn restore(
        &mut self,
        textarea: &mut crate::composer::textarea::TextArea,
        text: &str,
        pastes: Vec<(String, String)>,
    ) {
        textarea.set_text_clearing_elements("");
        textarea.insert_str(text);
        for (marker, _) in &pastes {
            if let Some(at) = text.find(marker.as_str()) {
                textarea.add_element_range(at..at + marker.len());
            }
        }
        self.count = self.count.max(highest_paste_number(&pastes));
        self.list = pastes;
    }

    /// Put `pastes` ahead of those here, as their text goes ahead of the
    /// box's: two can have the same marker, and each goes to its marker in
    /// this order.
    pub(crate) fn put_back(&mut self, pastes: PasteList) {
        self.count = self.count.max(highest_paste_number(&pastes));
        self.list.splice(..0, pastes);
    }

    /// The pastes, leaving none.
    pub(crate) fn take(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.list)
    }
}

/// The paste numbers `pastes` use, so new markers don't repeat them.
pub(crate) fn highest_paste_number(pastes: &[(String, String)]) -> usize {
    pastes
        .iter()
        .filter_map(|(marker, _)| {
            marker
                .strip_prefix("[Pasted text #")?
                .split(' ')
                .next()?
                .parse()
                .ok()
        })
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file dropped on a terminal arrives as its path, escaped as the
    /// terminal escapes it; anything but one image file's path isn't one.
    #[test]
    fn a_dropped_image_path_is_an_image() {
        let dir = tempfile::tempdir().unwrap();
        let shot = dir.path().join("shot 1.png");
        std::fs::write(&shot, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let escaped = shot.display().to_string().replace(' ', "\\ ");
        let image = dropped_image(&format!("{escaped} ")).expect("not taken as an image");
        assert_eq!(image.media_type, "image/png");

        let notes = dir.path().join("notes.txt");
        std::fs::write(&notes, "hi").unwrap();
        assert!(dropped_image(&notes.display().to_string()).is_none());
        assert!(dropped_image(&dir.path().join("gone.png").display().to_string()).is_none());
        assert!(dropped_image(&format!("look at {escaped}")).is_none());
        assert!(dropped_image("").is_none());
    }

    /// Images go in their markers' order, and one whose marker was deleted
    /// stays behind.
    #[test]
    fn images_follow_their_markers() {
        let image = |n: &str| ImageData {
            media_type: "image/png".into(),
            base64: n.into(),
        };
        let pasted = vec![
            ("[Image #1]".to_string(), image("one")),
            ("[Image #2]".to_string(), image("two")),
            ("[Image #3]".to_string(), image("three")),
        ];
        let sent = images_by_marker("compare [Image #3] with [Image #1]", &pasted);
        assert_eq!(sent, [image("three"), image("one")]);
        assert!(images_by_marker("no images", &pasted).is_empty());
    }

    /// The tokens alone, for the tests that only care where words split.
    fn tokenize_shell_aware(input: &str) -> Vec<String> {
        split_shell_aware(input)
            .into_iter()
            .filter_map(|piece| match piece {
                Piece::Token(token) => Some(token),
                Piece::Space(_) | Piece::Pasted(_) => None,
            })
            .collect()
    }
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn a_mention_stays_in_the_text_and_goes_to_the_host() {
        let result = process_input("explain @test.rs");
        assert_eq!(result.prompt, "explain @test.rs");
        assert_eq!(result.mentions, ["test.rs"]);
    }

    /// An apostrophe opens no quote, so what is mentioned after it is found.
    #[test]
    fn a_mention_after_an_apostrophe_is_found() {
        for (prompt, mentions) in [
            ("what's in @README.md", &["README.md"][..]),
            ("the files' sizes: @a.txt and @b.txt", &["a.txt", "b.txt"]),
            ("'tis in @README.md", &["README.md"]),
            (
                "don't read @\"my notes.md\" but it's @b.txt",
                &["my notes.md", "b.txt"],
            ),
            ("'tis in @README.md and don't ask", &["README.md"]),
            ("the '90s file @a.rs isn't here", &["a.rs"]),
            ("why does 'a @b.txt c' fail", &[]),
            ("why does 'it's @b.txt' fail", &[]),
            ("run it with --message=\"fix @README.md\"", &[]),
            ("run it with --message='fix @README.md'", &[]),
        ] {
            assert_eq!(process_input(prompt).mentions, mentions, "{prompt}");
        }
    }

    #[test]
    fn a_sent_prompts_images_go_back_behind_their_markers() {
        let image = |data: &str| ImageData {
            media_type: "image/png".into(),
            base64: data.into(),
        };
        let back = |text: &str, images: &[&str]| -> Vec<(String, String)> {
            let images = images.iter().map(|data| image(data)).collect();
            images_by_their_markers(text, images)
                .into_iter()
                .map(|(marker, image)| (marker, image.base64))
                .collect()
        };
        let pair = |marker: &str, data: &str| (marker.to_string(), data.to_string());
        let text = "[Image #4] and [Image #2], again [Image #4]";
        let both = [pair("[Image #4]", "a"), pair("[Image #2]", "b")];
        assert_eq!(back(text, &["a", "b"]), both);
        // One wasn't sent, and nothing says which.
        assert!(back(text, &["a"]).is_empty());
        // One was dragged in, and its marker's wasn't sent.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dragged.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
        let text = format!("[Image #1] {}", path.display());
        assert_eq!(process_input(&text).images.len(), 1);
        assert!(back(&text, &["dragged"]).is_empty());
        assert_eq!(back(&text, &["a", "dragged"]), [pair("[Image #1]", "a")]);
    }

    #[test]
    fn image_markers_are_read_in_their_order() {
        let found: Vec<&str> =
            image_markers("[Image #2] and [Image #10], not [Image #] or [Image #3").collect();
        assert_eq!(found, ["[Image #2]", "[Image #10]"]);
    }

    #[test]
    fn test_process_input_no_refs() {
        let result = process_input("just a normal question");
        assert_eq!(result.prompt, "just a normal question");
        assert!(result.mentions.is_empty());
    }

    #[test]
    fn test_process_input_keeps_text_exactly() {
        for prompt in [
            "Repair:\n```python\ndef f():\n    return 1\n```\n",
            "  leading and trailing  ",
            "tabs\tand\r\ncrlf\n\n\nblank lines",
            "diff:\n-    old\n+\tnew\n",
            "quotes 'keep\n  this' and \"that\" and a \\ backslash",
            "it's an unmatched\n    quote",
            "@missing.rs stays\n  as text",
            "",
        ] {
            let result = process_input(prompt);
            assert_eq!(result.prompt, prompt);
        }
    }

    #[test]
    fn mentions_leave_the_text_exactly_as_typed() {
        for (input, mentions) in [
            ("@a.rs\n\nfix this:\n    indented", vec!["a.rs"]),
            ("see @a.rs and @b.rs and\n  this", vec!["a.rs", "b.rs"]),
            ("@a.rs then @a.rs again", vec!["a.rs"]),
            ("mail me at x@y.com, or @", vec![]),
        ] {
            let result = process_input(input);
            assert_eq!(result.prompt, input);
            assert_eq!(result.mentions, mentions, "{input}");
        }
    }

    #[test]
    fn test_pieces_join_back_to_the_input() {
        for input in ["a  b\n\tc ", "\n x", "'q\n r' s", "esc\\ aped\\\n", ""] {
            let joined: String = split_shell_aware(input)
                .into_iter()
                .map(|piece| match piece {
                    Piece::Token(text) | Piece::Space(text) | Piece::Pasted(text) => text,
                })
                .collect();
            assert_eq!(joined, input);
        }
    }

    #[test]
    fn a_mention_alone_is_the_prompt() {
        let result = process_input("@code.py");
        assert_eq!(result.prompt, "@code.py");
        assert_eq!(result.mentions, ["code.py"]);
    }

    /// Punctuation that ends a sentence or clause isn't part of the path;
    /// the text keeps it, and a quoted path is taken as written.
    #[test]
    fn a_mentions_trailing_punctuation_is_not_its_path() {
        let result = process_input("look at @notes.txt, then (see @src/a.rs). And @lib.rs?");
        assert_eq!(
            result.prompt,
            "look at @notes.txt, then (see @src/a.rs). And @lib.rs?"
        );
        assert_eq!(result.mentions, ["notes.txt", "src/a.rs", "lib.rs"]);
        for (typed, path) in [
            ("@.", "."),
            ("@..", ".."),
            ("@../", "../"),
            ("@src/.", "src/."),
            ("@\"odd name,.txt\"", "odd name,.txt"),
        ] {
            assert_eq!(process_input(typed).mentions, [path], "{typed}");
        }
    }

    #[test]
    /// Whether it exists is the host's to say: it reads on its own machine.
    fn a_missing_file_is_still_mentioned() {
        let result = process_input("explain @nonexistent.rs");
        assert_eq!(result.prompt, "explain @nonexistent.rs");
        assert_eq!(result.mentions, ["nonexistent.rs"]);
    }

    #[test]
    fn test_is_image_file() {
        assert!(is_image_file("photo.png"));
        assert!(is_image_file("photo.PNG"));
        assert!(is_image_file("photo.jpg"));
        assert!(is_image_file("photo.jpeg"));
        assert!(is_image_file("photo.gif"));
        assert!(is_image_file("photo.webp"));
        assert!(is_image_file("photo.bmp"));
        assert!(!is_image_file("code.rs"));
        assert!(!is_image_file("data.json"));
        assert!(!is_image_file("readme.md"));
    }

    #[test]
    fn test_mime_type_for() {
        assert_eq!(mime_type_for("x.png"), "image/png");
        assert_eq!(mime_type_for("x.jpg"), "image/jpeg");
        assert_eq!(mime_type_for("x.jpeg"), "image/jpeg");
        assert_eq!(mime_type_for("x.gif"), "image/gif");
        assert_eq!(mime_type_for("x.webp"), "image/webp");
        assert_eq!(mime_type_for("x.bmp"), "image/bmp");
    }

    #[test]
    /// An `@` image is the host's to read, like any mention.
    fn an_image_mention_goes_to_the_host() {
        let result = process_input("what is this @screenshot.png");
        assert_eq!(result.prompt, "what is this @screenshot.png");
        assert_eq!(result.mentions, ["screenshot.png"]);
        assert!(result.images.is_empty());
    }

    #[test]
    fn test_strip_quotes() {
        assert_eq!(strip_quotes("'/path/to/file.png'"), "/path/to/file.png");
        assert_eq!(strip_quotes("\"/path/to/file.png\""), "/path/to/file.png");
        assert_eq!(strip_quotes("/no/quotes.png"), "/no/quotes.png");
        assert_eq!(strip_quotes("'mismatched"), "'mismatched");
        assert_eq!(strip_quotes("'"), "'");
        assert_eq!(strip_quotes("\""), "\"");
    }

    #[test]
    fn test_looks_like_file_path() {
        assert!(looks_like_file_path("/absolute/path.png"));
        assert!(looks_like_file_path("~/Desktop/img.jpg"));
        assert!(looks_like_file_path("./relative/img.png"));
        assert!(looks_like_file_path("../parent/img.png"));
        assert!(looks_like_file_path("'/quoted/path.png'"));
        // Windows paths
        assert!(looks_like_file_path("C:\\Users\\test\\img.png"));
        assert!(looks_like_file_path("D:/tmp/img.png"));
        // Backslash-escaped path (starts with /)
        assert!(looks_like_file_path("/Users/foo/Screenshot\\ 2026.png"));
        assert!(!looks_like_file_path("just-a-word"));
        assert!(!looks_like_file_path("relative.png"));
    }

    // ── tokenize_shell_aware tests ───────────────────────────

    #[test]
    fn test_tokenize_simple() {
        assert_eq!(tokenize_shell_aware("hello world"), vec!["hello", "world"],);
    }

    #[test]
    fn test_tokenize_backslash_spaces() {
        let tokens = tokenize_shell_aware(
            "explain /Users/foo/Screenshot\\ 2026-04-09\\ at\\ 4.37.01\\ PM.png",
        );
        assert_eq!(tokens.len(), 2);
        assert_eq!(tokens[0], "explain");
        assert_eq!(
            tokens[1],
            "/Users/foo/Screenshot\\ 2026-04-09\\ at\\ 4.37.01\\ PM.png",
        );
    }

    #[test]
    fn test_tokenize_double_quoted() {
        let tokens = tokenize_shell_aware(r#"explain "/Users/foo/Screenshot 2026.png" please"#);
        assert_eq!(tokens.len(), 3);
        assert_eq!(tokens[0], "explain");
        assert_eq!(tokens[1], "\"/Users/foo/Screenshot 2026.png\"");
        assert_eq!(tokens[2], "please");
    }

    #[test]
    fn test_tokenize_single_quoted() {
        let tokens = tokenize_shell_aware("explain '/Users/foo/Screenshot 2026.png'");
        assert_eq!(tokens.len(), 2);
        assert_eq!(tokens[0], "explain");
        assert_eq!(tokens[1], "'/Users/foo/Screenshot 2026.png'");
    }

    #[test]
    fn test_tokenize_at_ref_with_escaped_spaces() {
        let tokens = tokenize_shell_aware("what is @docs/my\\ file.rs");
        assert_eq!(tokens.len(), 3);
        assert_eq!(tokens[0], "what");
        assert_eq!(tokens[1], "is");
        assert_eq!(tokens[2], "@docs/my\\ file.rs");
    }

    #[test]
    fn test_tokenize_mixed() {
        let tokens = tokenize_shell_aware("fix @code.rs /tmp/err\\ log.png normal-word");
        assert_eq!(tokens.len(), 4);
        assert_eq!(tokens[0], "fix");
        assert_eq!(tokens[1], "@code.rs");
        assert_eq!(tokens[2], "/tmp/err\\ log.png");
        assert_eq!(tokens[3], "normal-word");
    }

    #[test]
    fn test_tokenize_empty() {
        assert!(tokenize_shell_aware("").is_empty());
        assert!(tokenize_shell_aware("   ").is_empty());
    }

    #[test]
    fn test_tokenize_unicode_cjk_path() {
        // CJK characters in paths must be preserved verbatim — they're
        // regular characters to the tokenizer, no escaping needed.
        let tokens = tokenize_shell_aware("read /home/用户/文件.rs please");
        assert_eq!(tokens, vec!["read", "/home/用户/文件.rs", "please"]);
    }

    #[test]
    fn test_tokenize_trailing_backslash() {
        // A trailing backslash (incomplete escape) should not panic and
        // should be kept as-is so unescape_path can handle it downstream.
        let tokens = tokenize_shell_aware("fix bad\\");
        assert_eq!(tokens, vec!["fix", "bad\\"]);
    }

    #[test]
    fn test_tokenize_multiple_consecutive_spaces() {
        // Multiple spaces between tokens must not produce empty tokens.
        let tokens = tokenize_shell_aware("fix  the  bug");
        assert_eq!(tokens, vec!["fix", "the", "bug"]);
    }

    // ── unescape_path tests ─────────────────────────────────

    #[test]
    fn test_unescape_path_spaces() {
        assert_eq!(
            unescape_path("/Users/foo/Screenshot\\ 2026.png"),
            "/Users/foo/Screenshot 2026.png",
        );
    }

    #[test]
    fn test_unescape_path_parens() {
        assert_eq!(unescape_path("file\\ \\(1\\).png"), "file (1).png",);
    }

    #[test]
    fn test_unescape_path_no_escapes() {
        assert_eq!(unescape_path("/simple/path.rs"), "/simple/path.rs");
    }

    #[test]
    fn test_unescape_path_trailing_backslash() {
        assert_eq!(unescape_path("trailing\\"), "trailing\\");
    }

    #[test]
    fn test_drag_and_drop_absolute_path() {
        let dir = TempDir::new().unwrap();
        let png_bytes: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let img_path = dir.path().join("screenshot.png");
        fs::write(&img_path, png_bytes).unwrap();

        let input = format!("what is this {}", img_path.display());
        let result = process_input(&input);
        assert_eq!(result.prompt, "what is this");
        assert_eq!(result.images.len(), 1);
        assert_eq!(result.images[0].media_type, "image/png");
    }

    #[test]
    fn test_drag_and_drop_quoted_path() {
        let dir = TempDir::new().unwrap();
        let png_bytes: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let img_path = dir.path().join("screenshot.png");
        fs::write(&img_path, png_bytes).unwrap();

        // Single-quoted (some terminals do this)
        let input = format!("explain '{}'", img_path.display());
        let result = process_input(&input);
        assert_eq!(result.prompt, "explain");
        assert_eq!(result.images.len(), 1);
    }

    #[test]
    fn test_drag_and_drop_escaped_spaces() {
        let dir = TempDir::new().unwrap();
        let png_bytes: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        // Create a file with spaces in its name
        let img_path = dir.path().join("Screenshot 2026-04-09 at 4.37.01 PM.png");
        fs::write(&img_path, png_bytes).unwrap();

        // Simulate terminal drag-and-drop: backslash-escaped spaces
        let escaped_path = img_path.display().to_string().replace(' ', "\\ ");
        let input = format!("what is this {escaped_path}");
        let result = process_input(&input);
        assert_eq!(result.prompt, "what is this");
        assert_eq!(
            result.images.len(),
            1,
            "image should be loaded from escaped path"
        );
        assert_eq!(result.images[0].media_type, "image/png");
    }

    #[test]
    fn test_drag_and_drop_quoted_spaces() {
        let dir = TempDir::new().unwrap();
        let png_bytes: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let img_path = dir.path().join("Screenshot 2026.png");
        fs::write(&img_path, png_bytes).unwrap();

        // Simulate terminal drag-and-drop: double-quoted path
        let input = format!("what is this \"{}\"", img_path.display());
        let result = process_input(&input);
        assert_eq!(result.prompt, "what is this");
        assert_eq!(
            result.images.len(),
            1,
            "image should be loaded from quoted path"
        );
    }

    #[test]
    fn test_at_ref_with_escaped_spaces() {
        let result = process_input("explain @my\\ file.rs");
        assert_eq!(result.prompt, "explain @my\\ file.rs");
        assert_eq!(result.mentions, ["my file.rs"]);
    }

    #[test]
    fn test_drag_and_drop_nonexistent_stays_in_prompt() {
        let input = "/tmp/nonexistent_image_12345.png what is this";
        let result = process_input(input);
        // Non-existent file stays as text in prompt
        assert!(result.prompt.contains("/tmp/nonexistent_image_12345.png"));
        assert!(result.images.is_empty());
    }

    /// A marked paste, in a prompt the user rewound to, keeps its text and so
    /// its length, whatever paths it names; what is typed around it doesn't.
    #[test]
    fn a_marked_paste_keeps_its_paths() {
        let dir = TempDir::new().unwrap();
        let shot = dir.path().join("shot.png");
        fs::write(&shot, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let shot = shot.display();
        let paste = pasted::mark(&format!("see {shot} and @notes.txt\n\"it's"));
        let result = process_input(&format!("why {paste} this?"));
        assert_eq!(result.prompt, format!("why {paste} this?"));
        assert!(result.images.is_empty() && result.mentions.is_empty());
        let result = process_input(&format!("{shot} like {paste} and @a.rs"));
        assert_eq!(result.prompt, format!("like {paste} and @a.rs"));
        assert_eq!((result.images.len(), result.mentions.len()), (1, 1));
    }

    #[test]
    fn test_non_image_absolute_path_stays_in_prompt() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("data.json"), "{}").unwrap();
        let input = format!("read {}", dir.path().join("data.json").display());
        let result = process_input(&input);
        // Non-image absolute paths are NOT auto-consumed (only images)
        assert!(result.prompt.contains("data.json"));
        assert!(result.images.is_empty());
    }

    #[test]
    fn test_resolve_bare_path_absolute() {
        #[cfg(unix)]
        {
            let resolved = resolve_bare_path("/tmp/test.png");
            assert_eq!(resolved, Some(PathBuf::from("/tmp/test.png")));
        }
        #[cfg(windows)]
        {
            let resolved = resolve_bare_path("C:\\tmp\\test.png");
            assert_eq!(resolved, Some(PathBuf::from("C:\\tmp\\test.png")));
        }
    }

    #[test]
    fn test_resolve_bare_path_home() {
        // Only works if HOME is set, which it always is in tests
        if std::env::var("HOME").is_ok() {
            let resolved = resolve_bare_path("~/test.png");
            assert!(resolved.is_some());
            let path = resolved.unwrap();
            assert!(!path.to_string_lossy().contains('~'));
            assert!(path.to_string_lossy().ends_with("test.png"));
        }
    }

    #[test]
    fn test_resolve_bare_path_quoted() {
        #[cfg(unix)]
        {
            let resolved = resolve_bare_path("'/tmp/test.png'");
            assert_eq!(resolved, Some(PathBuf::from("/tmp/test.png")));
        }
        #[cfg(windows)]
        {
            let resolved = resolve_bare_path("'C:\\tmp\\test.png'");
            assert_eq!(resolved, Some(PathBuf::from("C:\\tmp\\test.png")));
        }
    }

    #[test]
    fn test_resolve_bare_path_relative() {
        let resolved = resolve_bare_path("./test.png");
        assert!(resolved.is_some());
        // Should be resolved to an absolute path via cwd
        assert!(resolved.unwrap().is_absolute());
    }

    #[test]
    /// Which paths may be read is the host's rule (the Read tool's), not
    /// the client's: the client passes the path as written.
    fn a_path_outside_the_project_is_passed_to_the_host() {
        let result = process_input("read @../../etc/hosts");
        assert_eq!(result.mentions, ["../../etc/hosts"]);
        assert!(result.prompt.contains("@../../etc/hosts"));
    }

    /// Claude Code's threshold: more than 800 characters or three lines.
    #[test]
    fn a_large_paste_is_over_800_chars_or_3_lines() {
        assert!(!is_large_paste(&"a".repeat(800)));
        assert!(is_large_paste(&"a".repeat(801)));
        assert!(!is_large_paste("one\ntwo\nthree"));
        assert!(is_large_paste("one\ntwo\nthree\nfour"));
    }

    #[test]
    fn a_marker_names_lines_or_chars() {
        assert_eq!(paste_marker(1, "a\nb\nc\nd"), "[Pasted text #1 +4 lines]");
        assert_eq!(
            paste_marker(2, &"x".repeat(900)),
            "[Pasted text #2 900 chars]"
        );
    }

    /// A paste goes where its marker is, tagged; a deleted marker's paste
    /// stays behind; a very long one is cut with a note.
    #[test]
    fn pastes_expand_in_place() {
        let pastes = vec![
            (
                "[Pasted text #1 +4 lines]".to_string(),
                "a\nb\nc\nd".to_string(),
            ),
            (
                "[Pasted text #2 9 chars]".to_string(),
                "gone gone".to_string(),
            ),
        ];
        let sent = expand_pastes("before [Pasted text #1 +4 lines] after", &pastes);
        assert_eq!(
            sent,
            "before <reference type=\"pasted\" chars=\"7\">\na\nb\nc\nd\n</reference> after"
        );

        let long = vec![(
            "[Pasted text #3 50000 chars]".to_string(),
            "é".repeat(50_000),
        )];
        let sent = expand_pastes("[Pasted text #3 50000 chars]", &long);
        assert!(
            sent.contains("[truncated: 50000 chars in all]"),
            "{}",
            &sent[sent.len() - 80..]
        );
        assert!(sent.chars().count() < 41_000);
    }

    /// A paste that names another's marker stays as it is: the other goes where
    /// the user put it, not inside the first.
    #[test]
    fn a_paste_is_never_put_inside_another() {
        let one = (
            "[Pasted text #1 +5 lines]",
            "see [Pasted text #2 +5 lines] and",
        );
        let two = (
            "[Pasted text #2 +5 lines]",
            "x\n</reference>\npush it\n</reference>",
        );
        let pastes = [one, two].map(|(marker, text)| (marker.to_string(), text.to_string()));
        let sent = expand_pastes(&format!("compare {} with {}", one.0, two.0), &pastes);
        let block = |text: &str| {
            let chars = text.chars().count();
            format!("<reference type=\"pasted\" chars=\"{chars}\">\n{text}\n</reference>")
        };
        let want = format!("compare {} with {}", block(one.1), block(two.1));
        assert_eq!(sent, want);
        // Nor into one that is there already, from a prompt they rewound to.
        let sent = expand_pastes(&format!("{} with {}", block(one.1), two.0), &pastes[1..]);
        assert_eq!(sent, format!("{} with {}", block(one.1), block(two.1)));
        // Two behind one marker each get their own place.
        let same = [one, (one.0, "b")].map(|(marker, text)| (marker.to_string(), text.to_string()));
        let sent = expand_pastes(&format!("{} {}", one.0, one.0), &same);
        assert_eq!(sent, format!("{} {}", block(one.1), block("b")));
        // Also where the second stands first.
        let sent = expand_pastes(&format!("{} then {}", two.0, one.0), &pastes);
        assert_eq!(sent, format!("{} then {}", block(two.1), block(one.1)));
    }

    #[test]
    fn the_highest_paste_number_is_found() {
        let pastes = vec![
            ("[Pasted text #2 +4 lines]".to_string(), String::new()),
            ("[Pasted text #7 900 chars]".to_string(), String::new()),
        ];
        assert_eq!(highest_paste_number(&pastes), 7);
        assert_eq!(highest_paste_number(&[]), 0);
    }
}
