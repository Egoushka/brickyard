//! Executable codex: rules are deterministic checks over the store, findings carry stable IDs and
//! printed facts, and waivers are recorded with a reason. No model runs here.

use crate::graph::{self, Edge};
use crate::near;
use crate::parse;
use crate::query;
use crate::store::{Store, one_checkout};
use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Invariant,
    Policy,
    Preference,
    Fact,
}

impl Severity {
    pub fn parse(raw: &str) -> Option<Severity> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "invariant" => Some(Severity::Invariant),
            "policy" => Some(Severity::Policy),
            "preference" => Some(Severity::Preference),
            "fact" => Some(Severity::Fact),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Severity::Invariant => "invariant",
            Severity::Policy => "policy",
            Severity::Preference => "preference",
            Severity::Fact => "fact",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Rule {
    pub id: &'static str,
    pub version: u32,
    pub title: &'static str,
    pub severity: Severity,
    pub check: &'static str,
    pub fix: &'static str,
}

pub const RULES: &[Rule] = &[
    Rule {
        id: "validity.syntax",
        version: 1,
        title: "indexed code parses without syntax errors",
        severity: Severity::Invariant,
        check: "syntax_errors",
        fix: "fix the reported line or send a change request",
    },
    Rule {
        id: "reuse.duplicate-shape",
        version: 1,
        title: "same-shape parts exist more than once",
        severity: Severity::Preference,
        check: "shape_duplicates",
        fix: "reuse one copy (brickyard show), or waive the finding with the reason they differ",
    },
    Rule {
        id: "proof.untested-callers",
        version: 1,
        title: "called parts have no test reaching them",
        severity: Severity::Preference,
        check: "untested_callers",
        fix: "add or take a test reaching this part; or waive with a recorded reason",
    },
    Rule {
        id: "structure.import-cycle",
        version: 1,
        title: "files import each other in a cycle",
        severity: Severity::Policy,
        check: "import_cycles",
        fix: "break the cycle by moving shared code down or removing one import",
    },
    Rule {
        id: "structure.layer-direction",
        version: 1,
        title: "imports follow blueprint layers (lower layers do not import higher)",
        severity: Severity::Policy,
        check: "layer_direction",
        fix: "move the dependency down or update blueprint.toml layers",
    },
    Rule {
        id: "structure.boundary",
        version: 1,
        title: "imports stay inside blueprint boundaries",
        severity: Severity::Policy,
        check: "boundary",
        fix: "remove the forbidden import or update blueprint.toml boundaries",
    },
    Rule {
        id: "structure.entry-point",
        version: 1,
        title: "blueprint entry points exist and are roots",
        severity: Severity::Policy,
        check: "entry_points",
        fix: "create the declared entry point or update blueprint.toml entry_points",
    },
];

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub id: String,
    pub rule: &'static str,
    pub version: u32,
    pub severity: Severity,
    pub repo: String,
    pub path: String,
    pub place: String,
    pub message: String,
    pub facts: String,
    pub fix: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waived: Option<String>,
    #[serde(skip)]
    weight: usize,
}

impl Finding {
    #[allow(clippy::too_many_arguments)]
    fn new(
        rule: &Rule,
        key: &str,
        repo: &str,
        path: &str,
        place: String,
        message: String,
        facts: String,
        weight: usize,
    ) -> Finding {
        Finding {
            id: finding_id(rule.id, key),
            rule: rule.id,
            version: rule.version,
            severity: rule.severity,
            repo: repo.to_string(),
            path: path.to_string(),
            place,
            message,
            facts,
            fix: rule.fix,
            waived: None,
            weight,
        }
    }
}

