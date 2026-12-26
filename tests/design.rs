//! D1: deterministic design parts from DESIGN.md, CSS and code components; `brickyard design stats`.
//! The planted repo is `tests/design_fixture`; expected counts below were worked out by hand from its files.

use std::path::Path;
use std::process::Command;

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &dest);
        } else {
            std::fs::copy(e.path(), dest).unwrap();
        }
    }
}

fn planted() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    copy_tree(Path::new("tests/design_fixture"), dir.path());
    dir
}

fn planted_d3() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    copy_tree(Path::new("tests/design_fixture_d3"), dir.path());
    dir
}

fn run(dir: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", dir.to_str().unwrap(), "--db"])
        .arg(dir.join(".by.db"))
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

fn run_roots(parent: &Path, roots: &[&Path], args: &[&str]) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_brickyard"));
    for root in roots {
        cmd.arg("--root").arg(root);
    }
    cmd.arg("--db").arg(parent.join(".by.db")).args(args);
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

#[test]
fn design_parts_parse_find_show_map_and_dups() {
    let dir = planted();

    let stats = run(dir.path(), &["design", "stats"]);
    assert!(stats.contains("design parts:"), "{stats}");
    assert!(stats.contains("token="), "{stats}");
    assert!(stats.contains("component="), "{stats}");
    assert!(stats.contains("class="), "{stats}");
    assert!(stats.contains("pattern="), "{stats}");
    assert!(stats.contains("  DESIGN.md "), "{stats}");
    assert!(
        stats.contains("  App.tsx [css]") || stats.contains("  App.tsx "),
        "{stats}"
    );
    assert!(
        stats.contains("  notes.scss: unsupported design file (not parsed)"),
        "{stats}"
    );

    let found = run(
        dir.path(),
        &["design", "find", "button primary", "--kind", "component"],
    );
    assert!(found.contains("components.button-primary"), "{found}");
    assert!(found.contains("colors.live"), "{found}");

    let css_token = run(dir.path(), &["design", "show", "--gap"]);
    assert!(css_token.contains("8px"), "{css_token}");
    let md_token = run(dir.path(), &["design", "show", "--canvas"]);
    assert!(md_token.contains("oklch"), "{md_token}");

    let typed = run(
        dir.path(),
        &["design", "find", "Props", "--kind", "component"],
    );
    assert!(
        typed.contains("no match"),
        "type alias counted as component: {typed}"
    );

    let map = run(dir.path(), &["design", "map"]);
    assert!(map.contains("design map:"), "{map}");
    assert!(map.contains("tokens ("), "{map}");
    assert!(map.contains("components ("), "{map}");
    assert!(map.contains("patterns and rules ("), "{map}");

    let dups = run(dir.path(), &["design", "dups"]);
    assert!(dups.contains("token:--gap (2)"), "{dups}");
    assert!(!dups.contains("class:shape:"), "{dups}");
    let class_dups = run(dir.path(), &["design", "dups", "--kind", "class"]);
    assert!(
        class_dups.contains("class:shape:.field (2)"),
        "{class_dups}"
    );
}

#[test]
fn design_facts_rank_and_same_groups_renamed_copies() {
    let dir = planted_d3();
    let app = dir.path().join("app");
    let other = dir.path().join("other");

    let found = run_roots(
        dir.path(),
        &[app.as_path(), other.as_path()],
        &["design", "find", "button", "--kind", "component"],
    );
    let lines: Vec<&str> = found.lines().collect();
    assert!(lines.len() >= 2, "{found}");
    assert!(lines[0].contains("ActionButton"), "{found}");
    assert!(lines[0].contains("used_by=3"), "{found}");
    assert!(lines[0].contains("approved_by=1"), "{found}");
    assert!(lines[1].contains("ButtonLike"), "{found}");

    let same = run_roots(
        dir.path(),
        &[app.as_path(), other.as_path()],
        &["design", "same", "button"],
    );
    assert!(same.contains("app:Button.tsx"), "{same}");
    assert!(same.contains("other:ButtonLike.tsx"), "{same}");
    assert!(same.contains("component:shape:"), "{same}");
}

#[test]
fn design_refresh_is_incremental_and_removes_deleted_files() {
    let dir = planted();
    let first = run(dir.path(), &["design", "stats"]);
    assert!(first.contains("token="), "{first}");
    let first_ink = run(dir.path(), &["design", "show", "colors.ink"]);
    assert!(first_ink.contains("#090c0b"), "{first_ink}");

    let design = dir.path().join("DESIGN.md");
    let text = std::fs::read_to_string(&design).unwrap();
    std::fs::write(&design, text.replace("#090c0b", "#ffffff")).unwrap();
    let shown = run(dir.path(), &["design", "show", "colors.ink"]);
    assert!(shown.contains("#ffffff"), "{shown}");

    std::fs::remove_file(&design).unwrap();
    let gone = run(dir.path(), &["design", "show", "colors.ink"]);
    assert!(gone.contains("no design part matches"), "{gone}");
    let stats = run(dir.path(), &["design", "stats"]);
    assert!(!stats.contains("  DESIGN.md "), "{stats}");
}

fn write_file(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn run_in(dir: &Path, roots: &[&Path], args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_brickyard"));
    for root in roots {
        cmd.arg("--root").arg(root);
    }
    cmd.arg("--db")
        .arg(dir.join(".by.db"))
        .current_dir(dir)
        .args(args);
    cmd.output().unwrap()
}

#[test]
fn tsx_component_edits_rebuild_design_components_and_rust_edits_keep_them() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    let comp = app.join("src/components/Widget.tsx");
    write_file(&comp, "export function Widget() { return null; }\n");

    let found = run_in(
        dir.path(),
        &[app.as_path()],
        &["design", "find", "widget", "--kind", "component"],
    );
    assert!(found.status.success());
    let text = String::from_utf8_lossy(&found.stdout);
    assert!(
        text.contains("src/components/Widget.tsx:1 component Widget"),
        "{text}"
    );

    write_file(
        &comp,
        "export function Widget() { return 1; }\nexport function Gadget() { return 2; }\n",
    );
    let found = run_in(
        dir.path(),
        &[app.as_path()],
        &["design", "find", "gadget", "--kind", "component"],
    );
    assert!(found.status.success());
    let text = String::from_utf8_lossy(&found.stdout);
    assert!(
        text.contains("src/components/Widget.tsx:2 component Gadget"),
        "{text}"
    );

    write_file(&app.join("src/lib.rs"), "fn helper() -> u8 { 1 }\n");
    let found = run_in(
        dir.path(),
        &[app.as_path()],
        &["design", "find", "gadget", "--kind", "component"],
    );
    assert!(found.status.success());
    let text = String::from_utf8_lossy(&found.stdout);
    assert!(
        text.contains("src/components/Widget.tsx:2 component Gadget"),
        "{text}"
    );
}

#[test]
fn d4_guard_refuses_a_copy_and_a_miss_receipt_passes() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    let target = dir.path().join("target");
    write_file(
        &app.join("src/components/Button.tsx"),
        "export function ActionButton(): string {\n  return \"go\";\n}\n",
    );
    write_file(&target.join("package.json"), "{\"name\":\"target\"}\n");
    write_file(
        &target.join("tsconfig.json"),
        "{\"compilerOptions\":{\"noEmit\":true,\"strict\":false,\"types\":[]},\"include\":[\"src\"]}\n",
    );
    let copy = target.join("src/components/ActionButton.tsx");
    write_file(
        &copy,
        "export function ActionButton(): string {\n  return \"go\";\n}\n",
    );
    let roots = [app.as_path(), target.as_path()];

    let refused = run_in(
        dir.path(),
        &roots,
        &[
            "design",
            "guard",
            "--file",
            "target/src/components/ActionButton.tsx",
        ],
    );
    assert!(!refused.status.success(), "guard must refuse a copy");
    let text = String::from_utf8_lossy(&refused.stdout);
    assert!(text.contains("guard: refused"), "{text}");
    assert!(text.contains("ActionButton"), "{text}");
    assert!(text.contains("app:src/components/Button.tsx"), "{text}");
    assert!(
        text.contains("take: brickyard design take ActionButton --into target"),
        "{text}"
    );

    let receipt = run_in(
        dir.path(),
        &roots,
        &[
            "design",
            "guard",
            "--file",
            "target/src/components/ActionButton.tsx",
            "--receipt",
            "target copy has a different return contract",
        ],
    );
    assert!(
        receipt.status.success(),
        "{}",
        String::from_utf8_lossy(&receipt.stderr)
    );
    let rtext = String::from_utf8_lossy(&receipt.stdout);
    assert!(rtext.contains("miss receipt recorded"), "{rtext}");

    let passed = run_in(
        dir.path(),
        &roots,
        &[
            "design",
            "guard",
            "--file",
            "target/src/components/ActionButton.tsx",
        ],
    );
    assert!(
        passed.status.success(),
        "{}",
        String::from_utf8_lossy(&passed.stderr)
    );
    let ptext = String::from_utf8_lossy(&passed.stdout);
    assert!(ptext.contains("passes with miss receipt"), "{ptext}");
}

