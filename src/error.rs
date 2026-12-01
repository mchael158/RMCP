use std::path::PathBuf;

use thiserror::Error;

/// Toolchain, sandbox, or input failure. The MCP server turns this into a tool
/// result the agent can read, rather than an opaque protocol error.
#[derive(Debug, Error)]
pub enum MrustError {
    #[error("path escapes the workspace root: {0}")]
    PathEscape(String),
    #[error("Cargo.toml not found at {0}")]
    ManifestNotFound(PathBuf),
    #[error("invalid {kind}: {value}")]
    InvalidName { kind: &'static str, value: String },
    #[error("{tool} was not found on PATH")]
    ToolchainMissing { tool: &'static str },
    #[error("timed out after {secs}s while running {tool}")]
    Timeout { tool: &'static str, secs: u64 },
    #[error("failed to start {tool}: {source}")]
    Spawn {
        tool: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error("could not read {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{0}")]
    Message(String),
}

impl MrustError {
    pub fn io(path: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}
