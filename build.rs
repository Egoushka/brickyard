use std::process::Command;

fn run(cmd: &str, args: &[&str]) -> String {
    Command::new(cmd)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Run again when the commit moves. HEAD names a branch and its log grows with every commit; in a linked worktree
    // `.git` is a file, so git is asked where the two are.
    for name in ["HEAD", "logs/HEAD"] {
        let path = run("git", &["rev-parse", "--git-path", name]);
        if std::path::Path::new(&path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    println!("cargo:rerun-if-env-changed=BRICKYARD_COMMIT");
    let commit = std::env::var("BRICKYARD_COMMIT")
        .ok()
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| run("git", &["rev-parse", "--short=12", "HEAD"]));
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    println!("cargo:rustc-env=BRICKYARD_BUILD_COMMIT={commit}");
    let mut version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    if commit != "unknown" {
        version = format!("{version} ({commit})");
    }
    println!("cargo:rustc-env=BRICKYARD_BUILD_VERSION={version}");
    println!(
        "cargo:rustc-env=BRICKYARD_BUILD_RUSTC={}",
        run(&rustc, &["--version"])
    );
}
