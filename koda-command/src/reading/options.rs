//! A program's options, told from what it works on.
//!
//! A program that only reads by its name can still write or run something by
//! an option (`sort -o`, `rg --pre`). So one that has such an option counts as
//! reading only with options from a list ([`Known`]); any other is something
//! Koda can't look into.

/// The options of a program that change nothing but what it prints.
pub(super) struct Known {
    /// Short options without a value.
    pub flags: &'static str,
    /// Short options with one: `-k 2`, `-k2`.
    pub values: &'static str,
    /// Short options with a value only when it is attached: `-Iseconds`.
    pub attached: &'static str,
    /// Long options, with a `=` at the end of one that takes a value.
    pub longs: &'static [&'static str],
}

/// A command's words after the program, taken apart.
#[derive(Debug, Default)]
pub(super) struct Parsed {
    /// Each option as `-x` or `--name`, with its value.
    pub options: Vec<(String, Option<String>)>,
    /// The words that are none.
    pub operands: Vec<String>,
}

impl Parsed {
    /// The value of the last of `names` that is there.
    pub fn value(&self, names: &[&str]) -> Option<&str> {
        self.options
            .iter()
            .rev()
            .find(|(name, _)| names.contains(&name.as_str()))
            .and_then(|(_, value)| value.as_deref())
    }

    pub fn has(&self, names: &[&str]) -> bool {
        self.options
            .iter()
            .any(|(name, _)| names.contains(&name.as_str()))
    }
}

/// `args` with each long option that is cut short written out, as `git` reads
/// it: `--rep` is `--repo`. Not for a program that may take it for another.
pub(super) fn written_out(args: &[String], longs: &[&str]) -> Vec<String> {
    args.iter()
        .map(|arg| {
            let (name, value) = match arg.split_once('=') {
                Some((name, _)) => (name, arg.get(name.len()..).unwrap_or_default()),
                None => (arg.as_str(), ""),
            };
            let Some(long) = name.strip_prefix("--").filter(|long| long.len() > 1) else {
                return arg.clone();
            };
            let known = longs.iter().map(|known| known.trim_end_matches('='));
            match known.clone().find(|known| *known == long).or_else(|| {
                let mut known = known;
                known.find(|known| known.starts_with(long))
            }) {
                Some(known) => format!("--{known}{value}"),
                None => arg.clone(),
            }
        })
        .collect()
}

/// Take `args` apart, going by which options take a value.
pub(super) fn parse(args: &[String], values: &str, attached: &str, longs: &[&str]) -> Parsed {
    let mut out = Parsed::default();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if word == "--" {
            out.operands.extend(words.cloned());
            break;
        }
        if let Some(long) = word.strip_prefix("--") {
            let (given, mut value) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value.to_string())),
                None => (long, None),
            };
            let bare = |known: &&&str| known.trim_end_matches('=') == given;
            let known = longs
                .iter()
                .find(|known| **known == given)
                .or_else(|| longs.iter().find(bare));
            let name = known.map_or(given, |known| known.trim_end_matches('='));
            if value.is_none() && known.is_some_and(|known| known.ends_with('=')) {
                value = words.next().cloned();
            }
            out.options.push((format!("--{name}"), value));
            continue;
        }
        let Some(cluster) = word.strip_prefix('-').filter(|rest| !rest.is_empty()) else {
            out.operands.push(word.clone());
            continue;
        };
        let mut chars = cluster.chars();
        while let Some(c) = chars.next() {
            let rest = chars.as_str();
            let value = if values.contains(c) {
                if rest.is_empty() {
                    words.next().cloned()
                } else {
                    Some(rest.to_string())
                }
            } else if attached.contains(c) {
                Some(rest.to_string())
            } else {
                None
            };
            let ends = value.is_some() || values.contains(c);
            out.options.push((format!("-{c}"), value));
            if ends {
                break;
            }
        }
    }
    out
}

impl Known {
    /// What `args` name besides options, or the first option that isn't known.
    pub fn operands(&self, args: &[String]) -> Result<Vec<String>, String> {
        let parsed = parse(args, self.values, self.attached, self.longs);
        for (name, _) in &parsed.options {
            let known = match name.strip_prefix("--") {
                Some(long) => self.longs.iter().any(|l| l.trim_end_matches('=') == long),
                None => name.chars().nth(1).is_some_and(|c| {
                    [self.flags, self.values, self.attached]
                        .iter()
                        .any(|all| all.contains(c))
                }),
            };
            if !known {
                return Err(name.clone());
            }
        }
        Ok(parsed.operands)
    }
}