pub(crate) fn finding_id(rule: &str, key: &str) -> String {
    let h = blake3::hash(format!("{rule}|{key}").as_bytes()).to_hex();
    h[..12].to_string()
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[derive(Debug, Clone, Default)]
pub struct Scope {
    repo: Option<String>,
    path: Option<String>,
    exact: bool,
}

impl Scope {
    pub fn parse(store: &Store, target: Option<&str>) -> Scope {
        let Some(t) = target.map(str::trim).filter(|s| !s.is_empty()) else {
            return Scope::default();
        };
        if let Some((head, tail)) = t.split_once(':')
            && store
                .roots
                .iter()
                .any(|r| !r.name.is_empty() && r.name == head)
        {
            let path = tail.trim_matches('/');
            return Scope {
                repo: Some(head.to_string()),
                path: (!path.is_empty()).then(|| path.to_string()),
                exact: false,
            };
        }
        if let Some(root) = store
            .roots
            .iter()
            .find(|r| !r.name.is_empty() && r.name == t)
        {
            return Scope {
                repo: Some(root.name.clone()),
                path: None,
                exact: false,
            };
        }
        let path = t.trim_matches('/');
        Scope {
            repo: None,
            path: (!path.is_empty()).then(|| path.to_string()),
            exact: false,
        }
    }

    pub fn file(repo: &str, path: &str) -> Scope {
        Scope {
            repo: (!repo.is_empty()).then(|| repo.to_string()),
            path: Some(path.to_string()),
            exact: true,
        }
    }

    pub fn in_repo(&self, repo: &str) -> bool {
        self.repo.as_ref().is_none_or(|r| r == repo)
    }

    pub fn matches(&self, repo: &str, path: &str) -> bool {
        if let Some(r) = &self.repo
            && r != repo
        {
            return false;
        }
        match &self.path {
            None => true,
            Some(p) if self.exact => path == p,
            Some(p) => path == p || path.starts_with(&format!("{p}/")),
        }
    }
}

pub(crate) fn display(repo: &str, path: &str) -> String {
    if repo.is_empty() {
        path.to_string()
    } else {
        format!("{repo}:{path}")
    }
}

fn describe_syntax(e: &parse::SyntaxError) -> String {
    if e.missing {
        return format!("missing '{}'", e.kind);
    }
    let text: String = e.text.chars().take(60).collect();
    if text.is_empty() {
        format!("unexpected {}", e.kind)
    } else {
        format!("unexpected {text:?}")
    }
}

fn active_waiver(store: &Store, id: &str, now: i64) -> Result<Option<String>> {
    Ok(store
        .facts()?
        .query_row(
            "SELECT reason FROM codex_waivers
             WHERE finding_id=?1 AND (expires_at IS NULL OR expires_at > ?2)",
            params![id, now],
            |r| r.get(0),
        )
        .optional()?)
}

/// Whether `rule` can produce a finding of `want` in any repo the scope can touch.
fn rule_may_fire(
    store: &Store,
    scope: &Scope,
    configs: &HashMap<String, EffectiveConfig>,
    rule: &Rule,
    want: Option<Severity>,
) -> bool {
    store.roots.iter().any(|root| {
        if let Some(r) = &scope.repo
            && r != &root.name
        {
            return false;
        }
        let cfg = configs.get(&root.name);
        if cfg.is_some_and(|c| c.disabled.contains(rule.id)) {
            return false;
        }
        match want {
            None => true,
            Some(sev) => {
                cfg.and_then(|c| c.severity.get(rule.id).copied())
                    .unwrap_or(rule.severity)
                    == sev
            }
        }
    })
}

/// Run the codex over a repo, path or the whole store. Findings are ordered by severity then by the
/// facts that justified them. Waived findings stay in the list with their reason.
pub fn audit(
    store: &Store,
    target: Option<&str>,
    severity: Option<Severity>,
) -> Result<Vec<Finding>> {
    let scope = Scope::parse(store, target);
    let configs = load_configs(store)?;
    let rules: Vec<&Rule> = RULES
        .iter()
        .filter(|r| rule_may_fire(store, &scope, &configs, r, severity))
        .collect();
    let need_edges = rules.iter().any(|r| {
        matches!(
            r.check,
            "untested_callers" | "import_cycles" | "layer_direction" | "boundary" | "entry_points"
        )
    });
    let mut edges_by_repo: BTreeMap<String, Vec<Edge>> = BTreeMap::new();
    if need_edges {
        for root in &store.roots {
            if let Some(r) = &scope.repo
                && r != &root.name
            {
                continue;
            }
            edges_by_repo.insert(root.name.clone(), graph::imports(store, &root.name)?);
        }
    }
    let mut findings = Vec::new();
    for rule in rules {
        let got = match rule.check {
            "syntax_errors" => check_syntax(store, &scope, rule)?,
            "shape_duplicates" => check_duplicates(store, &scope, rule)?,
            "untested_callers" => check_untested(store, &scope, rule, &edges_by_repo)?,
            "import_cycles" => check_cycles(&scope, rule, &edges_by_repo)?,
            "layer_direction" => check_layers(store, &scope, rule, &edges_by_repo)?,
            "boundary" => check_boundaries(store, &scope, rule, &edges_by_repo)?,
            "entry_points" => check_entry_points(store, &scope, rule, &edges_by_repo)?,
            other => return Err(anyhow!("unknown codex check {other}")),
        };
        findings.extend(got);
    }
    // Repo codex.toml may tighten rules or disable preference/fact rules, never invariants/policies.
    findings.retain(|f| {
        configs
            .get(&f.repo)
            .is_none_or(|c| !c.disabled.contains(f.rule))
    });
    for f in &mut findings {
        if let Some(cfg) = configs.get(&f.repo)
            && let Some(sev) = cfg.severity.get(f.rule)
        {
            f.severity = *sev;
        }
    }
    if let Some(sev) = severity {
        findings.retain(|f| f.severity == sev);
    }
    let now = now_millis();
    for f in &mut findings {
        if f.severity != Severity::Invariant {
            f.waived = active_waiver(store, &f.id, now)?;
        }
    }
    findings.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| b.weight.cmp(&a.weight))
            .then_with(|| a.rule.cmp(b.rule))
            .then_with(|| a.place.cmp(&b.place))
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(findings)
}

fn check_syntax(store: &Store, scope: &Scope, rule: &Rule) -> Result<Vec<Finding>> {
    let mut st = store.conn.prepare(
        "SELECT f.repo, f.path, s.line, s.col, s.kind, s.missing, s.text
         FROM syntax_errors s JOIN files f ON f.id = s.file_id
         ORDER BY f.repo, f.path, s.line, s.col",
    )?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            parse::SyntaxError {
                line: r.get::<_, i64>(2)? as usize,
                col: r.get::<_, i64>(3)? as usize,
                end_line: 0,
                end_col: 0,
                kind: r.get(4)?,
                missing: r.get::<_, i64>(5)? != 0,
                text: r.get(6)?,
            },
        ))
    })?;
    let mut by_file: BTreeMap<(String, String), Vec<parse::SyntaxError>> = BTreeMap::new();
    for row in rows {
        let (repo, path, e) = row?;
        by_file.entry((repo, path)).or_default().push(e);
    }
    let mut out = Vec::new();
    for ((repo, path), errs) in by_file {
        if !scope.matches(&repo, &path) {
            continue;
        }
        let first = &errs[0];
        let place = format!("{}:{}:{}", display(&repo, &path), first.line, first.col);
        let message = format!("syntax error: {}", describe_syntax(first));
        let facts = if errs.len() > 1 {
            format!(
                "{} syntax errors; first at {}:{}",
                errs.len(),
                first.line,
                first.col
            )
        } else {
            "1 syntax error".to_string()
        };
        let key = format!("{repo}|{path}|{}|{}", first.line, first.col);
        out.push(Finding::new(
            rule,
            &key,
            &repo,
            &path,
            place,
            message,
            facts,
            errs.len(),
        ));
    }
    Ok(out)
}

