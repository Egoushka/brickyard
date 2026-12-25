//! What lookups ask of git: which files a checkout holds and which of them hold a literal, without walking the
//! tree, and the same for a commit that is not checked out.

use anyhow::{Result, bail};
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
        // Its refusals are read from stderr, so they must not be translated.
        .env("LC_ALL", "C")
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

fn listed(root: &Path, args: &[&str]) -> Option<Vec<String>> {
    let out = run(root, args)?;
    out.status.success().then(|| names(&out.stdout))
}

/// The paths git says it was refused. `git grep` exits as if they held no match; a file that vanished is not named.
fn refused(stderr: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(stderr)
        .lines()
        .filter(|l| l.starts_with("error: ") || l.starts_with("warning: could not open directory"))
        .map(|l| {
            let quoted = l.split_once('\'').and_then(|(_, r)| r.rsplit_once('\''));
            quoted
                .map_or(l, |(path, _)| path.trim_end_matches('/'))
                .to_string()
        })
        .collect()
}

/// Tracked files and new ones git does not ignore, relative to `root`, and the folders it could not list.
pub(crate) fn files(root: &Path) -> Option<(Vec<String>, Vec<String>)> {
    let out = run(root, &["ls-files", "-z", "-co", "--exclude-standard"])?;
    out.status
        .success()
        .then(|| (names(&out.stdout), refused(&out.stderr)))
}

pub(crate) fn tracked(root: &Path) -> Option<Vec<String>> {
    listed(root, &["ls-files", "-z"])
}

/// Tracked files that match an ignore rule: the index walk leaves them out.
pub(crate) fn tracked_ignored(root: &Path) -> Vec<String> {
    listed(root, &["ls-files", "-z", "-ci", "--exclude-standard"]).unwrap_or_default()
}

/// The files to read for the literals: in the commit `rev`, those that hold one; in the checkout, the tracked files
/// that hold one and then every new file, unsearched. With them, the paths that could not be read. A binary file can
/// be among them. None when git cannot say exactly: no git, or a case-blind search for letters git does not fold.
pub(crate) fn holding(
    root: &Path,
    literals: &[String],
    ignore_case: bool,
    rev: Option<&str>,
) -> Option<(Vec<String>, Vec<String>)> {
    if ignore_case && !literals.iter().all(|l| l.is_ascii()) {
        return None;
    }
    // A literal holding a newline would be read by git as two.
    if literals.iter().any(|l| l.contains('\n')) {
        return None;
    }
    // Not -I, which also passes over text files an attribute calls binary; and not --untracked, which passes over
    // tracked files that match an ignore rule.
    let mut args = vec!["grep", "-l", "-z", "-F"];
    if ignore_case {
        args.push("-i");
    }
    for l in literals {
        args.extend(["-e", l]);
    }
    if let Some(rev) = rev {
        args.push(rev);
    }
    args.push("--");
    let out = run(root, &args)?;
    // 1 is "no match"; anything else is a failure.
    if !matches!(out.status.code(), Some(0 | 1)) {
        return None;
    }
    let mut found = names(&out.stdout);
    if let Some(rev) = rev {
        let prefix = format!("{rev}:");
        for f in &mut found {
            if let Some(rest) = f.strip_prefix(&prefix) {
                *f = rest.to_string();
            }
        }
    }
    let mut unread = refused(&out.stderr);
    if rev.is_none() {
        let new = run(root, &["ls-files", "-z", "-o", "--exclude-standard"])?;
        if !new.status.success() {
            return None;
        }
        // Not a repo inside this one, listed as a directory, nor a link, which may lead anywhere.
        found.extend(
            names(&new.stdout)
                .into_iter()
                .filter(|rel| root.join(rel).symlink_metadata().is_ok_and(|m| m.is_file())),
        );
        unread.extend(refused(&new.stderr));
        unread.sort();
        unread.dedup();
    }
    Some((found, unread))
}

/// A commit a ref names in one repo.
pub(crate) struct Commit {
    /// The full id, safe to hand back to git.
    pub id: String,
    /// `abc1234, 2026-01-31`.
    pub label: String,
}

/// None when the repo has no such commit. Reads what was last fetched: nothing is fetched or checked out.
pub(crate) fn commit(root: &Path, name: &str) -> Result<Option<Commit>> {
    if name.starts_with('-') || name.is_empty() {
        bail!("not a git ref: {name:?}");
    }
    let spec = format!("{name}^{{commit}}");
    let Some(out) = run(
        root,
        &[
            "log",
            "-1",
            "--no-show-signature",
            "--format=%H %h, %cs",
            "--end-of-options",
            &spec,
            "--",
        ],
    ) else {
        return Ok(None);
    };
    if !out.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.trim().split_once(' ').map(|(id, label)| Commit {
        id: id.to_string(),
        label: label.to_string(),
    }))
}

/// Every file of a commit under `root`.
pub(crate) fn tree(root: &Path, rev: &str) -> Option<Vec<String>> {
    listed(
        root,
        &["ls-tree", "-r", "-z", "--name-only", rev, "--", "."],
    )
}

/// A file's bytes as the commit holds them.
pub(crate) fn blob(root: &Path, rev: &str, path: &str) -> Option<Vec<u8>> {
    let spec = format!("{rev}:./{path}");
    let out = run(root, &["cat-file", "blob", &spec])?;
    out.status.success().then_some(out.stdout)
}
