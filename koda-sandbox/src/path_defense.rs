//! System paths that nothing writes to or deletes, whatever a policy allows.

use std::path::Path;

/// True when `path` is a system-critical location that should never be
/// the target of a write or deletion, even if a broad allow rule exists.
///
/// This is a last-resort guard — it fires *after* all other policy checks
/// and cannot be overridden by any allow rule.
///
/// ## Blocked paths (mirrors CC `isDangerousRemovalPath`)
///
/// | Category | Rule |
/// |---|---|
/// | Filesystem root | `/` exactly |
/// | Home directory | `$HOME` exactly (runtime check) |
/// | Direct children of root | `/usr`, `/etc`, `/var`, `/bin`, etc. — but `/usr/local` is **safe** |
/// | Glob wildcards | `*` or paths ending in `/*` |
/// | Windows drive roots | `C:\`, `C:\Windows`, etc. |
///
/// The "direct child of `/`" rule captures all of `/bin`, `/sbin`, `/etc`,
/// `/usr`, `/var`, `/dev`, `/proc`, `/sys`, `/tmp`, `/Library`,
/// `/System`, etc. without needing an explicit allowlist — matching CC's
/// `dirname(normalizedPath) === '/'` condition exactly.
///
/// ## Equivalent
///
/// Claude Code's `isDangerousRemovalPath` in `permissions/pathValidation.ts`.
pub fn is_dangerous_system_path(path: &Path) -> bool {
    // Glob wildcard check (guard for bash-expansion paths stored as PathBuf).
    {
        let s = path.to_string_lossy();
        if s == "*" || s.ends_with("/*") || s.ends_with("/\\*") {
            return true;
        }
    }

    // Root itself.
    if path == Path::new("/") {
        return true;
    }

    // Home directory exactly (not subdirectories — those are user data).
    if let Ok(home) = std::env::var("HOME")
        && path == Path::new(&home)
    {
        return true;
    }

    // Windows system paths.
    #[cfg(windows)]
    {
        let s = path.to_string_lossy().to_lowercase();
        // Drive roots: C:\ or C:
        if s.len() <= 3 && s.chars().nth(1) == Some(':') {
            return true;
        }
        // Direct children of drive root: C:\Windows, C:\Users, etc.
        // (exactly one path segment after the drive root)
        if let Some(parent) = path.parent() {
            let parent_s = parent.to_string_lossy().to_lowercase();
            if parent_s.len() <= 3 && parent_s.chars().nth(1) == Some(':') {
                return true;
            }
        }
    }

    // POSIX: direct children of root (parent == "/").
    if let Some(parent) = path.parent()
        && parent == Path::new("/")
    {
        return true;
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_is_dangerous() {
        assert!(is_dangerous_system_path(Path::new("/")));
    }

    #[test]
    fn direct_children_of_root_are_dangerous() {
        // Matches CC's `dirname(normalizedPath) === '/'` rule.
        for p in [
            "/usr",
            "/etc",
            "/bin",
            "/sbin",
            "/dev",
            "/proc",
            "/sys",
            "/var",
            "/tmp",
            "/boot",
            "/lib",
            "/lib64",
            "/System",
            "/Library",
            "/Applications",
        ] {
            assert!(
                is_dangerous_system_path(Path::new(p)),
                "{p} should be dangerous"
            );
        }
    }

    #[test]
    fn subdirs_of_system_dirs_are_safe() {
        // CC allows subdirs: /usr/local, /var/tmp/work, /tmp/myapp, etc.
        for p in [
            "/usr/local",
            "/usr/local/share",
            "/var/tmp/build",
            "/tmp/sandbox",
            "/etc/apache2",
        ] {
            assert!(
                !is_dangerous_system_path(Path::new(p)),
                "{p} should be safe"
            );
        }
    }

    #[test]
    fn user_project_dirs_are_safe() {
        for p in ["/home/user/project", "/Users/alice/work"] {
            assert!(
                !is_dangerous_system_path(Path::new(p)),
                "{p} should be safe"
            );
        }
    }

    #[test]
    fn glob_wildcards_are_dangerous() {
        assert!(is_dangerous_system_path(Path::new("*")));
        assert!(is_dangerous_system_path(Path::new("/home/user/*")));
    }
}
