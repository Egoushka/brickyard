//! Per test file: did it already pass, what did it read, what did it cost, why would it run again. The repo's own
//! runner says so (it owns the rule it skips by) and imports the rows; they are kept with the facts.

use anyhow::{Context, Result, bail};
use rusqlite::params;
use serde::Deserialize;
use std::collections::BTreeMap;

use crate::store::Store;

#[derive(Deserialize)]
struct Report {
    results: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    #[serde(default)]
    repo: String,
    test: String,
    status: String,
    #[serde(default)]
    why: String,
    #[serde(default)]
    passed_at: Option<i64>,
    #[serde(default)]
    tests: Option<i64>,
    #[serde(default)]
    inputs: Vec<String>,
    #[serde(default)]
    cpu_s: Option<f64>,
    #[serde(default)]
    tree: String,
}

/// Whether a test report is rows of this kind and not a failure report.
pub(crate) fn is_report(input: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(input)
        .is_ok_and(|v| v.get("results").is_some_and(|r| r.is_array()))
}

/// Keeps the newest answer per test. What a row does not know (a pass, its inputs, the CPU) stays as it was known.
/// A row of a repo the store does not hold is refused: a fixture's rows are not facts.
pub(crate) fn import(store: &Store, repo: Option<&str>, input: &str) -> Result<String> {
    let report: Report = serde_json::from_str(input).context("a test results report")?;
    let mut refused: BTreeMap<String, usize> = BTreeMap::new();
    let mut kept = 0;
    store.in_one_commit(|| {
        for row in &report.results {
            let name = match row.repo.as_str() {
                "" => repo.unwrap_or_default(),
                named => named,
            };
            let alone = store.roots.len() == 1 && name.is_empty();
            let name = if alone { store.roots[0].name.as_str() } else { name };
            if !store.roots.iter().any(|root| root.name == name) {
                *refused.entry(name.to_string()).or_default() += 1;
                continue;
            }
            let inputs = row.inputs.join("\n");
            store.facts()?.execute(
                "INSERT INTO test_results(repo, test, status, why, passed_at, tests, inputs, cpu_s, tree, at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9, CAST(strftime('%s','now') AS INTEGER)*1000)
                 ON CONFLICT(repo, test) DO UPDATE SET status=excluded.status, why=excluded.why,
                   passed_at=COALESCE(excluded.passed_at, passed_at), tests=COALESCE(excluded.tests, tests),
                   inputs=CASE excluded.inputs WHEN '' THEN inputs ELSE excluded.inputs END,
                   cpu_s=COALESCE(excluded.cpu_s, cpu_s), tree=excluded.tree, at=excluded.at",
                params![
                    name, row.test, row.status, row.why, row.passed_at, row.tests, inputs, row.cpu_s, row.tree
                ],
            )?;
            kept += 1;
        }
        Ok(())
    })?;
    let mut said = format!("kept {kept} test result(s)\n");
    for (name, rows) in refused {
        said.push_str(&format!(
            "refused {rows} row(s): no repo {name:?} in this store\n"
        ));
    }
    Ok(said)
}

/// The one answer for a test, named by its path or file name. `reads` lists what its last pass read.
pub fn answer(store: &Store, test: &str, repo: Option<&str>, reads: bool) -> Result<String> {
    let mut query = store.facts()?.prepare(
        "SELECT repo, test, status, why, strftime('%Y-%m-%d %H:%MZ', passed_at/1000, 'unixepoch'), tests, inputs,
                cpu_s, substr(tree, 1, 9), strftime('%Y-%m-%d %H:%MZ', at/1000, 'unixepoch')
         FROM test_results
         WHERE (test = ?1 OR substr(test, -length(?1) - 1) = '/' || ?1) AND (?2 IS NULL OR repo = ?2)
         ORDER BY repo, test",
    )?;
    let mut rows = query.query(params![test, repo])?;
    let mut said = String::new();
    while let Some(row) = rows.next()? {
        let (repo, path, status, why): (String, String, String, String) =
            (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
        let verdict = match status.as_str() {
            "reusable" => status,
            _ => format!("runs again, {status}: {why}"),
        };
        let (tree, at): (String, String) = (row.get(8)?, row.get(9)?);
        said.push_str(&format!(
            "{repo}:{path}: {verdict} (judged {at} on commit {tree}, not checked since)\n"
        ));
        let inputs: String = row.get(6)?;
        match row.get::<_, Option<String>>(4)? {
            Some(passed) => {
                let tests: Option<i64> = row.get(5)?;
                let tests = tests.map_or("UNKNOWN".to_string(), |n| n.to_string());
                let paths = inputs.lines().count();
                said.push_str(&format!(
                    "  last recorded pass: {passed}, {tests} tests, read {paths} paths\n"
                ));
            }
            None => said.push_str("  last recorded pass: UNKNOWN\n"),
        }
        match row.get::<_, Option<f64>>(7)? {
            Some(cpu) => said.push_str(&format!("  CPU: {cpu:.0} s\n")),
            None => said.push_str("  CPU: UNKNOWN\n"),
        }
        if reads {
            for line in inputs.lines() {
                said.push_str(&format!("    {line}\n"));
            }
        }
    }
    if said.is_empty() {
        bail!(
            "no result of a test {test:?} is kept: import the runner's report first (tests import)"
        );
    }
    Ok(said)
}

#[cfg(test)]
mod tests;