/// The known options of a reader that also has others; `None` for one that
/// has none, or that isn't a reader.
pub(super) fn known(program: &str) -> Option<&'static Known> {
    CAREFUL
        .iter()
        .find(|(names, _)| names.contains(&program))
        .map(|(_, known)| known)
}

/// Programs that only read with these options, and may write or run something
/// with others.
const CAREFUL: &[(&[&str], Known)] = &[
    (
        &["sort"],
        Known {
            flags: "bdfghiMnRrVcCmsuz",
            values: "ktST",
            attached: "",
            longs: &[
                "reverse",
                "numeric-sort",
                "human-numeric-sort",
                "general-numeric-sort",
                "month-sort",
                "version-sort",
                "random-sort",
                "ignore-case",
                "ignore-leading-blanks",
                "dictionary-order",
                "unique",
                "stable",
                "check",
                "merge",
                "zero-terminated",
                "key=",
                "field-separator=",
                "buffer-size=",
                "parallel=",
            ],
        },
    ),
    (
        &["uniq"],
        Known {
            flags: "cdDiuz",
            values: "fsw",
            attached: "",
            longs: &[
                "count",
                "repeated",
                "unique",
                "ignore-case",
                "zero-terminated",
                "skip-fields=",
                "skip-chars=",
                "check-chars=",
            ],
        },
    ),
    (
        &["head", "tail"],
        Known {
            flags: "0123456789qvzfFr",
            values: "nc",
            attached: "",
            longs: &["lines=", "bytes=", "quiet", "silent", "verbose", "follow"],
        },
    ),
    (
        &["wc"],
        Known {
            flags: "clmwL",
            values: "",
            attached: "",
            longs: &["lines", "words", "bytes", "chars", "max-line-length"],
        },
    ),
    (
        &["cat"],
        Known {
            flags: "AbeEnstTuv",
            values: "",
            attached: "",
            longs: &["number", "show-all"],
        },
    ),
    (
        &["nl"],
        Known {
            flags: "p",
            values: "bdfhilnsvw",
            attached: "",
            longs: &["body-numbering="],
        },
    ),
    (
        &["rg"],
        Known {
            flags: ".0abcFHhIiLlNnopPqSsUuvwxz",
            values: "ABCdEefgjMmrTt",
            attached: "",
            longs: &[
                "after-context=",
                "before-context=",
                "binary",
                "case-sensitive",
                "color=",
                "colors=",
                "column",
                "context=",
                "count",
                "count-matches",
                "debug",
                "encoding=",
                "engine=",
                "file=",
                "files",
                "files-with-matches",
                "files-without-match",
                "fixed-strings",
                "follow",
                "glob=",
                "heading",
                "hidden",
                "iglob=",
                "ignore-case",
                "invert-match",
                "json",
                "line-buffered",
                "line-number",
                "max-columns=",
                "max-count=",
                "max-depth=",
                "max-filesize=",
                "multiline",
                "multiline-dotall",
                "no-config",
                "no-filename",
                "no-heading",
                "no-ignore",
                "no-ignore-vcs",
                "no-line-number",
                "no-messages",
                "null",
                "only-matching",
                "passthru",
                "pcre2",
                "pretty",
                "quiet",
                "regexp=",
                "replace=",
                "smart-case",
                "sort=",
                "sortr=",
                "stats",
                "text",
                "threads=",
                "trim",
                "type=",
                "type-add=",
                "type-list",
                "type-not=",
                "unrestricted",
                "version",
                "vimgrep",
                "with-filename",
                "word-regexp",
            ],
        },
    ),
    (
        &["ag"],
        Known {
            flags: "0aciHLlnoQrSstUuvwz",
            values: "ABCGgmp",
            attached: "",
            longs: &[
                "color",
                "nocolor",
                "group",
                "nogroup",
                "hidden",
                "count",
                "literal",
                "ignore=",
                "ignore-dir=",
                "files-with-matches",
            ],
        },
    ),
    (
        &["fd"],
        Known {
            flags: "01aFgHIiLlpqsu",
            values: "CcdEejoSt",
            attached: "",
            longs: &[
                "absolute-path",
                "base-directory=",
                "case-sensitive",
                "changed-before=",
                "changed-within=",
                "color=",
                "exact-depth=",
                "exclude=",
                "extension=",
                "fixed-strings",
                "follow",
                "full-path",
                "glob",
                "hidden",
                "ignore-case",
                "list-details",
                "max-depth=",
                "max-results=",
                "min-depth=",
                "no-ignore",
                "no-ignore-vcs",
                "one-file-system",
                "owner=",
                "print0",
                "size=",
                "threads=",
                "type=",
                "version",
            ],
        },
    ),
    (
        &["bat"],
        Known {
            flags: "AdfLnPpuV",
            values: "Hlmr",
            attached: "",
            longs: &[
                "color=",
                "decorations=",
                "file-name=",
                "highlight-line=",
                "language=",
                "line-range=",
                "list-languages",
                "list-themes",
                "number",
                "paging=",
                "plain",
                "show-all",
                "style=",
                "tabs=",
                "terminal-width=",
                "theme=",
                "wrap=",
            ],
        },
    ),
    (
        &["less", "more"],
        Known {
            flags: "aCcEeFfGgIiJMmNnQqRrSsUuWwX",
            values: "bhjxyz",
            attached: "",
            longs: &[],
        },
    ),
    (
        &["tree"],
        Known {
            flags: "ACDFJNSUXacdfghilnpqrstuvx",
            values: "ILP",
            attached: "",
            longs: &[
                "charset=",
                "device",
                "dirsfirst",
                "du",
                "filelimit=",
                "filesfirst",
                "gitignore",
                "ignore-case",
                "inodes",
                "matchdirs",
                "noreport",
                "prune",
                "si",
                "sort=",
                "timefmt=",
            ],
        },
    ),
    (
        &["yq"],
        Known {
            flags: "cCeMnNPrS",
            values: "Iop",
            attached: "",
            longs: &[
                "arg=",
                "colors",
                "compact-output",
                "exit-status",
                "indent=",
                "input-format=",
                "no-colors",
                "no-doc",
                "null-input",
                "output-format=",
                "prettyPrint",
                "raw-output",
                "unwrapScalar",
            ],
        },
    ),
    (
        &["xxd"],
        Known {
            flags: "abCdEeipru",
            values: "cglos",
            attached: "",
            longs: &[],
        },
    ),
    (
        &["date"],
        Known {
            flags: "jnRu",
            values: "dfrv",
            attached: "I",
            longs: &[
                "date=",
                "iso-8601",
                "iso-8601=",
                "reference=",
                "rfc-3339=",
                "rfc-email",
                "utc",
                "universal",
            ],
        },
    ),
    (
        &["hostname"],
        Known {
            flags: "AdfIis",
            values: "",
            attached: "",
            longs: &["fqdn", "short", "ip-address"],
        },
    ),
    (
        &["file"],
        Known {
            flags: "0bdEhIikLNnprSsz",
            values: "eFfmP",
            attached: "",
            longs: &[
                "brief",
                "dereference",
                "files-from=",
                "mime",
                "mime-encoding",
                "mime-type",
                "no-dereference",
                "separator=",
                "uncompress",
            ],
        },
    ),
    (
        &["cloc"],
        Known {
            flags: "",
            values: "",
            attached: "",
            longs: &[
                "by-file",
                "by-file-by-lang",
                "csv",
                "exclude-dir=",
                "exclude-ext=",
                "exclude-lang=",
                "fullpath",
                "git",
                "hide-rate",
                "include-ext=",
                "include-lang=",
                "json",
                "match-d=",
                "match-f=",
                "md",
                "not-match-d=",
                "not-match-f=",
                "quiet",
                "sum-one",
                "timeout=",
                "xml",
                "yaml",
            ],
        },
    ),
    (
        &["nm"],
        Known {
            flags: "ACDgjlmnoPprSuUvx",
            values: "ft",
            attached: "",
            longs: &["defined-only", "demangle", "dynamic", "extern-only"],
        },
    ),
];
