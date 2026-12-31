//! Programs of the system the app runs instead of linking a library (Linux): where they are.

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// The program `name` in the first folder of `path` (a `PATH` value) that has it. Only
/// absolute folders count (no `.` or empty entry: nothing is run from the working directory),
/// and only an executable file.
#[must_use]
pub fn find(path: Option<&OsStr>, name: &str) -> Option<PathBuf> {
    std::env::split_paths(path?)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(name))
        .find(|candidate| runnable(candidate))
}

fn runnable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Writes an executable shell script `name` into `dir`: a stand-in for a program.
///
/// A shell of its own writes it: a file this process has open for writing is inherited by a
/// program another test starts at that moment, and running the script then fails with "Text
/// file busy".
#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]
pub fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    let status = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
            "sh",
        ])
        .arg(format!("#!/bin/sh\n{body}\n"))
        .arg(&path)
        .status()
        .expect("a shell");
    assert!(status.success(), "write script");
    path
}