struct DupMember {
    repo: String,
    path: String,
    start_line: i64,
    end_line: i64,
    kind: String,
    qname: String,
    shape: String,
}

impl DupMember {
    fn same(&self, other: &DupMember) -> bool {
        self.repo == other.repo
            && self.path == other.path
            && self.start_line == other.start_line
            && self.qname == other.qname
    }

    fn place(&self) -> String {
        format!(
            "{}:{}-{}",
            display(&self.repo, &self.path),
            self.start_line,
            self.end_line
        )
    }
}

fn check_duplicates(store: &Store, scope: &Scope, rule: &Rule) -> Result<Vec<Finding>> {
    let mut st = store.conn.prepare(
        "SELECT p.shash, f.repo, f.path, p.start_line, p.end_line, p.kind, p.qname
         FROM parts p JOIN files f ON f.id = p.file_id
         WHERE p.shash IN (SELECT shash FROM parts GROUP BY shash HAVING count(*) > 1)
         ORDER BY p.shash, f.repo, f.path, p.start_line",
    )?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            DupMember {
                repo: r.get(1)?,
                path: r.get(2)?,
                start_line: r.get(3)?,
                end_line: r.get(4)?,
                kind: r.get(5)?,
                qname: r.get(6)?,
                shape: r.get(0)?,
            },
        ))
    })?;
    let mut groups: BTreeMap<String, Vec<DupMember>> = BTreeMap::new();
    for row in rows {
        let (shash, member) = row?;
        groups.entry(shash).or_default().push(member);
    }
    let mut out = Vec::new();
    for (shash, mut members) in groups {
        let mine = members
            .iter()
            .find(|m| scope.matches(&m.repo, &m.path))
            .map(|m| m.repo.clone());
        one_checkout(&mut members, mine.as_deref(), |m| {
            [&m.repo, &m.path, &m.qname, &m.shape]
        });
        if members.len() < 2 {
            continue;
        }
        let Some(anchor) = members
            .iter()
            .find(|m| scope.matches(&m.repo, &m.path))
            .or_else(|| scope.matches("", "").then(|| members.first()).flatten())
        else {
            continue;
        };
        if !members.iter().any(|m| scope.matches(&m.repo, &m.path)) {
            continue;
        }
        let other = members
            .iter()
            .find(|m| !m.same(anchor))
            .map(DupMember::place);
        let facts = match other {
            Some(o) => format!(
                "{} parts share shape; e.g. {o}; brickyard dups",
                members.len()
            ),
            None => format!("{} parts share shape", members.len()),
        };
        let message = format!(
            "{} {} has the same shape as {} other part(s)",
            anchor.kind,
            anchor.qname,
            members.len().saturating_sub(1)
        );
        let place = anchor.place();
        out.push(Finding::new(
            rule,
            &shash,
            &anchor.repo,
            &anchor.path,
            place,
            message,
            facts,
            members.len(),
        ));
    }
    Ok(out)
}

struct PartMeta {
    path: String,
    name: String,
    qname: String,
    kind: String,
    start_line: i64,
    end_line: i64,
}

fn check_untested(
    store: &Store,
    scope: &Scope,
    rule: &Rule,
    edges_by_repo: &BTreeMap<String, Vec<Edge>>,
) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for repo in edges_by_repo.keys() {
        let mut meta: HashMap<String, PartMeta> = HashMap::new();
        let mut st = store.conn.prepare(
            "SELECT f.path, p.name, p.qname, p.kind, p.start_line, p.end_line
             FROM parts p JOIN files f ON f.id = p.file_id
             WHERE f.repo = ?1 ORDER BY f.path, p.start_line",
        )?;
        let rows = st.query_map([repo], |r| {
            let path: String = r.get(0)?;
            let qname: String = r.get(2)?;
            Ok((
                format!("{path}::{qname}"),
                PartMeta {
                    path,
                    name: r.get(1)?,
                    qname,
                    kind: r.get(3)?,
                    start_line: r.get(4)?,
                    end_line: r.get(5)?,
                },
            ))
        })?;
        for row in rows {
            let (id, m) = row?;
            meta.entry(id).or_insert(m);
        }
        let mut tested: HashSet<String> = HashSet::new();
        let mut callers: HashMap<String, (usize, usize)> = HashMap::new();
        graph::each_call(store, repo, |kind, _, to, how| {
            if kind == "tests" {
                if !tested.contains(to) {
                    tested.insert(to.to_string());
                }
                return;
            }
            if !callers.contains_key(to) {
                callers.insert(to.to_string(), (0, 0));
            }
            if let Some(count) = callers.get_mut(to) {
                if how == "exact" {
                    count.0 += 1;
                } else {
                    count.1 += 1;
                }
            }
        })?;
        for (id, (exact, by_name)) in callers {
            if tested.contains(&id) {
                continue;
            }
            let Some(m) = meta.get(&id) else { continue };
            if graph::is_test(&m.path, &m.name, &m.qname) || !scope.matches(repo, &m.path) {
                continue;
            }
            let place = format!("{}:{}-{}", display(repo, &m.path), m.start_line, m.end_line);
            let facts = format!(
                "{} caller(s) ({exact} exact, {by_name} by-name); 0 test edges",
                exact + by_name
            );
            let message = format!("{} {} is called but no test reaches it", m.kind, m.qname);
            let key = format!("{repo}|{}|{}|{}", m.path, m.qname, m.kind);
            out.push(Finding::new(
                rule,
                &key,
                repo,
                &m.path,
                place,
                message,
                facts,
                exact + by_name,
            ));
        }
    }
    Ok(out)
}

