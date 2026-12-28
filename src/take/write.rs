//! Puts a take into the target so that a failure or a kill never leaves it stuck: every file is first written beside
//! its place, then renamed, in the order given. The caller puts the record of ownership before the first file.

use anyhow::{Context, Result};
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

const TEMP: &str = "brickyard-tmp";

/// A path inside the target that writing to cannot leave the target.
fn within(into: &Path, rel: &str) -> Result<PathBuf> {
    anyhow::ensure!(
        Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_))),
        "{rel} is not a path inside the target"
    );
    let path = into.join(rel);
    let top = into.canonicalize()?;
    let mut at = path.as_path();
    loop {
        match at.symlink_metadata() {
            Ok(meta) => {
                anyhow::ensure!(
                    at == into || !meta.file_type().is_symlink(),
                    "{rel}: {} is a link; take does not write through links",
                    at.display()
                );
                anyhow::ensure!(
                    at.canonicalize()?.starts_with(&top),
                    "{rel} leads outside the target"
                );
                return Ok(path);
            }
            Err(_) => at = at.parent().context("a path with no parent")?,
        }
    }
}

/// What a failed run made and has to take away again.
#[derive(Default)]
struct Made {
    dirs: Vec<PathBuf>,
    temps: Vec<PathBuf>,
}

impl Made {
    fn folder(&mut self, dir: &Path) -> Result<()> {
        let missing: Vec<&Path> = dir
            .ancestors()
            .take_while(|a| !a.as_os_str().is_empty() && a.symlink_metadata().is_err())
            .collect();
        for path in missing.into_iter().rev() {
            std::fs::create_dir(path).with_context(|| format!("create {}", path.display()))?;
            self.dirs.push(path.to_path_buf());
        }
        Ok(())
    }

    fn undo(&self) {
        for temp in &self.temps {
            let _ = std::fs::remove_file(temp);
        }
        for dir in self.dirs.iter().rev() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// Writes each `(path in the target, text)`. A path may come twice; it then holds the later text at the end.
pub(super) fn write(into: &Path, steps: &[(&str, &str)]) -> Result<()> {
    let mut made = Made::default();
    let targets = match stage(into, steps, &mut made) {
        Ok(targets) => targets,
        Err(e) => {
            made.undo();
            return Err(e.context("nothing was written"));
        }
    };
    for (n, (temp, path)) in made.temps.iter().zip(&targets).enumerate() {
        let renamed = step().and_then(|()| std::fs::rename(temp, path));
        if let Err(e) = renamed {
            for temp in &made.temps[n..] {
                let _ = std::fs::remove_file(temp);
            }
            return Err(e).with_context(|| {
                format!(
                    "put {} in place; {n} of {} writes are done, run the same take again to finish",
                    path.display(),
                    targets.len()
                )
            });
        }
    }
    Ok(())
}

/// Every text on disk beside its place, and the places.
fn stage(into: &Path, steps: &[(&str, &str)], made: &mut Made) -> Result<Vec<PathBuf>> {
    made.folder(into)?;
    // All paths are checked before the first write.
    let targets = steps
        .iter()
        .map(|(to, _)| within(into, to))
        .collect::<Result<Vec<_>>>()?;
    for (n, (path, (_, text))) in targets.iter().zip(steps).enumerate() {
        anyhow::ensure!(!path.is_dir(), "{} is a folder", path.display());
        let dir = path.parent().context("a path with no parent")?;
        made.folder(dir)?;
        let name = path.file_name().context("a path with no name")?;
        let mut temp_name = name.to_os_string();
        if targets[..n].contains(path) {
            temp_name.push(".again");
        }
        temp_name.push(".");
        temp_name.push(TEMP);
        let temp = dir.join(temp_name);
        // What an interrupted run left; removing takes a link away without following it.
        let _ = std::fs::remove_file(&temp);
        let written = step().and_then(|()| {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            made.temps.push(temp.clone());
            file.write_all(text.as_bytes())?;
            if let Ok(old) = path.metadata() {
                file.set_permissions(old.permissions())?;
            }
            Ok(())
        });
        written.with_context(|| format!("write {}", path.display()))?;
    }
    Ok(targets)
}

/// The lines only the old text has and those only the new one has.
pub(super) fn changed(old: &str, new: &str) -> (Vec<String>, Vec<String>) {
    let (old, new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old, new) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    // The longest run of lines both keep, from each pair of positions to the end.
    let mut kept = vec![vec![0usize; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            kept[i][j] = if old[i] == new[j] {
                kept[i + 1][j + 1] + 1
            } else {
                kept[i + 1][j].max(kept[i][j + 1])
            };
        }
    }
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    let (mut i, mut j) = (0, 0);
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old[i] == new[j] {
            (i, j) = (i + 1, j + 1);
        } else if j < new.len() && (i == old.len() || kept[i][j + 1] >= kept[i + 1][j]) {
            added.push(new[j].to_string());
            j += 1;
        } else {
            removed.push(old[i].to_string());
            i += 1;
        }
    }
    (removed, added)
}

fn step() -> std::io::Result<()> {
    #[cfg(test)]
    fault::hit()?;
    Ok(())
}

/// A write or rename that fails, or a process that dies there, for the tests.
#[cfg(test)]
pub(super) mod fault {
    use std::cell::Cell;

    thread_local!(static AT: Cell<Option<(usize, bool)>> = const { Cell::new(None) });

    /// Lets `n` steps through; the next one fails, or kills the run when `kill`.
    pub(crate) fn arm(n: usize, kill: bool) {
        AT.set(Some((n, kill)));
    }

    /// Whether the fault is still waiting to happen.
    pub(crate) fn disarm() -> bool {
        AT.take().is_some()
    }

    pub(super) fn hit() -> std::io::Result<()> {
        match AT.get() {
            Some((0, kill)) => {
                AT.set(None);
                assert!(!kill, "killed here");
                Err(std::io::Error::other("planted fault"))
            }
            Some((n, kill)) => {
                AT.set(Some((n - 1, kill)));
                Ok(())
            }
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_cannot_leave_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let into = dir.path().join("app");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&into).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, into.join("linked")).unwrap();
        let absolute = outside.join("a.txt").display().to_string();
        let mut bad = vec!["../a.txt", "src/../../a.txt", absolute.as_str()];
        if cfg!(unix) {
            bad.push("linked/a.txt");
        }
        for path in bad {
            let e = write(&into, &[("fine.txt", "x"), (path, "x")]).unwrap_err();
            let said = format!("{e:#}");
            assert!(said.contains("nothing was written"), "{path}: {said}");
            assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "{path}");
            assert!(!into.join("fine.txt").exists(), "{path}");
        }
        assert!(!dir.path().join("a.txt").exists());
    }

    #[test]
    fn the_report_of_an_edit_is_the_lines_that_differ() {
        let (removed, added) = changed("a\nb\nc\n", "a\nx\nb\nc\ny\n");
        assert_eq!((removed, added), (vec![], vec!["x".into(), "y".into()]));
        let (removed, added) = changed("{\n  \"a\": 1\n}\n", "{\n  \"a\": 1,\n  \"b\": 2\n}\n");
        assert_eq!(removed, ["  \"a\": 1"]);
        assert_eq!(added, ["  \"a\": 1,", "  \"b\": 2"]);
    }
}
