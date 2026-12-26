//! Shared by the test crates.

use std::path::Path;

/// Puts a program at `path` that runs `body` with `sh`. What is executed is a link to a committed file
/// (`fixtures/shim`), never one written here: a file written and run at once can fail with "Text file busy",
/// because another test thread's child may still hold it open for writing.
#[cfg(unix)]
pub fn program(path: &Path, body: &str) {
    let mut beside = path.as_os_str().to_owned();
    beside.push(".sh");
    std::fs::write(beside, body).unwrap();
    let shim = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/shim");
    std::os::unix::fs::symlink(shim, path).unwrap();
}