fn check_cycles(
    scope: &Scope,
    rule: &Rule,
    edges_by_repo: &BTreeMap<String, Vec<Edge>>,
) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for (repo, edges) in edges_by_repo {
        let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for e in edges.iter().filter(|e| e.kind == "imports") {
            adj.entry(e.from.clone()).or_default().insert(e.to.clone());
            adj.entry(e.to.clone()).or_default();
        }
        if adj.is_empty() {
            continue;
        }
        let mut visited: HashSet<String> = HashSet::new();
        let mut order: Vec<String> = Vec::new();
        for start in adj.keys() {
            if visited.contains(start) {
                continue;
            }
            let mut stack: Vec<(String, usize)> = vec![(start.clone(), 0)];
            visited.insert(start.clone());
            while let Some((u, idx)) = stack.pop() {
                let neighbors: Vec<String> = adj.get(&u).into_iter().flatten().cloned().collect();
                if idx < neighbors.len() {
                    stack.push((u, idx + 1));
                    let v = neighbors[idx].clone();
                    if visited.insert(v.clone()) {
                        stack.push((v, 0));
                    }
                } else {
                    order.push(u);
                }
            }
        }
        let mut radj: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (u, vs) in &adj {
            for v in vs {
                radj.entry(v.clone()).or_default().push(u.clone());
            }
        }
        let mut assigned: HashSet<String> = HashSet::new();
        let mut comps: Vec<Vec<String>> = Vec::new();
        for start in order.into_iter().rev() {
            if !assigned.insert(start.clone()) {
                continue;
            }
            let mut comp = Vec::new();
            let mut stack = vec![start];
            while let Some(u) = stack.pop() {
                comp.push(u.clone());
                if let Some(ins) = radj.get(&u) {
                    for v in ins {
                        if assigned.insert(v.clone()) {
                            stack.push(v.clone());
                        }
                    }
                }
            }
            comp.sort();
            comps.push(comp);
        }
        for comp in comps {
            let cyclic = comp.len() > 1
                || (comp.len() == 1 && adj.get(&comp[0]).is_some_and(|vs| vs.contains(&comp[0])));
            if !cyclic {
                continue;
            }
            let Some(anchor) = comp
                .iter()
                .find(|p| scope.matches(repo, p))
                .or_else(|| scope.matches("", "").then(|| comp.first()).flatten())
            else {
                continue;
            };
            if !comp.iter().any(|p| scope.matches(repo, p)) {
                continue;
            }
            let key = format!("{repo}|{}", comp.join("|"));
            let facts = comp.join(" <-> ");
            let message = format!("{} files import each other in a cycle", comp.len());
            out.push(Finding::new(
                rule,
                &key,
                repo,
                anchor,
                display(repo, anchor),
                message,
                facts,
                comp.len(),
            ));
        }
    }
    Ok(out)
}

#[derive(Deserialize, Default)]
struct BoundariesDoc {
    #[serde(default)]
    forbid: Vec<String>,
}

#[derive(Deserialize, Default)]
struct BlueprintDoc {
    #[serde(default)]
    layers: BTreeMap<String, u32>,
    #[serde(default)]
    boundaries: BoundariesDoc,
    #[serde(default)]
    entry_points: Vec<String>,
}

#[derive(Deserialize, Default)]
struct CodexDoc {
    #[serde(default)]
    rules: RulesDoc,
}

#[derive(Deserialize, Default)]
struct RulesDoc {
    #[serde(default)]
    disable: Vec<String>,
    #[serde(default)]
    severity: BTreeMap<String, String>,
}

struct EffectiveConfig {
    disabled: HashSet<&'static str>,
    severity: HashMap<&'static str, Severity>,
}

fn root_path_for(store: &Store, repo: &str) -> Option<std::path::PathBuf> {
    if let Some(root) = store.roots.iter().find(|r| r.name == repo) {
        return Some(root.path.clone());
    }
    if repo.is_empty() {
        return store.roots.first().map(|r| r.path.clone());
    }
    None
}

fn rule_by_id(id: &str) -> Option<&'static Rule> {
    RULES.iter().find(|r| r.id == id)
}

fn load_configs(store: &Store) -> Result<HashMap<String, EffectiveConfig>> {
    let mut out = HashMap::new();
    for root in &store.roots {
        let path = root.path.join("codex.toml");
        if !path.is_file() {
            continue;
        }
        let text =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let doc: CodexDoc =
            toml::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        let mut disabled = HashSet::new();
        for id in &doc.rules.disable {
            let rule = rule_by_id(id.trim())
                .ok_or_else(|| anyhow!("{}: unknown rule {id:?}", path.display()))?;
            if matches!(rule.severity, Severity::Invariant | Severity::Policy) {
                bail!(
                    "{}: {} rule {} cannot be disabled; fix findings or waive a policy finding with a reason",
                    path.display(),
                    rule.severity.name(),
                    rule.id
                );
            }
            disabled.insert(rule.id);
        }
        let mut severity = HashMap::new();
        for (id, raw) in &doc.rules.severity {
            let rule = rule_by_id(id.trim())
                .ok_or_else(|| anyhow!("{}: unknown rule {id:?}", path.display()))?;
            let sev = Severity::parse(raw).ok_or_else(|| {
                anyhow!(
                    "{}: unknown severity {raw:?} for {}",
                    path.display(),
                    rule.id
                )
            })?;
            if sev > rule.severity {
                bail!(
                    "{}: cannot weaken {} from {} to {}",
                    path.display(),
                    rule.id,
                    rule.severity.name(),
                    sev.name()
                );
            }
            severity.insert(rule.id, sev);
        }
        out.insert(root.name.clone(), EffectiveConfig { disabled, severity });
    }
    Ok(out)
}

