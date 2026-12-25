//! Lookups asked from inside a linked git worktree are answered from its files: the workspace store holds the main
//! checkout, so it would answer with code the caller is not working on.

use crate::fresh::Background;
use crate::store::{Store, resolve_roots};
use anyhow::Result;
use std::path::{Path, PathBuf};

struct Linked {
    top: PathBuf,
    /// `<main>/.git/worktrees/<name>`: git removes it with the worktree.
    gitdir: PathBuf,
    main: PathBuf,
}

/// The linked worktree `dir` is in; None in a main checkout, a submodule or outside git.
fn linked(dir: &Path) -> Option<Linked> {
    let dir = dir.canonicalize().ok()?;
    for top in dir.ancestors() {
        let dot = top.join(".git");
        if dot.is_dir() {
            return None;
        }
        let Ok(text) = std::fs::read_to_string(&dot) else {
            continue;
        };
        let gitdir = top.join(text.lines().next()?.strip_prefix("gitdir:")?.trim());
        let gitdir = gitdir.canonicalize().ok()?;
        let worktrees = gitdir.parent()?;
        if worktrees.file_name()? != "worktrees" {
            return None;
        }
        let main = worktrees.parent()?.parent()?.to_path_buf();
        return Some(Linked {
            top: top.to_path_buf(),
            gitdir,
            main,
        });
    }
    None
}

/// The top of the linked worktree `dir` is in and the main checkout it belongs to.
pub(crate) fn checkout(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    linked(dir).map(|w| (w.top, w.main))
}

/// The store of the worktree a lookup is about, with the line that says so; None to answer from `workspace`.
/// The worktree is the one an absolute target lies in, else the one `here` is in, and only of a repo `workspace`
/// already indexes. Targets naming this repo (`repo:…`) or written absolutely are rewritten to fit the new
/// store; a target or `--repo` naming another repo stays with the workspace.
pub fn answering(
    workspace: &Store,
    here: Option<&Path>,
    targets: &mut [&mut String],
    repo: &mut Option<String>,
    // A target that is just the repo's name means all of it, as `map` reads it.
    whole_repo: bool,
) -> Result<Option<(Store, String)>> {
    let absolute = targets.iter().find_map(|t| {
        let path = Path::new(t.as_str());
        path.is_absolute()
            .then(|| path.ancestors().find(|a| a.exists()).and_then(linked))
            .flatten()
    });
    let Some(worktree) = absolute.or_else(|| here.and_then(linked)) else {
        return Ok(None);
    };
    let roots: Vec<(&str, PathBuf)> = workspace
        .roots
        .iter()
        .filter(|r| !r.lazy)
        .filter_map(|r| Some((r.name.as_str(), r.path.canonicalize().ok()?)))
        .collect();
    let known = roots
        .iter()
        .find(|(_, p)| *p == worktree.main || *p == worktree.top)
        // Without a manifest the only root is the current directory, somewhere inside the worktree.
        .or_else(|| match roots.as_slice() {
            [only @ ("", path)] if path.starts_with(&worktree.top) => Some(only),
            _ => None,
        });
    let Some(&(name, _)) = known else {
        return Ok(None);
    };
    let name = if name.is_empty() {
        worktree
            .main
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    } else {
        name.to_string()
    };
    let this = |r: &str| r == name || r.split_once('@').is_some_and(|(base, _)| base == name);
    if repo.as_deref().is_some_and(|r| !this(r)) {
        return Ok(None);
    }
    let mut rewritten = Vec::new();
    for target in targets.iter() {
        let mut t = target.as_str();
        if let Some((prefix, rest)) = t.split_once(':') {
            if this(prefix) {
                t = rest;
            } else if workspace.roots.iter().any(|r| r.name == prefix) {
                return Ok(None);
            }
        }
        if Path::new(t).is_absolute() {
            let Ok(inside) = Path::new(t).strip_prefix(&worktree.top) else {
                return Ok(None);
            };
            rewritten.push(inside.to_string_lossy().into_owned());
        } else if whole_repo && t == name && !worktree.top.join(t).exists() {
            rewritten.push(String::new());
        } else {
            rewritten.push(t.to_string());
        }
    }
    let roots = resolve_roots(std::slice::from_ref(&worktree.top), None)?;
    let facts = workspace.facts_path().map(Path::to_path_buf);
    let mut store = Store::open_with(
        roots.clone(),
        Some(&worktree.gitdir.join("brickyard.db")),
        facts.clone(),
    )
    .or_else(|_| Store::open_with(roots, None, facts))?;
    store.background = workspace.background.as_ref().map(|_| Background {
        program: None,
        flags: vec!["--root".into(), worktree.top.clone().into_os_string()],
        flags_only: true,
    });
    for (target, new) in targets.iter_mut().zip(rewritten) {
        **target = new;
    }
    *repo = None;
    let head = format!("root: {} (worktree of {name})\n", worktree.top.display());
    Ok(Some((store, head)))
}
