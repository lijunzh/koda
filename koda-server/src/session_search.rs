//! `session/search`'s matching: where a query first occurs in a session's
//! text ([`crate::session_text`]), and the text around it.
//!
//! The search is a scan, as Codex's `thread/search` is: the store narrows
//! the sessions to those that may hold the query
//! ([`koda_state::session_store::SessionStore::search_candidates_page`]),
//! and each of those is read here, which decides. Letters match in either
//! case; nothing is ranked.
//!
//! Codex's scan, and Claude Code's `search_session_transcripts`, look for
//! the query as one literal piece of text. Koda does too, first; when no
//! session has it, the search falls back, a [`MatchTier`] at a time, and
//! the first tier that finds any session decides the whole search, so its
//! results are never a mix:
//!
//! 1. [`MatchTier::Exact`]: the query as written, inside one row.
//! 2. [`MatchTier::Separators`]: the query's pieces in order inside one
//!    row, with any run of white space, `_` and `-` between each two, so
//!    `duty_code` finds "duty code" and "duty-code".
//! 3. [`MatchTier::Words`]: all of the query's words in one row, in any
//!    order.
//! 4. [`MatchTier::Scattered`]: all of its words somewhere in the
//!    session's searched rows.
//!
//! A query's pieces are what is left of it between runs of white space,
//! `_` and `-`. Its words are its pieces of two characters or more, each
//! once: a single character is in nearly every row and says nothing. A
//! word matches anywhere in a text, inside a longer word too, as the query
//! does: there is no stemming and no list of common words. A tier that
//! would ask no more than the one before it isn't a tier: the second
//! needs two pieces, the third and fourth two words ([`Query::fallbacks`]).
//!
//! Codex and Claude Code stop at the exact text. Koda goes on because of what
//! an eval showed: a model that searched for `retry helper uploader`, or for
//! `duty_code` where the session said "duty code", was told nothing mentions
//! it and asked the user.

use std::cell::OnceCell;
use std::ops::Range;

use koda_core::tools::session_archive::MatchTier;
use koda_protocol::session::SessionSearchMatch;
use koda_state::session_store::{TermsWithin, search_fold};

use crate::session_text::{Row, RowKind};

/// How much text a snippet keeps around a match, in characters: Codex's
/// (`codex-rs/rollout/src/search.rs`).
const CONTEXT_BEFORE: usize = 48;
const CONTEXT_AFTER: usize = 96;

/// Whether `c` only separates a query's pieces: white space, `_` or `-`.
/// Folding leaves these as they are.
fn separates(c: char) -> bool {
    c.is_whitespace() || matches!(c, '_' | '-')
}

/// What a search looks for.
pub(crate) struct Query {
    /// The query as written.
    text: String,
    /// The query, each character folded.
    folded: String,
    /// Its pieces, folded, in order.
    pieces: Vec<String>,
    /// Its words, folded, in order: the pieces of two characters or more,
    /// each once.
    words: Vec<String>,
}

impl Query {
    /// `text`, which isn't empty and has no white space at its ends.
    pub(crate) fn new(text: &str) -> Self {
        let folded: String = text.chars().map(search_fold).collect();
        let pieces: Vec<String> = folded
            .split(separates)
            .filter(|piece| !piece.is_empty())
            .map(str::to_string)
            .collect();
        let mut words: Vec<String> = Vec::new();
        for piece in &pieces {
            if piece.chars().nth(1).is_some() && !words.contains(piece) {
                words.push(piece.clone());
            }
        }
        Self {
            text: text.to_string(),
            folded,
            pieces,
            words,
        }
    }

