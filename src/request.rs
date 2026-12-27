//! What a caller asks to have changed.

use serde::{Deserialize, Serialize};

/// One change request: `edit` (exact text swap), `add` (new file or insert source after a part),
/// `replace` (one whole part by address), `rename` (exact callers/imports), `delete` (no callers
/// unless receipt) or `move` (same tree). Optional `receipt` passes duplicate-shape/caller guards and
/// is recorded as a miss; `dry_run` validates and reports without writing.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Request {
    pub op: String,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub at: Option<String>,
    #[serde(default)]
    pub old: Option<String>,
    #[serde(default)]
    pub new: Option<String>,
    #[serde(default)]
    pub replace_all: bool,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default)]
    pub receipt: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
    /// The absolute path of the checkout the caller works in; needed when the repo has linked worktrees.
    #[serde(default)]
    pub dir: Option<String>,
}
