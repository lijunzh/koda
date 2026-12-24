//! Keeping Koda's own environment, exported API keys included, to itself.
//!
//! [`crate::env::scrub`] decides what a command is given. This is about what
//! it could take: the operating system keeps the environment a program
//! started with in that program's own memory, and shows it to the user's
//! other programs. On macOS that includes a command in the sandbox, and no
//! Seatbelt rule changes it. On Linux the sandbox's own process namespace
//! hides Koda, but not from a command that runs outside the sandbox.

use std::ffi::c_char;

/// Move this process's environment to memory only it can read, and blank the
/// original. `std::env` and the C library read the same variables as before,
/// and a child process inherits them as before.
///
/// Call it first in `main`: what was exported can be read until it has run.
///
/// # Safety
///
/// No other thread may be running: one could read the environment while it
/// moves, as with [`std::env::set_var`].
pub unsafe fn hide() {
    // SAFETY: no other thread runs, so nothing reads or changes the
    // environment meanwhile. `environ` is null or a null-terminated array of
    // C strings, which the system placed in writable memory at the start.
    unsafe {
        let mut entry = environ();
        while !entry.is_null() && !(*entry).is_null() {
            let original = *entry;
            let copy = libc::strdup(original);
            // Out of memory at the first lines of `main`: better no Koda
            // than one that goes on with the keys in the open.
            assert!(!copy.is_null(), "out of memory");
            *entry = copy;
            std::ptr::write_bytes(original, 0, libc::strlen(original));
            entry = entry.add(1);
        }
    }
}

#[cfg(target_os = "macos")]
unsafe fn environ() -> *mut *mut c_char {
    // SAFETY: always points to the process's `environ`.
    unsafe { *libc::_NSGetEnviron() }
}

#[cfg(not(target_os = "macos"))]
unsafe fn environ() -> *mut *mut c_char {
    unsafe extern "C" {
        static mut environ: *mut *mut c_char;
    }
    // SAFETY: read before any thread starts, as `hide` asks.
    unsafe { environ }
}

#[cfg(test)]
mod tests {
    use std::ffi::{CStr, c_char};

    /// The original goes blank, and the environment still works: it reads
    /// the same, changes, and reaches a child. In a process of its own,
    /// since `hide` is for one that has just started.
    #[test]
    fn the_original_is_blank_and_the_environment_works() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "starting_env::tests::case", "--ignored"])
            .args(["--nocapture", "--test-threads=1"])
            .env("HIDE_TEST_KEY", "sk-hide-test")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    #[test]
    #[ignore = "run by the_original_is_blank_and_the_environment_works"]
    fn case() {
        // Run any other way, other threads may be at work.
        assert_eq!(std::env::var("HIDE_TEST_KEY").unwrap(), "sk-hide-test");
        // SAFETY: the only other thread is the test harness's, which waits
        // for this one. Every pointer is one of `environ`'s strings.
        unsafe {
            let mut originals: Vec<*mut c_char> = Vec::new();
            let mut entry = super::environ();
            while !(*entry).is_null() {
                originals.push(*entry);
                entry = entry.add(1);
            }
            let before: Vec<_> = std::env::vars_os().collect();
            super::hide();
            assert!(originals.iter().all(|o| CStr::from_ptr(*o).is_empty()));
            assert_eq!(std::env::vars_os().collect::<Vec<_>>(), before);
            assert_eq!(std::env::var("HIDE_TEST_KEY").unwrap(), "sk-hide-test");
            std::env::set_var("HIDE_TEST_KEY", "changed");
            std::env::remove_var("PATH");
        }
        assert!(std::env::var_os("PATH").is_none());
        let child = std::process::Command::new("/usr/bin/env").output().unwrap();
        let seen = String::from_utf8_lossy(&child.stdout).into_owned();
        assert!(seen.contains("HIDE_TEST_KEY=changed"), "{seen}");
    }
}