    /// The tiers to fall back through when no session has the query as
    /// written, in order: none for a query of one piece.
    pub(crate) fn fallbacks(&self) -> &'static [MatchTier] {
        match (self.pieces.len(), self.words.len()) {
            (..2, _) => &[],
            (_, ..2) => &[MatchTier::Separators],
            _ => &[
                MatchTier::Separators,
                MatchTier::Words,
                MatchTier::Scattered,
            ],
        }
    }

    /// Whether a search for this query can be in `tier`.
    pub(crate) fn has(&self, tier: MatchTier) -> bool {
        tier == MatchTier::Exact || self.fallbacks().contains(&tier)
    }

    /// The words the third and fourth tiers look for.
    pub(crate) fn words(&self) -> &[String] {
        &self.words
    }

    /// What the store narrows the sessions by for a scan in `tiers`: texts
    /// that a session matching by any of them holds, and whether in one
    /// item or anywhere in the session. The query itself for the exact
    /// text, which is one text however it is asked. Otherwise its words, which a session that has the query in
    /// any looser way has too: in one item, unless the scan takes in the
    /// sessions that have them spread over their rows.
    pub(crate) fn narrowing(&self, tiers: &[MatchTier]) -> (Vec<&str>, TermsWithin) {
        let words = || self.words.iter().map(String::as_str).collect();
        match tiers {
            [MatchTier::Exact] => (vec![&self.text], TermsWithin::Session),
            _ if tiers.contains(&MatchTier::Scattered) => (words(), TermsWithin::Session),
            _ => (words(), TermsWithin::OneItem),
        }
    }

    /// The looser tiers as the scans a search makes of them, in order:
    /// each ends at its page of sessions without reading the sessions only
    /// a later one could find. The second and third tiers are one scan,
    /// since the store narrows both alike.
    pub(crate) fn fallback_scans(&self) -> Vec<&'static [MatchTier]> {
        let fallbacks = self.fallbacks();
        match fallbacks
            .iter()
            .position(|tier| *tier == MatchTier::Scattered)
        {
            Some(scattered) => vec![&fallbacks[..scattered], &fallbacks[scattered..]],
            None if fallbacks.is_empty() => Vec::new(),
            None => vec![fallbacks],
        }
    }

    /// Where the pieces first occur in `folded`, in order with a run of
    /// separators between each two, in bytes. A piece has no separator in
    /// it, so the run before it is all of the separators there.
    fn find_pieces(&self, folded: &str) -> Option<Range<usize>> {
        let (first, rest) = self.pieces.split_first()?;
        let mut from = 0;
        #[expect(
            clippy::string_slice,
            reason = "`from` is 0 or a char boundary past a match, so it is a char boundary"
        )]
        while let Some(found) = folded[from..].find(first.as_str()) {
            let start = from + found;
            let mut end = start + first.len();
            let all = rest.iter().all(|piece| {
                #[expect(
                    clippy::string_slice,
                    reason = "`end` is the end of a match or of a trimmed run, so it is a char boundary"
                )]
                let after = folded[end..].trim_start_matches(separates);
                let run = folded.len() - end - after.len();
                let next = run > 0 && after.starts_with(piece.as_str());
                if next {
                    end += run + piece.len();
                }
                next
            });
            if all {
                return Some(start..end);
            }
            #[expect(
                clippy::string_slice,
                reason = "`start` is the start of a match, so it is a char boundary"
            )]
            let next_char = folded[start..].chars().next();
            from = start + next_char.map_or(1, char::len_utf8);
        }
        None
    }

    /// Where the first of the words in `folded` is, in bytes: the longest
    /// of those that start there. Which of the words it has is noted in
    /// `seen`, one flag a word.
    fn find_a_word(&self, folded: &str, seen: &mut [bool]) -> Option<Range<usize>> {
        let mut first: Option<Range<usize>> = None;
        for (word, seen) in self.words.iter().zip(seen) {
            let Some(start) = folded.find(word.as_str()) else {
                continue;
            };
            *seen = true;
            let at = start..start + word.len();
            let earlier = first
                .as_ref()
                .is_none_or(|first| (at.start, first.end) < (first.start, at.end));
            if earlier {
                first = Some(at);
            }
        }
        first
    }
}

/// The first place a session matches the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub turn_id: String,
    pub item_id: String,
    pub matched: SessionSearchMatch,
    pub snippet: String,
}

/// A session's searched rows, each folded when it is first looked at and
/// once, however many tiers look.
struct Searched<'a> {
    rows: Vec<(&'a Row<'a>, OnceCell<String>)>,
}

