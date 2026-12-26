//! The list of commands in the guide is the program's own help.

#![cfg(unix)]

use std::process::Command;

#[test]
fn the_reference_lists_every_command_as_help_prints_it() {
    let o = Command::new("sh")
        .args([
            ".github/reference.sh",
            env!("CARGO_BIN_EXE_brickyard"),
            "--check",
        ])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
}
