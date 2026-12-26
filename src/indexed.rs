//! What a command reads, said where the caller would not expect it: a `repos.toml` above the current repo
//! replaces it, and an index with no code answers nothing. Which roots win is `store::resolve_roots`' business;
//! nothing here changes it.

use crate::budget::quoted;
use crate::parse::Lang;
use crate::store::{Root, Store};
use anyhow::Result;
use std::io::Write;
use std::path::{Path, PathBuf};

/// A `repos.toml` found above the current repo, which replaces that repo as what is indexed.
pub struct Takeover {
    pub manifest: PathBuf,
    /// The repo the caller is in: the nearest folder with `.git`, else the current folder.
    pub here: PathBuf,
    /// How many repos the manifest puts in the index.
    pub repos: usize,
    pub includes_here: bool,
}

/// `found` is what `resolve_roots` picked; `named` says the caller chose it (`--root`, `--manifest`). None when
/// they did, when no manifest was used, or when the manifest sits in the caller's own repo.
pub fn takeover(named: bool, found: &[Root]) -> Option<Takeover> {
    if named {
        return None;
    }
    takeover_from(&std::env::current_dir().ok()?, found)
}

fn takeover_from(cwd: &Path, found: &[Root]) -> Option<Takeover> {
    // One unnamed root is the current folder: no manifest was used.
    if let [only] = found
        && only.name.is_empty()
    {
        return None;
    }
    let cwd = cwd.canonicalize().ok()?;
    // The manifest used is the nearest one with something of `found` under it.
    let manifest = cwd.ancestors().map(|d| d.join("repos.toml")).find(|m| {
        m.is_file()
            && m.parent()
                .is_some_and(|top| found.iter().any(|r| real(&r.path).starts_with(top)))
    })?;
    let here = own_repo(&cwd);
    let top = manifest.parent()?;
    if here == top || !here.starts_with(top) {
        return None;
    }
    Some(Takeover {
        includes_here: includes(found, &here),
        repos: found.iter().filter(|r| !r.lazy).count(),
        manifest,
        here,
    })
}

fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The repo `dir` belongs to; a linked worktree under `.claude/worktrees` counts as its repo.
fn own_repo(dir: &Path) -> PathBuf {
    let top = dir
        .ancestors()
        .find(|d| d.join(".git").exists())
        .unwrap_or(dir);
    top.ancestors()
        .find(|d| d.ends_with(".claude/worktrees"))
        .and_then(|d| d.parent()?.parent())
        .unwrap_or(top)
        .to_path_buf()
}

fn includes(roots: &[Root], here: &Path) -> bool {
    roots.iter().filter(|r| !r.lazy).any(|r| {
        here.starts_with(real(&r.path)) && !r.skip.iter().any(|s| here.starts_with(real(s)))
    })
}

impl Takeover {
    pub fn note(&self) -> String {
        let here = self.here.display();
        let manifest = self.manifest.display();
        let n = self.repos;
        let s = if n == 1 { "" } else { "s" };
        let alone = quoted(&self.here.to_string_lossy());
        if self.includes_here {
            format!(
                "note: indexed are the {n} repo{s} listed in {manifest}, not only {here}. This repo alone: `brickyard --root {alone} ...`\n"
            )
        } else {
            format!(
                "note: {here} is NOT indexed: {manifest}, found above it, replaces it with the {n} repo{s} it lists. To use this repo: `brickyard --root {alone} ...`\n"
            )
        }
    }

    /// True the first time this is asked of an index for this repo: the note is for the first answer, not every one.
    pub fn first_time(&self, store: &Store) -> bool {
        let Some(file) = store.beside("told") else {
            return true;
        };
        let line = self.here.to_string_lossy();
        let told = std::fs::read_to_string(&file).unwrap_or_default();
        if told.lines().any(|l| l == line) {
            return false;
        }
        // Not remembered when the file cannot be written: saying it twice costs less than failing the answer.
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .and_then(|mut f| writeln!(f, "{line}"));
        true
    }
}

/// The line that replaces "no match" and the like when the index holds no code at all.
pub fn nothing(store: &Store) -> Result<Option<String>> {
    let any: bool = store
        .conn
        .query_row("SELECT EXISTS(SELECT 1 FROM parts)", [], |r| r.get(0))?;
    if any {
        return Ok(None);
    }
    let mut langs: Vec<&str> = Lang::ALL.iter().map(|l| l.name()).collect();
    langs.dedup();
    let under: Vec<String> = store
        .roots
        .iter()
        .filter(|r| !r.lazy)
        .map(|r| r.path.display().to_string())
        .collect();
    let under = match under.as_slice() {
        [one] => one.clone(),
        many => format!("any of the {} repos", many.len()),
    };
    Ok(Some(format!(
        "nothing indexed: no code from {under} is in the index. It reads {} files that git does not ignore; `brickyard languages list` shows more languages to switch on.\n",
        langs.join(", ")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// `ws/repos.toml` lists `ws/listed`; `ws/mine` is a repo it does not list.
    fn workspace(ws: &Path) {
        for repo in ["listed", "mine"] {
            fs::create_dir_all(ws.join(repo).join(".git")).unwrap();
        }
        fs::write(
            ws.join("repos.toml"),
            "[[repo]]\nname = \"listed\"\npath = \"listed\"\nstatus = \"active\"\nkind = \"personal\"\n",
        )
        .unwrap();
    }

    #[test]
    fn a_manifest_above_the_current_repo_is_named_with_whether_the_repo_is_in_it() {
        let d = tempfile::tempdir().unwrap();
        let ws = d.path().canonicalize().unwrap();
        workspace(&ws);
        let found = crate::store::manifest_roots(&ws.join("repos.toml")).unwrap();
        let listed = takeover_from(&ws.join("listed"), &found).unwrap();
        assert!(listed.includes_here && listed.repos == 1);
        assert!(listed.note().contains("not only"), "{}", listed.note());
        let mine = takeover_from(&ws.join("mine"), &found).unwrap();
        assert!(!mine.includes_here);
        let note = mine.note();
        assert!(note.contains("mine is NOT indexed"), "{note}");
        assert!(note.contains("brickyard --root "), "{note}");
        // At the top of the workspace nothing is replaced, and a named root is never overridden.
        assert!(takeover_from(&ws, &found).is_none());
        assert!(takeover(true, &found).is_none());
    }

    #[test]
    fn a_worktree_counts_as_its_repo() {
        let d = tempfile::tempdir().unwrap();
        let tree = d.path().join("app/.claude/worktrees/feature");
        fs::create_dir_all(&tree).unwrap();
        fs::write(tree.join(".git"), "gitdir: elsewhere\n").unwrap();
        assert_eq!(own_repo(&tree), d.path().join("app"));
    }
}