fn blueprint_for(store: &Store, repo: &str) -> Result<Option<BlueprintDoc>> {
    let Some(root) = root_path_for(store, repo) else {
        return Ok(None);
    };
    let path = root.join("blueprint.toml");
    if !path.is_file() {
        return Ok(None);
    }
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let doc: BlueprintDoc =
        toml::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
    Ok(Some(doc))
}

fn layer_of(layers: &BTreeMap<String, u32>, path: &str) -> Option<u32> {
    layers
        .iter()
        .filter(|(prefix, _)| {
            let prefix = prefix.trim_matches('/');
            prefix.is_empty() || path == prefix || path.starts_with(&format!("{prefix}/"))
        })
        .max_by_key(|(prefix, _)| prefix.len())
        .map(|(_, rank)| *rank)
}

fn in_prefix(path: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_matches('/');
    prefix.is_empty() || path == prefix || path.starts_with(&format!("{prefix}/"))
}

fn check_layers(
    store: &Store,
    scope: &Scope,
    rule: &Rule,
    edges_by_repo: &BTreeMap<String, Vec<Edge>>,
) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for (repo, edges) in edges_by_repo {
        let Some(bp) = blueprint_for(store, repo)? else {
            continue;
        };
        if bp.layers.is_empty() {
            continue;
        }
        for e in edges.iter().filter(|e| e.kind == "imports") {
            if !scope.matches(repo, &e.from) {
                continue;
            }
            let (Some(from_rank), Some(to_rank)) =
                (layer_of(&bp.layers, &e.from), layer_of(&bp.layers, &e.to))
            else {
                continue;
            };
            if from_rank >= to_rank {
                continue;
            }
            let key = format!("{repo}|{}|{}", e.from, e.to);
            let place = format!("{} -> {}", display(repo, &e.from), display(repo, &e.to));
            let facts = format!("layer {from_rank} imports layer {to_rank}");
            let message = "import goes from a lower layer to a higher layer".to_string();
            out.push(Finding::new(
                rule, &key, repo, &e.from, place, message, facts, 1,
            ));
        }
    }
    Ok(out)
}

fn check_boundaries(
    store: &Store,
    scope: &Scope,
    rule: &Rule,
    edges_by_repo: &BTreeMap<String, Vec<Edge>>,
) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for (repo, edges) in edges_by_repo {
        let Some(bp) = blueprint_for(store, repo)? else {
            continue;
        };
        let mut forbid = Vec::new();
        for raw in &bp.boundaries.forbid {
            let Some((from, to)) = raw.split_once("->") else {
                bail!("blueprint.toml boundary {raw:?} must look like \"src/a -> src/b\"");
            };
            let from = from.trim();
            let to = to.trim();
            if from.is_empty() || to.is_empty() {
                bail!("blueprint.toml boundary {raw:?} needs both sides");
            }
            forbid.push((from.to_string(), to.to_string()));
        }
        for e in edges.iter().filter(|e| e.kind == "imports") {
            if !scope.matches(repo, &e.from) {
                continue;
            }
            for (from, to) in &forbid {
                if !in_prefix(&e.from, from) || !in_prefix(&e.to, to) {
                    continue;
                }
                let key = format!("{repo}|{}|{}|{from}|{to}", e.from, e.to);
                let place = format!("{} -> {}", display(repo, &e.from), display(repo, &e.to));
                let message = format!("import crosses forbidden boundary {from} -> {to}");
                let facts = format!("{} imports {} (forbidden {from} -> {to})", e.from, e.to);
                out.push(Finding::new(
                    rule, &key, repo, &e.from, place, message, facts, 1,
                ));
            }
        }
    }
    Ok(out)
}

fn check_entry_points(
    store: &Store,
    scope: &Scope,
    rule: &Rule,
    edges_by_repo: &BTreeMap<String, Vec<Edge>>,
) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for (repo, edges) in edges_by_repo {
        let Some(bp) = blueprint_for(store, repo)? else {
            continue;
        };
        for raw in &bp.entry_points {
            let entry = raw.trim().trim_matches('/').replace('\\', "/");
            if entry.is_empty() || !scope.matches(repo, &entry) {
                continue;
            }
            let exists: i64 = store.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM files WHERE repo=?1 AND path=?2)",
                params![repo, entry],
                |r| r.get(0),
            )?;
            let place = display(repo, &entry);
            if exists == 0 {
                let key = format!("{repo}|{entry}|missing");
                out.push(Finding::new(
                    rule,
                    &key,
                    repo,
                    &entry,
                    place,
                    "declared entry point is not indexed".to_string(),
                    "blueprint.toml entry_points lists this path".to_string(),
                    1,
                ));
                continue;
            }
            let importers: Vec<String> = edges
                .iter()
                .filter(|e| e.kind == "imports" && e.to == entry && e.from != entry)
                .map(|e| e.from.clone())
                .collect();
            if !importers.is_empty() {
                let key = format!("{repo}|{entry}|imported");
                let facts = format!("imported by {}", importers.join(", "));
                out.push(Finding::new(
                    rule,
                    &key,
                    repo,
                    &entry,
                    place,
                    "declared entry point is imported by other files".to_string(),
                    facts,
                    1,
                ));
            }
        }
    }
    Ok(out)
}

