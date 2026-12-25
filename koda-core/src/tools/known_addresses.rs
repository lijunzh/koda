//! The web addresses `WebFetch` opens in Auto without asking.
//!
//! An address can carry data out (`https://host/?d=<what the model read>`),
//! so a page off the documentation list asks. That holds only for an address
//! the model wrote: one that a search returned, or that the user typed, was
//! there before the model could put anything in it. Anthropic's own web fetch
//! tool draws the same line, opening only addresses that appeared in the
//! conversation before; Claude Code and Codex, which don't ask, have a
//! classifier or the provider's servers in the way instead.
//!
//! Only these two sources count, narrower than Anthropic's:
//!
//! - **The links of a `WebSearch`,** as the search engine gave them, not the
//!   result's text, which repeats the model's query.
//! - **The text the user typed.** Not every message with the user's role:
//!   Koda's notices, a sub-agent's prompt and a compaction's summary have it
//!   too, and the model wrote those or what is in them.
//!
//! Command output, files and `WebFetch`'s answers don't count: the model can
//! make each repeat an address it made up.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

/// The session's known addresses, shared by its sub-agents. In memory only:
/// a resumed session starts with none.
#[derive(Debug, Default, Clone)]
pub struct KnownAddresses(Arc<Mutex<HashSet<String>>>);

impl KnownAddresses {
    /// Whether the whole of `url` is known, not only its site. A `#fragment`
    /// is left out on both sides, since it is never sent.
    pub fn contains(&self, url: &str) -> bool {
        same_page(url).is_some_and(|page| self.lock().contains(&page))
    }

    /// Add the links a search returned.
    pub(crate) fn add_links<'a>(&self, links: impl IntoIterator<Item = &'a str>) {
        self.lock().extend(links.into_iter().filter_map(same_page));
    }

    /// Add the addresses in `text`, which the user typed.
    pub fn add_typed(&self, text: &str) {
        self.lock()
            .extend(addresses_in(text).filter_map(|address| same_page(&address)));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `url` as `WebFetch` requests it, so that two spellings match only when the
/// same request goes out.
fn same_page(url: &str) -> Option<String> {
    let mut parsed = url::Url::parse(&super::web_fetch::https_upgraded(url)).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    parsed.set_fragment(None);
    Some(parsed.into())
}

/// The web addresses in `text`: from each `http://` or `https://` to the next
/// character that can't be in one. What follows an address in a sentence
/// (`…/page).`) can be part of it too (`…/Rust_(film)`), so each is given with
/// its last punctuation marks and without them.
fn addresses_in(text: &str) -> impl Iterator<Item = String> + '_ {
    let ends = |c: char| c.is_whitespace() || c.is_control() || "<>\"`{}|\\^".contains(c);
    let starts = text
        .match_indices("http")
        .filter_map(|(at, _)| text.get(at..))
        .filter(|rest| rest.starts_with("http://") || rest.starts_with("https://"));
    starts.flat_map(move |rest| {
        let whole = rest.split(ends).next().unwrap_or(rest);
        // A Markdown link ends at the parenthesis that nothing opened.
        let mut open = 0_usize;
        let closed = whole.find(|c| match c {
            '(' => {
                open += 1;
                false
            }
            ')' if open == 0 => true,
            ')' => {
                open -= 1;
                false
            }
            _ => false,
        });
        let linked = closed.and_then(|at| whole.get(..at)).unwrap_or(whole);
        let trimmed = linked.trim_end_matches(|c: char| ".,;:!?'\"]*_".contains(c));
        [whole, linked, trimmed].map(String::from)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_the_user_typed_is_known_as_a_whole() {
        for (typed, url) in [
            ("https://example.com/a", "https://example.com/a"),
            ("read https://example.com/a.", "https://example.com/a"),
            ("(see https://example.com/a), ok?", "https://example.com/a"),
            ("[it](https://example.com/a).", "https://example.com/a"),
            ("<https://example.com/a>", "https://example.com/a"),
            ("**https://example.com/a**", "https://example.com/a"),
            (
                "https://example.com/Rust_(film)",
                "https://example.com/Rust_(film)",
            ),
            (
                "https://example.com/a?b=1&c=2",
                "https://example.com/a?b=1&c=2",
            ),
            // The same request goes out.
            ("http://example.com/a", "https://example.com/a"),
            ("https://example.com", "https://example.com/"),
            ("https://Example.com/a", "https://example.com/a"),
            ("https://example.com/a", "https://example.com/a#part"),
            ("https://example.com/a#part", "https://example.com/a"),
            (
                "https://a.example/1 https://b.example/2",
                "https://b.example/2",
            ),
        ] {
            let known = KnownAddresses::default();
            known.add_typed(typed);
            assert!(known.contains(url), "{typed:?} should cover {url}");
        }
    }

    #[test]
    fn anything_added_to_a_known_address_makes_it_unknown() {
        let known = KnownAddresses::default();
        known.add_typed("read https://example.com/a and http://b.example");
        known.add_links(["https://found.example/page?id=1"]);
        for url in [
            "https://example.com/",
            "https://example.com/a?d=secret",
            "https://example.com/a/secret",
            "https://secret.example.com/a",
            "https://secret@example.com/a",
            "https://example.com:8443/a",
            "https://example.com.evil.example/a",
            "https://found.example/page",
            "https://found.example/page?id=2",
            "https://found.example/page?id=1&d=secret",
            "example.com/a",
            "",
        ] {
            assert!(!known.contains(url), "{url} was never seen");
        }
    }

    #[test]
    fn only_web_addresses_are_kept() {
        let known = KnownAddresses::default();
        known.add_links(["ftp://example.com/a", "file:///etc/passwd", "not a url"]);
        known.add_typed("httpd, http, https:// and file:///etc/passwd");
        assert!(known.lock().is_empty(), "{:?}", known.lock());
    }
}
