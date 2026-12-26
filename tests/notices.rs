//! A release holds other people's code, so their licence notices go with it: the file has to follow Cargo.lock.

#![cfg(unix)]

use std::process::Command;

#[test]
fn the_third_party_notices_follow_the_dependencies() {
    let o = Command::new("python3")
        .args(["-I", ".github/notices.py", "--check"])
        .env("CARGO", env!("CARGO"))
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}