fn finding_line(f: &Finding) -> String {
    let mut line = format!(
        "{} [{}] {}@v{} {}: {}",
        f.id,
        f.severity.name(),
        f.rule,
        f.version,
        f.place,
        f.message
    );
    if !f.facts.is_empty() {
        let _ = write!(line, " — {}", f.facts);
    }
    if let Some(reason) = &f.waived {
        let _ = write!(line, " (waived: {reason})");
    } else {
        let _ = write!(line, " | next: {}", f.fix);
    }
    line
}

/// The totals and one page of the findings, in the order they were given.
pub fn render_audit(findings: &[Finding], page: usize) -> String {
    if findings.is_empty() {
        return "audit: no findings\n".to_string();
    }
    let count = |sev: Severity| findings.iter().filter(|f| f.severity == sev).count();
    let open = findings.iter().filter(|f| f.waived.is_none()).count();
    let waived = findings.len() - open;
    let summary = format!(
        "audit: {} finding(s) ({} open, {} waived): invariant {}, policy {}, preference {}, fact {}\n",
        findings.len(),
        open,
        waived,
        count(Severity::Invariant),
        count(Severity::Policy),
        count(Severity::Preference),
        count(Severity::Fact)
    );
    let lines = findings
        .iter()
        .map(|f| format!("  {}", finding_line(f)))
        .collect();
    let all = crate::budget::Block {
        head: String::new(),
        lines,
    };
    crate::budget::paged(&summary, &[all], page)
}

pub fn rules_text(store: &Store) -> String {
    let mut out = format!("rules ({}):\n", RULES.len());
    for r in RULES {
        let _ = writeln!(
            out,
            "  {} [{}] v{} check={}: {} — next: {}",
            r.id,
            r.severity.name(),
            r.version,
            r.check,
            r.title,
            r.fix
        );
    }
    out.push_str(&crate::testsmells::rules_text(&crate::testsmells::smells(
        store,
    )));
    out
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parse_until(raw: &str) -> Result<i64> {
    let raw = raw.trim();
    if let Ok(n) = raw.parse::<i64>() {
        return Ok(if n.abs() < 100_000_000_000 {
            n.saturating_mul(1000)
        } else {
            n
        });
    }
    let parts: Vec<&str> = raw.split('-').collect();
    if parts.len() != 3 {
        bail!("until must be YYYY-MM-DD or epoch seconds/ms");
    }
    let y: i64 = parts[0]
        .parse()
        .map_err(|_| anyhow!("invalid year in {raw:?}"))?;
    let m: i64 = parts[1]
        .parse()
        .map_err(|_| anyhow!("invalid month in {raw:?}"))?;
    let d: i64 = parts[2]
        .parse()
        .map_err(|_| anyhow!("invalid day in {raw:?}"))?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        bail!("invalid date {raw:?}");
    }
    let days = days_from_civil(y, m, d);
    Ok(days * 86_400_000 + 86_400_000 - 1)
}

/// What a waiver is recorded against.
struct Waived<'a> {
    id: &'a str,
    rule: &'a str,
    severity: Severity,
    repo: &'a str,
    path: &'a str,
    place: &'a str,
}

/// The rule, repo and path of a finding `check` kept.
fn checked(store: &Store, id: &str) -> Result<Option<[String; 3]>> {
    Ok(store
        .facts()?
        .query_row(
            "SELECT rule, repo, path FROM check_findings WHERE id=?1",
            [id],
            |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?]),
        )
        .optional()?)
}

/// Record a waiver for an existing finding. A waiver needs a reason and is visible in audit.
pub fn waive(store: &Store, finding: &str, reason: &str) -> Result<String> {
    waive_until(store, finding, reason, None)
}

/// Waive a finding, optionally until a date (`YYYY-MM-DD`) or epoch seconds/ms.
pub fn waive_until(
    store: &Store,
    finding: &str,
    reason: &str,
    until: Option<&str>,
) -> Result<String> {
    let reason = reason.trim();
    if reason.is_empty() {
        bail!("waive needs a non-empty reason");
    }
    let now = now_millis();
    let expires_at = match until {
        Some(raw) => {
            let ms = parse_until(raw)?;
            if ms <= now {
                bail!("until {raw:?} is not in the future");
            }
            Some(ms)
        }
        None => None,
    };
    let all = audit(store, None, None)?;
    let said;
    let target = match all.iter().find(|f| f.id == finding) {
        Some(f) => Waived {
            id: &f.id,
            rule: f.rule,
            severity: f.severity,
            repo: &f.repo,
            path: &f.path,
            place: &f.place,
        },
        // One `check` said, which is about a diff and so in no audit.
        None => {
            said = checked(store, finding)?
                .ok_or_else(|| anyhow!("no finding {finding}; run brickyard audit"))?;
            Waived {
                id: finding,
                rule: &said[0],
                severity: Severity::Preference,
                repo: &said[1],
                path: &said[2],
                place: &said[2],
            }
        }
    };
    if target.severity == Severity::Invariant {
        bail!(
            "invariant finding {} ({}) cannot be waived; fix it",
            target.id,
            target.rule
        );
    }
    store.facts()?.execute(
        "INSERT INTO codex_waivers(finding_id, rule_id, reason, scope, at, expires_at)
         VALUES(?1,?2,?3,?4,?5,?6)
         ON CONFLICT(finding_id) DO UPDATE SET
           rule_id=excluded.rule_id, reason=excluded.reason, scope=excluded.scope,
           at=excluded.at, expires_at=excluded.expires_at",
        params![
            target.id,
            target.rule,
            reason,
            target.place,
            now,
            expires_at
        ],
    )?;
    crate::coord::record(
        store,
        "waiver",
        target.repo,
        target.path,
        target.id,
        "",
        reason,
    )?;
    let until_line = match expires_at {
        Some(ms) => format!(" until {ms}"),
        None => String::new(),
    };
    Ok(format!(
        "waived {} ({}, {} {}): {}{until_line}\n",
        target.id,
        target.severity.name(),
        target.rule,
        target.place,
        reason
    ))
}

