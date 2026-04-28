//! Best-effort identification of the actor behind a process.
//!
//! Per ARCHITECTURE.md non-negotiable #11: process attribution is best-effort,
//! never load-bearing. Treat `Unknown` as the common case, not an error.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentHint {
    Claude { session: Option<String> },
    Codex  { run: Option<String> },
    Gpt,
    Aider,
    Human  { editor: EditorKind },
    #[default]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EditorKind {
    Vim,
    Neovim,
    Emacs,
    VsCode,
    Helix,
    Zed,
    Other(String),
}
