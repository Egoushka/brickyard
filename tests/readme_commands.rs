//! Every command README.md shows runs against this build; the `readme-release` workflow runs the same script
//! against the latest release.

#![cfg(unix)]

use std::process::Command;

#[test]
fn every_readme_command_runs_against_this_build() {
    let o = Command::new("sh")
        .args([
            ".github/readme-commands.sh",
            env!("CARGO_BIN_EXE_brickyard"),
        ])
        .env_remove("README_NETWORK")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
}