#[test]
fn d4_take_places_component_with_tokens_rules_and_provenance_and_briefs_across_languages() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    let target = dir.path().join("target");
    let rust = dir.path().join("rustprod");
    write_file(
        &app.join("src/components/Button.tsx"),
        "export function ActionButton(): string {\n  const color = \"var(--live)\";\n  return color;\n}\n",
    );
    write_file(
        &app.join("src/styles/theme.css"),
        ":root {\n  --live: #7bd9d0;\n}\n",
    );
    write_file(
        &app.join("DESIGN.md"),
        "---\ncolors:\n  ink: \"#090c0b\"\n---\n\n# App\n",
    );
    write_file(
        &app.join("skills/ui-design/rules.md"),
        "# Button rhythm\n\nUse one primary action per surface.\n",
    );
    write_file(
        &app.join(".devbox/state/ui-gate/records.jsonl"),
        "{\"id\":\"rec1\",\"repo\":\"app\",\"pass\":true,\"judge\":{\"pass\":true},\"at\":\"2099-01-01T00:00:00.000Z\",\"file\":\"/tmp/fixture.png\"}\n",
    );
    write_file(&target.join("package.json"), "{\"name\":\"target\"}\n");
    write_file(
        &target.join("tsconfig.json"),
        "{\"compilerOptions\":{\"noEmit\":true,\"strict\":false,\"types\":[]},\"include\":[\"src\"]}\n",
    );
    write_file(
        &rust.join("Cargo.toml"),
        "[package]\nname = \"rustprod\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(&rust.join("src/lib.rs"), "pub fn ok() -> bool { true }\n");
    let roots = [app.as_path(), target.as_path(), rust.as_path()];

    let taken = run_in(
        dir.path(),
        &roots,
        &["design", "take", "ActionButton", "--into", "target"],
    );
    assert!(
        taken.status.success(),
        "{}",
        String::from_utf8_lossy(&taken.stderr)
    );
    let text = String::from_utf8_lossy(&taken.stdout);
    assert!(
        text.contains("wrote: src/components/ActionButton.tsx"),
        "{text}"
    );
    assert!(
        text.contains("token: --live -> styles/tokens.css"),
        "{text}"
    );
    assert!(text.contains("Button rhythm"), "{text}");
    assert!(text.contains("verdicts: approved_by=1"), "{text}");
    assert!(
        text.contains("taken_from: app:src/components/Button.tsx"),
        "{text}"
    );
    let written = std::fs::read_to_string(target.join("src/components/ActionButton.tsx")).unwrap();
    assert!(
        written.contains("taken_from app:src/components/Button.tsx"),
        "{written}"
    );
    assert!(
        written.contains("export function ActionButton"),
        "{written}"
    );
    let css = std::fs::read_to_string(target.join("styles/tokens.css")).unwrap();
    assert!(css.contains("--live: #7bd9d0"), "{css}");

    let shown = run_in(dir.path(), &roots, &["design", "show", "ActionButton"]);
    let stext = String::from_utf8_lossy(&shown.stdout);
    assert!(
        stext.contains("taken_from: app:src/components/Button.tsx"),
        "{stext}"
    );

    // Type-checked only where a compiler with the fixture's types is named.
    if let Some(tsc) = std::env::var_os("BRICKYARD_TEST_TSC") {
        let check = Command::new(tsc)
            .args(["-p", target.join("tsconfig.json").to_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            check.status.success(),
            "tsc failed:\n{}\n{}",
            String::from_utf8_lossy(&check.stdout),
            String::from_utf8_lossy(&check.stderr)
        );
    }

    let token = run_in(
        dir.path(),
        &roots,
        &["design", "take", "colors.ink", "--into", "target"],
    );
    assert!(
        token.status.success(),
        "{}",
        String::from_utf8_lossy(&token.stderr)
    );
    let ttext = String::from_utf8_lossy(&token.stdout);
    assert!(ttext.contains("wrote: DESIGN.md"), "{ttext}");
    let design = std::fs::read_to_string(target.join("DESIGN.md")).unwrap();
    assert!(design.contains("`colors.ink`"), "{design}");

    let brief = run_in(
        dir.path(),
        &roots,
        &["design", "take", "ActionButton", "--into", "rustprod"],
    );
    assert!(
        brief.status.success(),
        "{}",
        String::from_utf8_lossy(&brief.stderr)
    );
    let btext = String::from_utf8_lossy(&brief.stdout);
    assert!(btext.contains("porting brief: ActionButton"), "{btext}");
    assert!(btext.contains("taste rules"), "{btext}");
    assert!(btext.contains("Button rhythm"), "{btext}");
    assert!(btext.contains("skills/ui-design/rules.md"), "{btext}");
    assert!(btext.contains("verdicts: approved_by=1"), "{btext}");
    assert!(
        !rust.join("src/components/ActionButton.tsx").exists(),
        "brief must not write code"
    );
}

#[test]
fn d5_changed_component_reports_stale_shot_and_a_new_passing_verdict_clears_it() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    let other = dir.path().join("other");
    write_file(
        &app.join("src/components/Button.tsx"),
        "export function ActionButton(): string {\n  return \"go\";\n}\n",
    );
    write_file(&other.join("README.md"), "# other\n");
    write_file(
        &app.join(".devbox/state/ui-gate/records.jsonl"),
        "{\"id\":\"rec1\",\"repo\":\"app\",\"pass\":true,\"judge\":{\"pass\":true},\"at\":\"2020-01-01T00:00:00.000Z\",\"file\":\"/tmp/fixture.png\"}\n",
    );
    let roots = [app.as_path(), other.as_path()];

    let shown = run_in(dir.path(), &roots, &["design", "show", "ActionButton"]);
    let stext = String::from_utf8_lossy(&shown.stdout);
    assert!(stext.contains("shot stale since"), "{stext}");
    assert!(stext.contains("app:src/components/Button.tsx"), "{stext}");

    let verdict = run_in(dir.path(), &roots, &["design", "verdict", "app"]);
    let vtext = String::from_utf8_lossy(&verdict.stdout);
    assert!(vtext.contains("evidence: records=1"), "{vtext}");
    assert!(vtext.contains("repo app: pass=1"), "{vtext}");
    assert!(vtext.contains("shot stale since"), "{vtext}");

    let stats = run_in(dir.path(), &roots, &["design", "stats"]);
    let s1 = String::from_utf8_lossy(&stats.stdout);
    assert!(
        s1.contains("surfaces: verified=0 stale=1 unknown=0"),
        "{s1}"
    );

    let verdicts = app.join(".devbox/state/ui-gate/verdicts.jsonl");
    std::fs::create_dir_all(verdicts.parent().unwrap()).unwrap();
    std::fs::write(
        &verdicts,
        "{\"id\":\"newpass\",\"label\":\"liked\",\"words\":\"good\",\"project\":\"app\",\"app\":\"app\",\"date\":\"2099-01-01\",\"at\":\"2099-01-01T00:00:00.000Z\",\"source\":\"/tmp/new.png\"}\n",
    )
    .unwrap();

    let fresh = run_in(dir.path(), &roots, &["design", "show", "ActionButton"]);
    let ftext = String::from_utf8_lossy(&fresh.stdout);
    assert!(
        ftext.contains("shot: pass newpass at 2099-01-01T00:00:00.000Z (fresh)"),
        "{ftext}"
    );
    assert!(!ftext.contains("shot stale since"), "{ftext}");

    let stats2 = run_in(dir.path(), &roots, &["design", "stats"]);
    let s2 = String::from_utf8_lossy(&stats2.stdout);
    assert!(
        s2.contains("surfaces: verified=1 stale=0 unknown=0"),
        "{s2}"
    );

    let verdict2 = run_in(dir.path(), &roots, &["design", "verdict", "app"]);
    let v2 = String::from_utf8_lossy(&verdict2.stdout);
    assert!(v2.contains("pass verdict newpass"), "{v2}");
    assert!(v2.contains("shot: fresh"), "{v2}");
}