impl<'a> Searched<'a> {
    /// `rows`: a tool's output only when `tool_output` says to search
    /// those.
    fn new(rows: &'a [Row<'a>], tool_output: bool) -> Self {
        Self {
            rows: rows
                .iter()
                .filter(|row| tool_output || row.kind != RowKind::ToolOutput)
                .map(|row| (row, OnceCell::new()))
                .collect(),
        }
    }

    /// Each row with its text folded, in order.
    fn folded(&self) -> impl Iterator<Item = (&'a Row<'a>, &str)> {
        self.rows.iter().map(|(row, folded)| {
            let folded = folded.get_or_init(|| row.text.chars().map(search_fold).collect());
            (*row, folded.as_str())
        })
    }
}

/// The match in `row` at `at`, a place in its folded text.
fn found(row: &Row<'_>, folded: &str, at: Range<usize>) -> Found {
    // A character folds to one character, so the match is as many
    // characters into the text as into its folded form.
    #[expect(
        clippy::string_slice,
        reason = "a match is a char boundary, as are the char_indices offsets it is compared with"
    )]
    let before = folded[..at.start].chars().count();
    #[expect(
        clippy::string_slice,
        reason = "a match is a char boundary at both ends"
    )]
    let chars = folded[at].chars().count();
    let mut starts = row.text.char_indices().map(|(at, _)| at).skip(before);
    let start = starts.next().unwrap_or(row.text.len());
    let end = match chars.checked_sub(1) {
        Some(more) => starts.nth(more).unwrap_or(row.text.len()),
        None => start,
    };
    Found {
        turn_id: row.turn_id.to_string(),
        item_id: row.item_id.to_string(),
        matched: match row.kind {
            RowKind::User => SessionSearchMatch::User,
            RowKind::Assistant => SessionSearchMatch::Assistant,
            RowKind::ToolCall => SessionSearchMatch::ToolCall,
            RowKind::ToolOutput => SessionSearchMatch::ToolOutput,
        },
        snippet: snippet(&row.text, start..end),
    }
}

/// Where `rows` match `query` by `tier`'s rule: the first row that does,
/// with the text around the match. For words that are spread over the
/// session, the first row that has any of them, around the first.
fn match_in(searched: &Searched<'_>, query: &Query, tier: MatchTier) -> Option<Found> {
    let mut rows = searched.folded();
    match tier {
        MatchTier::Exact => rows.find_map(|(row, folded)| {
            let start = folded.find(&query.folded)?;
            Some(found(row, folded, start..start + query.folded.len()))
        }),
        MatchTier::Separators => rows.find_map(|(row, folded)| {
            let at = query.find_pieces(folded)?;
            Some(found(row, folded, at))
        }),
        MatchTier::Words => rows.find_map(|(row, folded)| {
            let mut seen = vec![false; query.words.len()];
            let at = query.find_a_word(folded, &mut seen)?;
            seen.iter()
                .all(|seen| *seen)
                .then(|| found(row, folded, at))
        }),
        MatchTier::Scattered => {
            let mut seen = vec![false; query.words.len()];
            let mut first = None;
            for (row, folded) in rows {
                if let Some(at) = query.find_a_word(folded, &mut seen)
                    && first.is_none()
                {
                    first = Some(found(row, folded, at));
                }
                if seen.iter().all(|seen| *seen) {
                    return first;
                }
            }
            None
        }
    }
}

