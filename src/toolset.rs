//! Which MCP tools a server offers (`brickyard mcp --tools`), and the instructions that go with them.
//! A client that loads every tool description into each session can ask for the few it uses.

/// Every tool is in exactly one group.
pub const GROUPS: &[(&str, &[&str])] = &[
    ("core", &["find", "show", "callers", "edit", "audit"]),
    (
        "read",
        &["text", "map", "dups", "same", "feature", "refresh"],
    ),
    (
        "write",
        &["add", "replace", "rename", "delete", "move", "take"],
    ),
    ("checks", &["rules", "context", "waive", "notify"]),
    (
        "references",
        &["references_find", "references_show", "references_list"],
    ),
    ("coordination", &["claim", "release", "claims", "ledger"]),
    (
        "campaigns",
        &[
            "campaign_plan",
            "campaign_apply",
            "campaign_status",
            "campaign_pause",
            "campaign_resume",
            "proof",
        ],
    ),
    (
        "triage",
        &[
            "bug_add",
            "bug_list",
            "bug_show",
            "bug_close",
            "correlate",
            "findings_import",
            "findings_list",
            "group_create",
            "group_add",
            "group_label",
            "group_show",
            "group_list",
            "tests_import",
            "test_result",
            "coverage_import",
            "history_refresh",
        ],
    ),
    (
        "design",
        &[
            "design_stats",
            "design_find",
            "design_show",
            "design_map",
            "design_dups",
            "design_same",
            "design_guard",
            "design_take",
            "design_verdict",
        ],
    ),
];

/// The tools one server offers.
#[derive(Clone, Debug)]
pub struct Toolset {
    /// `None` offers every tool.
    chosen: Option<Vec<&'static str>>,
}

impl Toolset {
    pub fn all() -> Self {
        Toolset { chosen: None }
    }

    pub fn has(&self, tool: &str) -> bool {
        self.chosen.as_ref().is_none_or(|c| c.contains(&tool))
    }
}

/// `all`, or group names separated by commas.
pub fn parse(spec: &str) -> Result<Toolset, String> {
    let mut chosen = Vec::new();
    let mut all = false;
    for name in spec.split(',').map(str::trim) {
        if name == "all" {
            all = true;
        } else if let Some((_, tools)) = GROUPS.iter().find(|(g, _)| *g == name) {
            chosen.extend_from_slice(tools);
        } else {
            let groups: Vec<&str> = GROUPS.iter().map(|(g, _)| *g).collect();
            return Err(format!(
                "unknown tool group {name:?}; valid: all, {} (several joined by commas)",
                groups.join(", ")
            ));
        }
    }
    Ok(Toolset {
        chosen: (!all).then_some(chosen),
    })
}

/// The server instructions, naming only tools that `has` says are offered.
pub fn instructions(has: impl Fn(&str) -> bool) -> String {
    let all = |names: &[&str]| names.iter().all(|n| has(n));
    let mut out = String::from(
        "brickyard: a database of the functions, methods and types in your repositories.",
    );
    let mut say = |sentence: &str| {
        out.push(' ');
        out.push_str(sentence);
    };
    if all(&["find", "show"]) {
        say(
            "Before writing a function, call find with what it should do plus the words its code probably uses; reuse a hit via show.",
        );
    }
    let reads: Vec<&str> = [
        (
            "show",
            "show <path> outlines a file and show takes several names at once",
        ),
        ("text", "text searches literals under the part around them"),
        (
            "callers",
            "callers lists who uses a name and which tests import a module",
        ),
    ]
    .into_iter()
    .filter_map(|(tool, clause)| has(tool).then_some(clause))
    .collect();
    if !reads.is_empty() {
        say(&format!(
            "Before grepping or reading a file in ranges: {}; inside a linked git worktree {} read the worktree.",
            reads.join(", "),
            if has("map") { "these and map" } else { "these" }
        ));
    }
    if has("references_find") {
        say(
            "Before building something new or choosing an approach, call references_find to see how public repos did it.",
        );
    }
    if all(&["rules", "audit", "context"]) {
        say("Before changing code call rules (the built-in code checks) and audit or context.");
    } else if has("audit") {
        say("Before changing code call audit (the built-in code checks).");
    }
    let writes: Vec<&str> = ["edit", "add", "replace", "rename", "delete", "move"]
        .into_iter()
        .filter(|t| has(t))
        .collect();
    if let Some((last, rest)) = writes.split_last() {
        let (names, they, answer) = if rest.is_empty() {
            (last.to_string(), "it refuses", "answers")
        } else {
            (
                format!("{} and {last}", rest.join(", ")),
                "they refuse",
                "answer",
            )
        };
        let unsafe_moves = if all(&["rename", "delete"]) {
            "syntax errors, duplicate-shaped parts and unsafe renames/deletes"
        } else {
            "syntax errors and duplicate-shaped parts"
        };
        say(&format!(
            "Change code through {names}, not hand edits (in a repo with more than one checkout pass `dir`, the absolute path of yours, or an absolute path): {they} {unsafe_moves}, and {answer} with changed parts, callers, tests, refreshed index and the check findings that remain."
        ));
    }
    if all(&["claim", "claims", "release", "ledger"]) {
        say("Use claim/claims/release before parallel work and ledger to see what others changed.");
    }
    if all(&["campaign_plan", "campaign_apply"]) {
        say(
            "Plan and apply one rename or clean-up across repos with campaign_plan/campaign_apply (per-tree rollback, proven/unproven labels).",
        );
    }
    if has("proof") {
        say("Prove a change with proof.");
    }
    if has("notify") {
        say("File only new high-impact findings with notify.");
    }
    if all(&["bug_add", "correlate", "findings_import"]) {
        say(
            "Record bugs with bug_add and investigate them with correlate; import another checker's findings with findings_import.",
        );
    }
    if all(&[
        "group_create",
        "group_label",
        "tests_import",
        "coverage_import",
        "history_refresh",
    ]) {
        say(
            "Group shared root causes with group_create/group_label, import failing tests, coverage and git history with tests_import/coverage_import/history_refresh.",
        );
    }
    if has("waive") {
        say("Waive a finding only with a recorded reason; invariants must be fixed.");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_tool_is_in_two_groups() {
        let mut names: Vec<&str> = GROUPS.iter().flat_map(|(_, t)| t.iter().copied()).collect();
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), total);
    }

    #[test]
    fn groups_add_up_and_all_wins() {
        let core = parse("core").unwrap();
        assert!(core.has("find") && !core.has("map"));
        let two = parse("core, read").unwrap();
        assert!(two.has("find") && two.has("map") && !two.has("add"));
        assert!(parse("core,all").unwrap().has("add"));
        let err = parse("core,nope").unwrap_err();
        assert!(
            err.contains("\"nope\"") && err.contains("core, read"),
            "{err}"
        );
        assert!(parse("").is_err());
    }
}
