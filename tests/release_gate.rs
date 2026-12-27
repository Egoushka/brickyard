//! A release is refused unless every named CI job succeeded on the commit that gets built.
//! The gate is a shell script run by release.yml; here it asks a stand-in `gh`.
#![cfg(target_os = "linux")]

mod common;

use std::process::Command;

const JOBS: [&str; 3] = ["ci", "debian (ubuntu-22.04)", "debian (ubuntu-22.04-arm)"];

fn run(app: &str, name: &str, status: &str, conclusion: &str) -> String {
    format!("{app}\t{name}\t{status}\t{conclusion}\n")
}

fn green() -> Vec<String> {
    JOBS.iter()
        .map(|j| run("github-actions", j, "completed", "success"))
        .collect()
}

/// What a stand-in `gh` knows, answering as the API would after `--jq`: the built commit `abc123` with the check
/// runs `runs` and its place against main, and a tag `v9.9.9` that now points at `def456`, green and on main.
fn ask(wanted: &str, runs: &[String], place: &str) -> (bool, String) {
    let dir = tempfile::tempdir().unwrap();
    let built = dir.path().join("built");
    let moved = dir.path().join("moved");
    std::fs::write(&built, runs.concat()).unwrap();
    std::fs::write(&moved, green().concat()).unwrap();
    common::program(
        &dir.path().join("gh"),
        &format!(
            "case \"$*\" in\n\
             *commits/abc123\\ *) echo abc123 ;;\n\
             *commits/refs/tags/v9.9.9\\ *) echo def456 ;;\n\
             *compare/main...abc123\\ *) echo {place} ;;\n\
             *compare/main...def456\\ *) echo behind ;;\n\
             *commits/abc123/check-runs*) cat '{}' ;;\n\
             *commits/def456/check-runs*) cat '{}' ;;\n\
             *) echo \"unexpected: $*\" >&2; exit 1 ;;\n\
             esac\n",
            built.display(),
            moved.display()
        ),
    );
    let path = format!(
        "{}:{}",
        dir.path().display(),
        std::env::var("PATH").unwrap()
    );
    let out = Command::new("bash")
        .arg(".github/release-gate.sh")
        .arg(wanted)
        .args(JOBS)
        .env("PATH", path)
        .env("GITHUB_REPOSITORY", "owner/repo")
        .output()
        .unwrap();
    let said =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.success(), said)
}

fn gate(runs: &[String]) -> (bool, String) {
    ask("abc123", runs, "identical")
}

#[test]
fn passes_when_every_job_succeeded() {
    let (ok, said) = gate(&green());
    assert!(ok, "{said}");
}

#[test]
fn refuses_a_red_job() {
    let mut runs = green();
    runs[2] = run("github-actions", JOBS[2], "completed", "failure");
    let (ok, said) = gate(&runs);
    assert!(
        !ok && said.contains("'debian (ubuntu-22.04-arm)' is not successful"),
        "{said}"
    );
}

#[test]
fn refuses_a_missing_job() {
    let mut runs = green();
    runs.remove(1);
    let (ok, said) = gate(&runs);
    assert!(
        !ok && said.contains("'debian (ubuntu-22.04)' did not run"),
        "{said}"
    );
}

#[test]
fn refuses_a_running_job() {
    let mut runs = green();
    runs[0] = run("github-actions", JOBS[0], "in_progress", "none");
    let (ok, said) = gate(&runs);
    assert!(!ok && said.contains("'ci' is not successful"), "{said}");
}

#[test]
fn refuses_a_skipped_or_cancelled_job() {
    for conclusion in ["skipped", "cancelled", "neutral"] {
        let mut runs = green();
        runs[0] = run("github-actions", JOBS[0], "completed", conclusion);
        let (ok, said) = gate(&runs);
        assert!(!ok, "{conclusion}: {said}");
    }
}

#[test]
fn a_second_red_run_of_a_green_job_refuses() {
    let mut runs = green();
    runs.push(run("github-actions", JOBS[0], "completed", "failure"));
    let (ok, said) = gate(&runs);
    assert!(!ok, "{said}");
}

#[test]
fn only_the_workflows_own_runs_count() {
    let mut runs = green();
    runs[0] = run("another-app", JOBS[0], "completed", "success");
    let (ok, said) = gate(&runs);
    assert!(!ok && said.contains("'ci' did not run"), "{said}");
}

/// The tag was moved to a green commit after the run that builds the old one started.
#[test]
fn a_moved_tag_does_not_vouch_for_the_commit_being_built() {
    let mut runs = green();
    runs[0] = run("github-actions", JOBS[0], "completed", "failure");
    let (ok, said) = gate(&runs);
    assert!(!ok && said.contains("on abc123"), "{said}");
    let (ok, said) = ask("refs/tags/v9.9.9", &runs, "identical");
    assert!(ok, "a build by tag name is checked at the tag: {said}");
}

#[test]
fn a_commit_off_main_is_refused_although_its_runs_are_green() {
    for place in ["ahead", "diverged"] {
        let (ok, said) = ask("abc123", &green(), place);
        assert!(!ok && said.contains("not on main"), "{place}: {said}");
    }
}

/// The release must ask about the commit it builds and for the jobs CI reports, or the gate guards something else.
#[test]
fn the_release_waits_for_the_jobs_ci_runs() {
    let release = std::fs::read_to_string(".github/workflows/release.yml").unwrap();
    let ci = std::fs::read_to_string(".github/workflows/ci.yml").unwrap();
    assert!(
        release.contains("needs: gate"),
        "the release does not wait for the gate"
    );
    assert!(
        release.contains(
            "REF: ${{ inputs.tag && format('refs/tags/{0}', inputs.tag) || github.sha }}"
        )
    );
    let quoted = JOBS.map(|j| format!("\"{j}\"")).join(" ");
    let call = format!("\"$REF\" {quoted}");
    assert!(
        release.contains(&call),
        "release.yml does not ask for {call}"
    );
    assert!(ci.contains("\n  ci:\n") && ci.contains("\n  debian:\n"));
    assert!(ci.contains("os: [ubuntu-22.04, ubuntu-22.04-arm]"));
}
