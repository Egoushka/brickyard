//! What a lookup asks of git: which files of a checkout hold a literal, without walking the tree.

use std::path::Path;
use std::process::{Command, Output};

/// A root git can answer for. A plain directory inside some other checkout is not one: git would answer with the
/// outer repo's rules.
pub(crate) fn checkout(root: &Path) -> bool {
    root.join(".git").exists()
}

fn run(root: &Path, args: &[&str]) -> Option<Output> {
    Command::new("git")
        .arg("-C")
        .arg(root)
        // A repo's config must not start a program because someone searched it.
        .args(["-c", "core.fsmonitor=false", "-c", "core.quotepath=false"])
        .args(args)
        // Set inside a hook, these would point every root at the caller's repo.
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .ok()
}

fn names(out: &[u8]) -> Vec<String> {
    out.split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect()
}

pub(crate) fn tracked(root: &Path) -> Option<Vec<String>> {
    let out = run(root, &["ls-files", "-z"])?;
    out.status.success().then(|| names(&out.stdout))
}

/// Text files, tracked or new and not ignored, that hold `word`. None when git cannot say.
pub(crate) fn holding(root: &Path, word: &str) -> Option<Vec<String>> {
    let out = run(
        root,
        &[
            "grep",
            "-l",
            "-z",
            "-I",
            "-F",
            "--untracked",
            "-e",
            word,
            "--",
        ],
    )?;
    // 1 is "no match"; anything else is a failure.
    matches!(out.status.code(), Some(0 | 1)).then(|| names(&out.stdout))
}
