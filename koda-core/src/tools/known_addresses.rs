//! The web addresses `WebFetch` opens in Auto without asking.
//!
//! An address can carry data out (`https://host/?d=<what the model read>`),
//! so a page off the documentation list asks. The model can write that into
//! an address of its own, not into one that a search returned or the user
//! typed. Which of those it opens, and in what order, can still say a little
//! to someone who controls several of them. Anthropic's own web fetch
//! tool draws the same line, opening only addresses that appeared in the
//! conversation before; Claude Code and Codex, which don't ask, have a
//! classifier or the provider's servers in the way instead.
//!
//! Only these two sources count, narrower than Anthropic's:
//!
//! - **The links of a `WebSearch`,** as the search engine gave them, not the
//!   result's text, which repeats the model's query.
//! - **The text the user typed,** as the client marks it
//!   (`UserInput::Text::typed`). Not every message with the user's role: a
//!   sub-agent's prompt, an answer the model offered and the user clicked,
//!   and what is piped into `koda exec` have it too.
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
        self.lock().extend(addresses_in(text).filter_map(same_page));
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

/// The longest address looked for in typed text.
const LONGEST: usize = 2_048;

/// The web addresses in `text`: from each `http://` or `https://` to the next
/// character that can't be in one. What follows an address in a sentence
/// (`…/page).`) can be part of it too (`…/Rust_(film)`), so each is given
/// whole, up to a parenthesis that nothing opened, without its last
/// punctuation marks, and up to the first mark that separates it from more
/// text. Each is a start of what the user typed, so none says more.
fn addresses_in(text: &str) -> impl Iterator<Item = &str> {
    let ends = |c: char| c.is_whitespace() || c.is_control() || "<>\"`{}|\\^".contains(c);
    let separates = |c: char| ",;']’”»…—。，、；：！？）》」』】".contains(c);
    let starts = text
        .match_indices("http")
        .filter_map(|(at, _)| text.get(at..))
        .filter(|rest| rest.starts_with("http://") || rest.starts_with("https://"));
    starts.flat_map(move |rest| {
        // Read no further than an address may go, so that a long line of them
        // isn't read again for each.
        let read = rest
            .get(..rest.floor_char_boundary(LONGEST))
            .unwrap_or(rest);
        let whole = read.split(ends).next().unwrap_or(read);
        let cut = whole.len() < rest.len() && whole.len() == read.len();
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
        let trimmed = |address: &'_ str| {
            address
                .trim_end_matches(|c: char| ".,;:!?'\"]*_".contains(c))
                .len()
        };
        let first = linked.split(separates).next().unwrap_or(linked);
        let whole = (!cut).then(|| [whole.len(), linked.len(), trimmed(linked)]);
        whole
            .into_iter()
            .flatten()
            .chain([trimmed(first)])
            .filter_map(move |end| rest.get(..end))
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
            (
                "https://a.example/1,https://b.example/2",
                "https://a.example/1",
            ),
            (
                "['https://a.example/1','https://b.example/2']",
                "https://a.example/1",
            ),
            ("https://example.com/a's title", "https://example.com/a"),
            ("看 https://example.com/a。谢谢", "https://example.com/a"),
            (
                "https://web.example/2020/https://example.com/a",
                "https://web.example/2020/https://example.com/a",
            ),
            ("https://example.com/a,b", "https://example.com/a,b"),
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

    /// A long run without a space is read once, not again for each address.
    #[test]
    fn many_addresses_in_one_run_are_all_known() {
        let typed: Vec<String> = (0..5_000)
            .map(|n| format!("https://example.com/{n}"))
            .collect();
        let known = KnownAddresses::default();
        known.add_typed(&typed.join(","));
        assert!(typed.iter().all(|url| known.contains(url)));
        let kept: usize = known.lock().iter().map(String::len).sum();
        assert!(kept < 1_000_000, "{kept} bytes");
    }

    #[test]
    fn only_web_addresses_are_kept() {
        let known = KnownAddresses::default();
        known.add_links(["ftp://example.com/a", "file:///etc/passwd", "not a url"]);
        known.add_typed("httpd, http, https:// and file:///etc/passwd");
        assert!(known.lock().is_empty(), "{:?}", known.lock());
    }
}
