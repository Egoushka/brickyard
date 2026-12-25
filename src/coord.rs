//! Shared coordination: claims/leases on work scopes and an append-only ledger of changes,
//! refusals, waivers, claims and campaign events. Facts live in the store, not agent memory.

use crate::store::Store;
use anyhow::{Result, bail};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[derive(Debug, Clone, Serialize)]
pub struct Claim {
    pub scope: String,
    pub agent: String,
    pub reason: String,
    pub expires_at: i64,
}

/// Claim a capability, finding or canonical part before implementing it. An active claim by
/// another agent refuses; expired claims can be taken over.
pub fn claim(
    store: &Store,
    scope: &str,
    agent: &str,
    reason: &str,
    ttl_seconds: Option<i64>,
) -> Result<String> {
    let scope = scope.trim();
    let agent = agent.trim();
    if scope.is_empty() {
        bail!("claim needs a non-empty scope");
    }
    if agent.is_empty() {
        bail!("claim needs a non-empty agent");
    }
    if reason.trim().is_empty() {
        bail!("claim needs a non-empty reason");
    }
    let now = now_millis();
    let ttl = ttl_seconds.unwrap_or(3600).max(1);
    let expires_at = now.saturating_add(ttl.saturating_mul(1000));
    // One conditional upsert: SQLite's write lock makes the check and replace atomic across processes.
    let changed = store.conn.execute(
        "INSERT INTO codex_claims(scope, agent, reason, at, expires_at) VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(scope) DO UPDATE SET agent=excluded.agent, reason=excluded.reason,
           at=excluded.at, expires_at=excluded.expires_at
         WHERE codex_claims.expires_at <= ?4 OR codex_claims.agent = excluded.agent",
        params![scope, agent, reason.trim(), now, expires_at],
    )?;
    if changed == 0 {
        let existing: Option<(String, String, i64)> = store
            .conn
            .query_row(
                "SELECT agent, reason, expires_at FROM codex_claims WHERE scope=?1",
                [scope],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((holder, why, expires_at)) = existing {
            bail!("scope {scope:?} is claimed by {holder} for {expires_at}: {why}");
        }
        bail!("scope {scope:?} could not be claimed; retry");
    }
    record(
        store,
        "claim",
        "",
        "",
        scope,
        agent,
        &format!("expires_at={expires_at}: {}", reason.trim()),
    )?;
    Ok(format!(
        "claimed {scope} by {agent} until {expires_at}: {}\n",
        reason.trim()
    ))
}

pub fn release(store: &Store, scope: &str, agent: &str) -> Result<String> {
    let scope = scope.trim();
    let agent = agent.trim();
    if scope.is_empty() || agent.is_empty() {
        bail!("release needs a scope and an agent");
    }
    let holder: Option<String> = store
        .conn
        .query_row(
            "SELECT agent FROM codex_claims WHERE scope=?1",
            [scope],
            |r| r.get(0),
        )
        .optional()?;
    let Some(holder) = holder else {
        bail!("no claim on {scope:?}");
    };
    if holder != agent {
        bail!("scope {scope:?} is claimed by {holder}, not {agent}");
    }
    store
        .conn
        .execute("DELETE FROM codex_claims WHERE scope=?1", [scope])?;
    record(store, "release", "", "", scope, agent, "released")?;
    Ok(format!("released {scope} (was {agent})\n"))
}

pub fn claims(store: &Store) -> Result<String> {
    let now = now_millis();
    let mut st = store.conn.prepare(
        "SELECT scope, agent, reason, expires_at FROM codex_claims WHERE expires_at > ?1
         ORDER BY expires_at, scope",
    )?;
    let rows = st.query_map([now], |r| {
        Ok(Claim {
            scope: r.get(0)?,
            agent: r.get(1)?,
            reason: r.get(2)?,
            expires_at: r.get(3)?,
        })
    })?;
    let mut out = String::new();
    let mut n = 0usize;
    for row in rows {
        let c = row?;
        if n == 0 {
            out.push_str("claims:\n");
        }
        let _ = writeln!(
            out,
            "  {} by {} until {}: {}",
            c.scope, c.agent, c.expires_at, c.reason
        );
        n += 1;
    }
    if n == 0 {
        out.push_str("claims: none\n");
    }
    Ok(out)
}

pub fn record(
    store: &Store,
    kind: &str,
    repo: &str,
    path: &str,
    finding_id: &str,
    agent: &str,
    detail: &str,
) -> Result<()> {
    store.facts()?.execute(
        "INSERT INTO ledger(kind, repo, path, finding_id, agent, detail, at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            kind,
            repo,
            path,
            finding_id,
            agent,
            detail.replace('\n', " "),
            now_millis()
        ],
    )?;
    Ok(())
}

pub fn ledger(store: &Store, limit: Option<usize>) -> Result<String> {
    let n = match limit {
        Some(n) => n,
        None => crate::query::depth(store)?,
    };
    let mut st = store.facts()?.prepare(
        "SELECT at, kind, repo, path, finding_id, agent, detail FROM ledger ORDER BY id DESC LIMIT ?1",
    )?;
    let rows = st.query_map([n as i64], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
        ))
    })?;
    let mut out = String::new();
    let mut count = 0usize;
    for row in rows {
        let (at, kind, repo, path, finding, agent, detail) = row?;
        if count == 0 {
            out.push_str("ledger (newest first):\n");
        }
        let place = if path.is_empty() && repo.is_empty() {
            String::new()
        } else if repo.is_empty() {
            path
        } else if path.is_empty() {
            repo
        } else {
            format!("{repo}:{path}")
        };
        let _ = write!(out, "  {at} {kind}");
        if !place.is_empty() {
            let _ = write!(out, " {place}");
        }
        if !finding.is_empty() {
            let _ = write!(out, " [{finding}]");
        }
        if !agent.is_empty() {
            let _ = write!(out, " agent={agent}");
        }
        if !detail.is_empty() {
            let _ = write!(out, ": {detail}");
        }
        out.push('\n');
        count += 1;
    }
    if count == 0 {
        out.push_str("ledger: empty\n");
    }
    Ok(out)
}