/// File one board item for each new high-impact (invariant or policy) open finding. Findings already
/// filed stay in `notified_findings`, so a scheduled run never duplicates a board item.
pub fn notify(store: &Store, target: Option<&str>, dry_run: bool) -> Result<String> {
    let command = std::env::var("BRICKYARD_BOARD_CMD")
        .ok()
        .filter(|c| !c.trim().is_empty());
    if !dry_run && command.is_none() {
        bail!(
            "notify files findings with a command of yours, and none is set. Set BRICKYARD_BOARD_CMD to a shell command that files one item: it gets BRICKYARD_FINDING_ID, BRICKYARD_FINDING_TITLE and BRICKYARD_FINDING_BODY, and the first line it prints is kept as the item's id. `brickyard notify --dry-run` lists what would be filed."
        );
    }
    let findings = audit(store, target, None)?;
    let mut out = String::new();
    let mut filed = 0usize;
    for f in findings {
        if f.severity > Severity::Policy || f.waived.is_some() {
            continue;
        }
        let seen: i64 = store.facts()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM notified_findings WHERE finding_id=?1)",
            [&f.id],
            |r| r.get(0),
        )?;
        if seen != 0 {
            continue;
        }
        let line = finding_line(&f);
        if dry_run {
            if filed == 0 {
                out.push_str("notify dry run: would file\n");
            }
            let _ = writeln!(out, "  {} {}", f.id, line);
            filed += 1;
            continue;
        }
        // Reserve atomically before running the board command so concurrent notify runs file once.
        let reserved = store.facts()?.execute(
            "INSERT OR IGNORE INTO notified_findings(finding_id, at) VALUES(?1,?2)",
            params![f.id, now_millis()],
        )?;
        if reserved == 0 {
            continue;
        }
        // A dry run stopped above; only a run with a command gets here.
        let command = command.as_deref().unwrap_or_default();
        let title = format!(
            "brickyard {} {}: {} at {}",
            f.severity.name(),
            f.rule,
            f.message,
            f.place
        );
        let body = format!("{line}\nnext: {}", f.fix);
        let run = match std::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .env("BRICKYARD_FINDING_ID", &f.id)
            .env("BRICKYARD_FINDING_TITLE", &title)
            .env("BRICKYARD_FINDING_BODY", &body)
            .output()
        {
            Ok(run) => run,
            Err(e) => {
                store
                    .facts()?
                    .execute("DELETE FROM notified_findings WHERE finding_id=?1", [&f.id])?;
                return Err(e).with_context(|| format!("run board command {command:?}"));
            }
        };
        if !run.status.success() {
            store
                .facts()?
                .execute("DELETE FROM notified_findings WHERE finding_id=?1", [&f.id])?;
            let err = String::from_utf8_lossy(&run.stderr);
            bail!(
                "board command failed for {}: {}",
                f.id,
                err.trim().chars().take(200).collect::<String>()
            );
        }
        let board_id = String::from_utf8_lossy(&run.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        crate::coord::record(store, "board", &f.repo, &f.path, &f.id, "", &board_id)?;
        if filed == 0 {
            out.push_str("notify: filed\n");
        }
        let _ = writeln!(out, "  {} -> {board_id}", f.id);
        filed += 1;
    }
    if out.is_empty() {
        out.push_str("notify: 0 new high-impact findings\n");
    }
    Ok(out)
}

fn is_known_path(store: &Store, target: &str) -> bool {
    store
        .conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM files WHERE path=?1 OR path LIKE ?1 || '/%')",
            [target.trim_matches('/')],
            |r| r.get::<_, i64>(0),
        )
        .is_ok_and(|n| n != 0)
}

/// Which open findings a context pack carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FindingsFrom {
    /// Files under the path target.
    Scope,
    /// Files the task matched.
    Matched,
    /// No matched file has any, so the top open ones of the store.
    Top,
    /// A task in plain words: the findings of the store are not gathered for it.
    Skipped,
}

/// Small task/path pack: matching parts, relevant or top open findings.
pub struct ContextPack {
    pub target: String,
    /// The target reads as a path rather than a task.
    pub is_path: bool,
    pub parts: Vec<query::Hit>,
    pub findings: Vec<Finding>,
    pub findings_from: FindingsFrom,
    pub open_total: usize,
    /// First open finding of the store, relevant or not.
    top: Option<Finding>,
    /// The parts of a task in plain words, with their callers.
    near: Vec<near::Near>,
}

