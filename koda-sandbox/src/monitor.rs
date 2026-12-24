//! Telling from a failed command's output that the sandbox refused it something.
//!
//! Seatbelt and bubblewrap make the command's system call fail, and the command
//! prints why. This looks for those words, as Codex does
//! (`SandboxDenial::detect`), and it is a guess: a file's own permissions read
//! the same. What it is good for is a hint to the model, which reads the lines
//! themselves too.

/// What a refusal reads like: `EPERM`, `EACCES`, and `EROFS` for bubblewrap's
/// read-only mounts. In lower case, since the words come in any: Node and Go
/// write them small.
const REFUSALS: [&str; 3] = [
    "operation not permitted",
    "permission denied",
    "read-only file system",
];

/// The lines of `output` that say something was refused.
#[must_use]
pub fn refused_lines(output: &str) -> Vec<&str> {
    let refuses = |line: &&str| {
        let small = line.to_ascii_lowercase();
        // Node may give the name alone (`connect EPERM …`), always in capitals:
        // small, it is in `SemaphorePermit`.
        line.contains("EPERM") || REFUSALS.iter().any(|words| small.contains(words))
    };
    output.lines().filter(refuses).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_known_by_its_words_in_any_case() {
        for (line, refused) in [
            ("touch: /etc/x: Operation not permitted", true),
            ("sh: line 1: kill: (42) - Operation not permitted", true),
            ("zsh:kill:1: kill 42 failed: operation not permitted", true),
            ("Error: EPERM: operation not permitted, open '/etc/x'", true),
            (
                "Error: connect EPERM 192.168.1.20:22 - Local (0.0.0.0:0)",
                true,
            ),
            ("open /etc/x: permission denied", true),
            ("cp: cannot create '/etc/x': Read-only file system", true),
            ("error[E0425]: cannot find type `SemaphorePermit`", false),
            ("", false),
        ] {
            let found = refused_lines(line);
            assert_eq!(!found.is_empty(), refused, "{line}");
        }
        let stderr = "building\ntouch: a: Permission denied\nmore\nrm: b: Permission denied";
        assert_eq!(
            refused_lines(stderr),
            ["touch: a: Permission denied", "rm: b: Permission denied"]
        );
    }
}
