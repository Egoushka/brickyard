//! Every command README.md shows runs against this build; the `readme-release` workflow runs the same script
//! against the latest release.

#![cfg(unix)]

use std::process::Command;

const BUILD: &str = env!("CARGO_BIN_EXE_brickyard");
const DRAFT: &str = "tests/fixtures/readme/draft.md";

fn check(set: impl FnOnce(&mut Command)) -> String {
    let mut c = Command::new("sh");
    c.arg(".github/readme-commands.sh")
        .env_remove("README_NETWORK")
        .env_remove("README_FILE");
    set(&mut c);
    let o = c.output().unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(o.status.success(), "{said}");
    said
}

#[test]
fn every_readme_command_runs_against_this_build() {
    check(|c| {
        c.arg(BUILD);
    });
}

/// The check follows the README it is given: its blocks, names and files, not the text of one version.
#[test]
fn a_readme_with_other_names_files_and_headings_is_checked() {
    let said = check(|c| {
        c.arg(BUILD).env("README_FILE", DRAFT);
    });
    for command in [
        "find compute a check digit --limit 1",
        "callers CheckLuhnDigit",
        "show Luhn.IsValid",
        "twins Attest/SinExtensions.cs",
        "dups",
        "mcp",
    ] {
        assert!(
            said.contains(&format!("ok: brickyard {command}\n")),
            "{said}"
        );
    }
}

/// Without a build it installs with the README's install line, wherever that line stands.
#[test]
fn the_install_line_is_found_in_any_shell_block() {
    let path = format!(
        "{}/tests/fixtures/readme/bin:{}",
        env!("CARGO_MANIFEST_DIR"),
        std::env::var("PATH").unwrap_or_default()
    );
    let said = check(|c| {
        c.env("README_FILE", DRAFT)
            .env("PATH", path)
            .env("FAKE_BRICKYARD", BUILD);
    });
    assert!(said.contains("ok: brickyard twins "), "{said}");
}
