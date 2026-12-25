//! A1: one-file re-index on a synthetic 10k-file repo. Prints every timing; exits 1 when
//! the edit reparses anything but one file, or costs more than the slowest no-op re-index
//! plus the slowest re-index of that same file alone in a one-file store (parse, write and
//! commit), both measured in this same run.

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

    let target = dir.path().join("m50/f5000.rs");
    let edited = format!(
        "{}pub fn edited_part() -> u8 {{ 7 }}\n",
        std::fs::read_to_string(&target)?
    );

    // The same edit, alone: what writing one changed file costs on this machine.
    let solo = tempfile::tempdir()?;
    let solo_file = solo.path().join("f5000.rs");
    std::fs::write(&solo_file, module(5000))?;
    let mut solo_store = Store::open(solo.path(), Some(&solo.path().join(".bench.db")))?;
    solo_store.refresh()?;
    let mut solo_max = 0f64;
    for n in 0..NOOP_SAMPLES {
        let body = if n % 2 == 0 {
            edited.clone()
        } else {
            module(5000)
        };
        std::fs::write(&solo_file, body)?;
        let r = solo_store.refresh()?;
        println!("solo{n}  {r}");
        solo_max = solo_max.max(r.ms);
    }

    // No-op and edit take turns, so a runner that slows down halfway slows both. The edit is judged by its fastest run:
    // a busy runner only adds time, so one slow sample says nothing, while an edit that really costs more than a no-op
    // plus one file is slow in every sample. Read a failure as that first: on 2026-12-25 a query on the write path read
    // every part in the store, which was part of the slowdown that failed main.
    let original = std::fs::read_to_string(&target)?;
    let mut noop_max = 0f64;
    let mut edit_min = f64::INFINITY;
    for n in 0..NOOP_SAMPLES {
        let r = store.refresh()?;
        println!("noop{n}  {r}");
        noop_max = noop_max.max(r.ms);
        std::fs::write(&target, if n % 2 == 0 { &edited } else { &original })?;
        let edit = store.refresh()?;
        println!("edit{n}  {edit}");
        if edit.reparsed != 1 {
            eprintln!("FAIL: edit reparsed {} files, expected 1", edit.reparsed);
            std::process::exit(1);
        }
        edit_min = edit_min.min(edit.ms);
    }
    let bar = noop_max + solo_max;
    println!("bar    {bar:.1} ms = max noop {noop_max:.1} + max one-file re-index {solo_max:.2}");

    if edit_min > bar {
        eprintln!("FAIL: fastest edit {edit_min:.1} ms > bar {bar:.1} ms");
        std::process::exit(1);
    }
    println!("PASS");
    Ok(())
}