impl ContextPack {
    pub fn json(&self) -> serde_json::Value {
        let rules: Vec<_> = RULES
            .iter()
            .map(|r| serde_json::json!({"id": r.id, "severity": r.severity}))
            .collect();
        serde_json::json!({
            "target": self.target,
            "kind": if self.is_path { "path" } else { "task" },
            "rules": rules,
            "parts": query::ranked(&self.parts),
            "findings_from": self.findings_from,
            "findings": self.findings,
            "open_total": (self.findings_from != FindingsFrom::Skipped).then_some(self.open_total),
        })
    }
}

pub fn context_pack(store: &Store, target: &str) -> Result<ContextPack> {
    let target = target.trim();
    if target.is_empty() {
        bail!("context needs a task or path");
    }
    // Words with spaces are a path only when the index has that path: a task may quote a slash or a colon.
    let is_path = (!target.contains(char::is_whitespace) && target.contains(['/', ':']))
        || store
            .roots
            .iter()
            .any(|r| !r.name.is_empty() && r.name == target)
        || is_known_path(store, target);
    // Neither a path nor the name of a part: words about something to be written.
    if !is_path && query::parts_at(store, target)?.is_empty() {
        let near = near::near(
            store,
            &near::Ask {
                task: Some(target.to_string()),
                ..Default::default()
            },
        )?;
        return Ok(ContextPack {
            target: target.to_string(),
            is_path,
            parts: near.iter().map(|n| n.hit.clone()).collect(),
            findings: Vec::new(),
            findings_from: FindingsFrom::Skipped,
            open_total: 0,
            top: None,
            near,
        });
    }
    let mut open = audit(store, None, None)?;
    open.retain(|f| f.waived.is_none());
    let open_total = open.len();
    let top = open.first().cloned();
    let (parts, findings, findings_from) = if is_path {
        let scope = Scope::parse(store, Some(target));
        open.retain(|f| scope.matches(&f.repo, &f.path));
        (Vec::new(), open, FindingsFrom::Scope)
    } else {
        let hits = query::find(store, target, &query::FindOpts::default())?;
        let on_match = |f: &Finding| hits.iter().any(|h| h.repo == f.repo && h.path == f.path);
        if open.iter().any(on_match) {
            open.retain(on_match);
            (hits, open, FindingsFrom::Matched)
        } else {
            open.truncate(hits.len().max(1));
            (hits, open, FindingsFrom::Top)
        }
    };
    Ok(ContextPack {
        target: target.to_string(),
        is_path,
        parts,
        findings,
        findings_from,
        open_total,
        top,
        near: Vec::new(),
    })
}

/// The pack as text, ending in one next step.
pub fn context(store: &Store, target: &str) -> Result<String> {
    let pack = context_pack(store, target)?;
    if pack.findings_from == FindingsFrom::Skipped {
        return Ok(near::lines(&pack.target, &pack.near));
    }
    let (target, shown, open) = (&pack.target, &pack.findings, pack.open_total);
    let mut out = String::new();
    let rules = RULES
        .iter()
        .map(|r| format!("{} [{}]", r.id, r.severity.name()))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(out, "codex rules: {} — {rules}", RULES.len());
    if pack.is_path {
        let _ = writeln!(
            out,
            "context: path {target}; {} open finding(s) in scope, {open} open total",
            shown.len(),
        );
    } else if pack.parts.is_empty() {
        let _ = writeln!(out, "context: task {target:?}; no part matches");
    } else {
        let files: HashSet<(&str, &str)> = pack
            .parts
            .iter()
            .map(|h| (h.repo.as_str(), h.path.as_str()))
            .collect();
        let _ = writeln!(
            out,
            "context: task {target:?}; {} part(s) in {} file(s)",
            pack.parts.len(),
            files.len()
        );
        for h in &pack.parts {
            let _ = writeln!(out, "  {}", h.line());
        }
    }
    match pack.findings_from {
        FindingsFrom::Top if !shown.is_empty() => {
            let _ = writeln!(
                out,
                "top open findings ({} of {open} open; none matched the task files):",
                shown.len(),
            );
        }
        FindingsFrom::Matched => {
            let _ = writeln!(
                out,
                "open findings on matched files ({} of {open} open):",
                shown.len(),
            );
        }
        _ => {}
    }
    for f in shown {
        let _ = writeln!(out, "  {}", finding_line(f));
    }
    let scopes: Vec<Scope> = if pack.is_path {
        vec![Scope::parse(store, Some(target))]
    } else {
        pack.parts
            .iter()
            .map(|h| Scope::file(&h.repo, &h.path))
            .collect()
    };
    out.push_str(&crate::testsmells::context_text(store, &scopes)?);
    if let Some(first) = shown.first() {
        let _ = writeln!(
            out,
            "next: fix it or record a waiver: brickyard waive {} --reason \"...\"",
            first.id
        );
    } else if let Some(first) = &pack.top {
        let _ = writeln!(
            out,
            "next: brickyard audit (top open: {} {})",
            first.id, first.rule
        );
    } else {
        let _ = writeln!(out, "no open findings");
    }
    Ok(out)
}

/// Open findings for one file, used to append inline facts to `show` and `change`.
pub fn open_for_path(store: &Store, repo: &str, path: &str) -> Result<Vec<Finding>> {
    let target = display(repo, path);
    let scope = Scope::file(repo, path);
    let findings = audit(store, Some(&target), None)?;
    Ok(findings
        .into_iter()
        .filter(|f| f.waived.is_none() && scope.matches(&f.repo, &f.path))
        .collect())
}

pub fn append_findings(out: &mut String, findings: &[Finding], label: &str) {
    if findings.is_empty() {
        return;
    }
    let _ = writeln!(out, "  {label} ({}):", findings.len());
    for f in findings {
        let _ = writeln!(out, "    {}", finding_line(f));
    }
}
