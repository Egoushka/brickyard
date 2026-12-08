//! A1: one-file re-index on a synthetic 10k-file repo. Prints every timing; exits 1 when
//! the edit reparses anything but one file, or costs more than the slowest no-op re-index
//! plus the slowest single-file parse measured in this same run.

use brickyard::store::Store;
use std::fmt::Write;

const FILES: usize = 10_000;
const NOOP_SAMPLES: usize = 5;

fn module(i: usize) -> String {
    let mut s = String::new();
    for j in 0..4 {
        let _ = writeln!(
            s,
            "/// Part {j} of module {i}.\npub fn item_{i}_{j}(x: u64) -> u64 {{\n    let y = x.wrapping_mul({j} + 1);\n    y ^ {i}\n}}\n"
        );
    }
    s
}

fn main() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    for i in 0..FILES {
        let sub = dir.path().join(format!("m{}", i / 100));
        std::fs::create_dir_all(&sub)?;
        std::fs::write(sub.join(format!("f{i}.rs")), module(i))?;
    }
    let db = dir.path().join(".bench.db");
    let mut store = Store::open(dir.path(), Some(&db))?;

    let full = store.refresh()?;
    println!("full   {full} (max file {:.2} ms)", full.max_file_ms);

    let mut noop_max = 0f64;
    for n in 0..NOOP_SAMPLES {
        let r = store.refresh()?;
        println!("noop{n}  {r}");
        noop_max = noop_max.max(r.ms);
    }

    let target = dir.path().join("m50/f5000.rs");
    let mut src = std::fs::read_to_string(&target)?;
    src.push_str("pub fn edited_part() -> u8 { 7 }\n");
    std::fs::write(&target, src)?;
    let edit = store.refresh()?;
    let bar = noop_max + full.max_file_ms;
    println!("edit   {edit}");
    println!(
        "bar    {bar:.1} ms = max noop {noop_max:.1} + max file parse {:.2}",
        full.max_file_ms
    );

    if edit.reparsed != 1 {
        eprintln!("FAIL: edit reparsed {} files, expected 1", edit.reparsed);
        std::process::exit(1);
    }
    if edit.ms > bar {
        eprintln!("FAIL: edit {:.1} ms > bar {bar:.1} ms", edit.ms);
        std::process::exit(1);
    }
    println!("PASS");
    Ok(())
}