#[test]
fn design_take_rejects_targets_outside_indexed_roots() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    let outside = dir.path().join("outside");
    write_file(
        &app.join("src/components/Button.tsx"),
        "export function ActionButton(): string {\n  return \"go\";\n}\n",
    );
    write_file(&outside.join("README.md"), "# outside\n");
    let roots = [app.as_path()];
    let out = run_in(
        dir.path(),
        &roots,
        &[
            "design",
            "take",
            "ActionButton",
            "--into",
            outside.to_str().unwrap(),
        ],
    );
    assert!(!out.status.success(), "outside target must be refused");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("indexed"), "{text}");
    assert!(
        !outside.join("src/components/ActionButton.tsx").exists(),
        "design_take wrote outside the indexed root"
    );
}

#[test]
fn rationale_parses_values_decisions_and_evidence_and_refreshes() {
    let dir = planted();
    let stats = run(dir.path(), &["design", "stats"]);
    assert!(
        stats.contains("rationale: values=2 decisions=2 evidence=1"),
        "{stats}"
    );

    let all = run(dir.path(), &["design", "rationale"]);
    assert!(all.contains("value Calm surface"), "{all}");
    assert!(all.contains("decision --beacon [semantic]"), "{all}");
    assert!(all.contains("verified by: contrast 14.55:1"), "{all}");
    assert!(all.contains("evidence WCAG 2.2 contrast"), "{all}");

    let filtered = run(
        dir.path(),
        &["design", "rationale", "glare", "--kind", "decision"],
    );
    assert!(
        filtered.contains("decision --canvas [perceptual]"),
        "{filtered}"
    );
    assert!(!filtered.contains("Calm surface"), "{filtered}");

    let values = run(dir.path(), &["design", "rationale", "--kind", "value"]);
    assert!(values.contains("value Show the reason"), "{values}");
    assert!(!values.contains("evidence WCAG"), "{values}");

    let design = dir.path().join("DESIGN.md");
    let text = std::fs::read_to_string(&design).unwrap();
    std::fs::write(&design, text.replace("Calm surface", "Quiet surface")).unwrap();
    let refreshed = run(dir.path(), &["design", "rationale", "Quiet"]);
    assert!(refreshed.contains("value Quiet surface"), "{refreshed}");

    std::fs::remove_file(&design).unwrap();
    let gone = run(dir.path(), &["design", "rationale", "Quiet"]);
    assert!(gone.contains("no rationale matches"), "{gone}");
}