/// The first of `tiers` by whose rule `rows` match `query`, and where: a
/// tool's output only when `tool_output` says to search those.
pub(crate) fn first_match(
    rows: &[Row<'_>],
    query: &Query,
    tiers: &[MatchTier],
    tool_output: bool,
) -> Option<(MatchTier, Found)> {
    let searched = Searched::new(rows, tool_output);
    tiers
        .iter()
        .find_map(|tier| Some((*tier, match_in(&searched, query, *tier)?)))
}

/// `text` around the match at `at`, as Codex cuts it: 48 characters before
/// and 96 after, white space run together into single spaces, and `...`
/// at an end that was cut.
fn snippet(text: &str, at: Range<usize>) -> String {
    #[expect(
        clippy::string_slice,
        reason = "`at` is a match in `text`, so both its ends are char boundaries"
    )]
    let start = text[..at.start]
        .char_indices()
        .rev()
        .nth(CONTEXT_BEFORE - 1)
        .map_or(0, |(index, _)| index);
    #[expect(
        clippy::string_slice,
        reason = "`at` is a match in `text`, so both its ends are char boundaries"
    )]
    let end = text[at.end..]
        .char_indices()
        .nth(CONTEXT_AFTER)
        .map_or(text.len(), |(index, _)| at.end + index);
    #[expect(
        clippy::string_slice,
        reason = "`start` and `end` are char boundaries: from `char_indices` or `text.len()`"
    )]
    let excerpt = text[start..end].split_whitespace().collect::<Vec<_>>();
    let mut snippet = String::new();
    if start > 0 {
        snippet.push_str("... ");
    }
    snippet.push_str(&excerpt.join(" "));
    if end < text.len() {
        snippet.push_str(" ...");
    }
    snippet
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [MatchTier; 4] = [
        MatchTier::Exact,
        MatchTier::Separators,
        MatchTier::Words,
        MatchTier::Scattered,
    ];

    fn row<'a>(kind: RowKind, item_id: &'a str, text: &'a str) -> Row<'a> {
        Row {
            kind,
            turn_id: "t1",
            item_id,
            text: text.into(),
        }
    }

    /// The text `query` matches in `text` by `tier`'s rule, as one row.
    fn matched(text: &str, query: &str, tier: MatchTier) -> Option<String> {
        let rows = [row(RowKind::User, "u1", text)];
        let query = Query::new(query);
        first_match(&rows, &query, &[tier], false).map(|(_, found)| found.snippet)
    }

    fn cut(text: &str, term: &str) -> Option<String> {
        matched(text, term, MatchTier::Exact)
    }

    /// The exact tier finds a term in either case, as one piece of text;
    /// the snippet of a short text is the text, so what is asserted is
    /// that it matched.
    #[test]
    fn a_term_matches_in_either_case() {
        for (text, term, expected) in [
            ("Fix the Parser", "parser", true),
            ("fix the parser", "THE PAR", true),
            ("L'ÉCOLE est fermée", "école", true),
            ("ΟΔΟΣ", "οδοσ", true),
            ("fix the parser", "fix parser", false),
            ("a.b", "a_b", false),
            ("duty code", "duty_code", false),
            ("", "a", false),
        ] {
            let found = matched(text, term, MatchTier::Exact).is_some();
            assert_eq!(found, expected, "{term:?} in {text:?}");
        }
    }

    /// A match is at its place in the text as written, though it was found
    /// in the folded text: Ⱥ is a byte shorter than its lower case.
    #[test]
    fn a_match_is_placed_in_the_text_as_written() {
        let text = format!("{} Ⱥ x{}", "Ⱥ".repeat(60), "y".repeat(100));
        assert_eq!(
            cut(&text, "ⱥ x"),
            Some(format!("... {} Ⱥ x{} ...", "Ⱥ".repeat(47), "y".repeat(96)))
        );
    }

    /// A query's pieces are what runs of white space, `_` and `-` leave of
    /// it, and its words the pieces of two characters or more, each once.
    /// The tiers it can fall back through follow: none for one piece, the
    /// separators alone when fewer than two words are left.
    #[test]
    fn a_query_splits_into_pieces_and_words() {
        let none: &[MatchTier] = &[];
        let separators = &ALL[1..2];
        let all = &ALL[1..];
        for (query, pieces, words, fallbacks) in [
            ("duty_code", vec!["duty", "code"], vec!["duty", "code"], all),
            (
                "Retry  helper\tUPLOADER",
                vec!["retry", "helper", "uploader"],
                vec!["retry", "helper", "uploader"],
                all,
            ),
            ("a-b c", vec!["a", "b", "c"], vec![], separators),
            ("plan B", vec!["plan", "b"], vec!["plan"], separators),
            ("test_test", vec!["test", "test"], vec!["test"], separators),
            (
                "C compiler flags",
                vec!["c", "compiler", "flags"],
                vec!["compiler", "flags"],
                all,
            ),
            ("retry", vec!["retry"], vec!["retry"], none),
            ("--verbose", vec!["verbose"], vec!["verbose"], none),
            ("__", vec![], vec![], none),
            ("a.b/c", vec!["a.b/c"], vec!["a.b/c"], none),
            ("重试 上传", vec!["重试", "上传"], vec!["重试", "上传"], all),
            (
                "École\u{a0}ÉTÉ",
                vec!["école", "été"],
                vec!["école", "été"],
                all,
            ),
        ] {
            let made = Query::new(query);
            assert_eq!(made.pieces, pieces, "{query:?}");
            assert_eq!(made.words, words, "{query:?}");
            assert_eq!(made.fallbacks(), fallbacks, "{query:?}");
            for tier in ALL {
                let has = tier == MatchTier::Exact || fallbacks.contains(&tier);
                assert_eq!(made.has(tier), has, "{query:?} {tier:?}");
            }
        }
    }

    /// The store narrows a scan for the exact text by the query as
    /// written, and a looser scan by the query's words: in one item for
    /// the tiers that want them in one row, anywhere in the session for
    /// the last. The looser tiers are scanned in that grouping.
    #[test]
    fn a_scan_is_narrowed_by_the_text_or_by_its_words() {
        let query = Query::new("The duty_code x");
        let (item, session) = (TermsWithin::OneItem, TermsWithin::Session);
        assert_eq!(
            query.narrowing(&ALL[..1]),
            (vec!["The duty_code x"], session)
        );
        for (tiers, within) in [
            (&ALL[1..2], item),
            (&ALL[2..3], item),
            (&ALL[1..3], item),
            (&ALL[3..], session),
            (&ALL[1..], session),
        ] {
            let words = vec!["the", "duty", "code"];
            assert_eq!(query.narrowing(tiers), (words, within), "{tiers:?}");
        }
        assert_eq!(query.fallback_scans(), [&ALL[1..3], &ALL[3..]]);
        assert_eq!(Query::new("plan B").fallback_scans(), [&ALL[1..2]]);
        assert!(Query::new("retry").fallback_scans().is_empty());
    }

    /// Each tier's rule, on one row: whether it matches, by the snippet,
    /// which for a short text is the text.
    #[test]
    fn each_tier_matches_by_its_own_rule() {
        use MatchTier::{Exact, Scattered, Separators, Words};
        for (text, query, tier, expected) in [
            // Separators: any run of white space, `_` and `-` stands for
            // any other, between pieces in the query's order.
            ("the duty code is 7", "duty_code", Separators, true),
            ("the duty-code is 7", "duty_code", Separators, true),
            ("the duty_code is 7", "duty code", Separators, true),
            ("the DUTY \n\t_- code is 7", "duty-code", Separators, true),
            ("the duty__code is 7", "duty   code", Separators, true),
            ("the dutycode is 7", "duty_code", Separators, false),
            ("the duty.code is 7", "duty_code", Separators, false),
            ("the code duty is 7", "duty_code", Separators, false),
            ("the duty of code", "duty_code", Separators, false),
            // A piece may end a longer word and start one.
            ("heavy-duty codes", "duty code", Separators, true),
            // The first piece is tried at each place it occurs.
            ("duty duty code", "duty_code", Separators, true),
            ("aab", "a_b", Separators, false),
            ("a a b", "a_b", Separators, true),
            // Separators at the query's ends ask for nothing.
            ("a duty code", "_duty_code_", Separators, true),
            ("école  été", "ÉCOLE_ÉTÉ", Separators, true),
            // Words: all of them in the row, in any order, anywhere.
            (
                "the uploader has a retry helper",
                "retry helper uploader",
                Words,
                true,
            ),
            (
                "RETRIES? no: retry. Helpers, uploaders.",
                "retry helper uploader",
                Words,
                true,
            ),
            (
                "the uploader has a retry",
                "retry helper uploader",
                Words,
                false,
            ),
            ("un été à l'ÉCOLE", "école été", Words, true),
            // One-character pieces aren't words.
            ("compiler flags", "C compiler flags", Words, true),
            // Scattered, on one row, is the same rule.
            (
                "the uploader has a retry helper",
                "retry helper uploader",
                Scattered,
                true,
            ),
            (
                "the uploader has a retry",
                "retry helper uploader",
                Scattered,
                false,
            ),
            // The exact tier knows none of this.
            ("the duty code is 7", "duty_code", Exact, false),
        ] {
            let found = matched(text, query, tier);
            assert_eq!(
                found.is_some(),
                expected,
                "{query:?} in {text:?} by {tier:?}"
            );
            if let Some(snippet) = found {
                let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
                assert_eq!(snippet, joined, "{query:?}");
            }
        }
    }

    /// The snippet keeps 48 characters before the match and 96 after it,
    /// counted in characters, and says where it cut.
    #[test]
    fn a_snippet_is_cut_around_the_match() {
        let long = |c: char, n: usize| c.to_string().repeat(n);
        let cases = [
            // Short text: all of it.
            ("say needle now".to_string(), "say needle now".to_string()),
            // The match at the start, the text cut after it.
            (
                format!("needle{}", long('a', 200)),
                format!("needle{} ...", long('a', 96)),
            ),
            // The match at the end, the text cut before it.
            (
                format!("{}needle", long('b', 200)),
                format!("... {}needle", long('b', 48)),
            ),
            // Just what fits: nothing was cut.
            (
                format!("{}needle{}", long('b', 48), long('a', 96)),
                format!("{}needle{}", long('b', 48), long('a', 96)),
            ),
            // Characters of several bytes are counted as one each.
            (
                format!("{}needle{}", long('é', 60), long('中', 120)),
                format!("... {}needle{} ...", long('é', 48), long('中', 96)),
            ),
            // White space, line breaks included, is one space; what the cut
            // leaves at an end is dropped.
            (
                format!(
                    "{}\n\nthe  needle\t\tin\n   hay{}",
                    long(' ', 60),
                    long(' ', 120)
                ),
                "... the needle in hay ...".to_string(),
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(cut(&text, "NEEDLE"), Some(expected), "{text:?}");
        }
    }

    /// A looser match's snippet is cut around the match too: the whole of
    /// a match by separators, and for words the first place any of them
    /// is in the row, the longest word that starts there.
    #[test]
    fn a_looser_snippet_is_cut_around_what_matched() {
        let (b, a) = ("b".repeat(200), "a".repeat(200));
        let (b48, a96) = (&b[..48], &a[..96]);
        // The pieces, with what separates them here: 96 characters after
        // the last one.
        assert_eq!(
            matched(
                &format!("{b}duty - code{a}"),
                "duty_code",
                MatchTier::Separators
            ),
            Some(format!("... {b48}duty - code{a96} ..."))
        );
        // `helper` comes first in the row, though `retry` is first in the
        // query; the 96 characters count from its end.
        let text = format!("{b} helper {} retry uploader {a}", "c".repeat(60));
        for tier in [MatchTier::Words, MatchTier::Scattered] {
            assert_eq!(
                matched(&text, "retry helper uploader", tier),
                Some(format!(
                    "... {} helper {} retry uploader {} ...",
                    &b[..47],
                    "c".repeat(60),
                    &a[..96 - 60 - 17]
                )),
                "{tier:?}"
            );
        }
        // Two words start at one place: the longer is the match.
        assert_eq!(
            matched(
                &format!("{b} uploaders{a}"),
                "upload uploaders",
                MatchTier::Words
            ),
            Some(format!("... {} uploaders{a96} ...", &b[..47]))
        );
    }

    /// The first row with the term is the match; a tool's output is passed
    /// over unless asked for.
    #[test]
    fn the_first_row_with_the_term_is_the_match() {
        let rows = [
            row(RowKind::User, "u1", "run the tests"),
            row(RowKind::ToolCall, "c1", "Bash\ncommand\tcargo test"),
            row(RowKind::ToolOutput, "c1", "error: the zebra test failed"),
            row(RowKind::Assistant, "m1", "A test named zebra failed."),
        ];
        let found = |term: &str, tool_output| {
            first_match(&rows, &Query::new(term), &ALL[..1], tool_output)
                .map(|(_, found)| (found.item_id, found.matched, found.snippet))
        };
        assert_eq!(
            found("zebra", false),
            Some((
                "m1".to_string(),
                SessionSearchMatch::Assistant,
                "A test named zebra failed.".to_string()
            ))
        );
        assert_eq!(
            found("zebra", true),
            Some((
                "c1".to_string(),
                SessionSearchMatch::ToolOutput,
                "error: the zebra test failed".to_string()
            ))
        );
        assert_eq!(
            found("cargo test", false),
            Some((
                "c1".to_string(),
                SessionSearchMatch::ToolCall,
                "Bash command cargo test".to_string()
            ))
        );
        assert_eq!(found("giraffe", true), None);
    }

    /// Over a session's rows, the first of the tiers asked for that
    /// matches is the answer, at the first row that matches by it. Words
    /// spread over the rows match only the last tier, at the first row
    /// with any of them; a tool's output counts only when asked for, in
    /// every tier.
    #[test]
    fn a_session_matches_by_the_first_tier_that_finds_it() {
        use MatchTier::{Exact, Scattered, Separators, Words};
        let rows = [
            row(RowKind::User, "u1", "is there a helper for this"),
            row(RowKind::ToolCall, "c1", "Grep\npattern\tretry"),
            row(
                RowKind::ToolOutput,
                "c1",
                "src/uploader.rs: fn retry_helper() // zebra-crossing",
            ),
            row(
                RowKind::Assistant,
                "m1",
                "The uploader has a helper to retry with.",
            ),
            row(RowKind::Assistant, "m2", "It is the retry helper."),
        ];
        let at = |query: &str, tiers: &[MatchTier], tool_output| {
            first_match(&rows, &Query::new(query), tiers, tool_output)
                .map(|(tier, found)| (tier, found.item_id, found.matched))
        };
        let (assistant, user) = (SessionSearchMatch::Assistant, SessionSearchMatch::User);
        let (call, output) = (SessionSearchMatch::ToolCall, SessionSearchMatch::ToolOutput);
        for (query, tiers, tool_output, expected) in [
            // As written, in m2: the looser tiers aren't the answer though
            // an earlier row matches by them.
            (
                "retry helper",
                &ALL[..],
                false,
                Some((Exact, "m2", assistant)),
            ),
            (
                "retry helper",
                &ALL[1..],
                false,
                Some((Separators, "m2", assistant)),
            ),
            (
                "retry helper",
                &ALL[2..],
                false,
                Some((Words, "m1", assistant)),
            ),
            (
                "retry helper",
                &ALL[3..],
                false,
                Some((Scattered, "u1", user)),
            ),
            // Not as written anywhere; by separators in m2.
            (
                "retry_helper",
                &ALL[..],
                false,
                Some((Separators, "m2", assistant)),
            ),
            // As written in the tool's output, when that is searched.
            ("retry_helper", &ALL[..], true, Some((Exact, "c1", output))),
            // All in one row only in m1.
            (
                "helper uploader retry",
                &ALL[..],
                false,
                Some((Words, "m1", assistant)),
            ),
            (
                "helper uploader retry",
                &ALL[..],
                true,
                Some((Words, "c1", output)),
            ),
            // In no one row: over the session, from the first row with one.
            (
                "grep helper pattern",
                &ALL[..],
                false,
                Some((Scattered, "u1", user)),
            ),
            (
                "pattern uploader",
                &ALL[..],
                false,
                Some((Scattered, "c1", call)),
            ),
            ("pattern uploader", &ALL[..3], false, None),
            // `zebra` and `crossing` are in the output alone.
            ("zebra helper", &ALL[..], false, None),
            ("zebra helper", &ALL[..], true, Some((Words, "c1", output))),
            (
                "zebra crossing",
                &ALL[..],
                true,
                Some((Separators, "c1", output)),
            ),
            ("zebra crossing", &ALL[..], false, None),
            (
                "zebra pattern",
                &ALL[..],
                true,
                Some((Scattered, "c1", call)),
            ),
            ("zebra pattern", &ALL[..], false, None),
            // A word no row has.
            ("retry helper quagga", &ALL[..], true, None),
        ] {
            let expected = expected.map(|(tier, item, matched)| (tier, item.to_string(), matched));
            assert_eq!(
                at(query, tiers, tool_output),
                expected,
                "{query:?} {tiers:?}"
            );
        }
    }
}
