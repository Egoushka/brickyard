//! A release is refused unless every named CI job succeeded on the commit behind the tag.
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

/// Runs the gate against a commit whose check runs are `runs`; `gh` answers as the API would after `--jq`.
fn gate(runs: &[String]) -> (bool, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("runs"), runs.concat()).unwrap();
    common::program(
        &dir.path().join("gh"),
        &format!(
            "case \"$*\" in\n\
             *commits/refs/tags/v9.9.9\\ *) echo abc123 ;;\n\
             *commits/abc123/check-runs*) cat '{}' ;;\n\
             *) echo \"unexpected: $*\" >&2; exit 1 ;;\n\
             esac\n",
            dir.path().join("runs").display()
        ),
    );
    let path = format!(
        "{}:{}",
        dir.path().display(),
        std::env::var("PATH").unwrap()
    );
    let out = Command::new("bash")
        .arg(".github/release-gate.sh")
        .arg("v9.9.9")
        .args(JOBS)
        .env("PATH", path)
        .env("GITHUB_REPOSITORY", "owner/repo")
        .output()
        .unwrap();
    let said =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.success(), said)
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

/// The names the release asks for must be the names CI reports, or every release is refused.
#[test]
fn the_release_waits_for_the_jobs_ci_runs() {
    let release = std::fs::read_to_string(".github/workflows/release.yml").unwrap();
    let ci = std::fs::read_to_string(".github/workflows/ci.yml").unwrap();
    assert!(
        release.contains("needs: gate"),
        "the release does not wait for the gate"
    );
    let quoted = JOBS.map(|j| format!("\"{j}\"")).join(" ");
    assert!(
        release.contains(&quoted),
        "release.yml does not name {quoted}"
    );
    assert!(ci.contains("\n  ci:\n") && ci.contains("\n  debian:\n"));
    assert!(ci.contains("os: [ubuntu-22.04, ubuntu-22.04-arm]"));
}
