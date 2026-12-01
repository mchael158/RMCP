//! MCP router. Each tool returns a short summary and the same report as structured JSON.

use std::sync::{Arc, Mutex};

use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, Content, Implementation, ServerCapabilities, ServerInfo},
    tool, tool_handler, tool_router,
};
use serde::Serialize;

use crate::toolchain::{DiagnosticCache, Limits};
use crate::tools::{
    CheckParams, ClippyParams, ExplainParams, FixLoopParams, WorkspaceParams, cargo_check,
    clippy_suggest, explain_error, fix_until_compiles, workspace_inspect,
};

#[derive(Clone)]
pub struct MrustServer {
    tool_router: ToolRouter<Self>,
    cache: Arc<Mutex<DiagnosticCache>>,
    limits: Limits,
}

#[tool_router]
impl MrustServer {
    pub fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
            cache: Arc::new(Mutex::new(DiagnosticCache::default())),
            limits: Limits::default(),
        }
    }

    #[tool(
        description = "Run cargo check (or clippy) and return structured diagnostics. Ownership and lifetime errors are ranked first. Includes only machine-applicable fixes marked safe."
    )]
    async fn cargo_check(
        &self,
        Parameters(params): Parameters<CheckParams>,
    ) -> Result<CallToolResult, McpError> {
        Ok(match cargo_check(&self.cache, &self.limits, params).await {
            Ok(report) => tool_ok(report.summary_text(), &report),
            Err(err) => tool_err(err.to_string()),
        })
    }

    #[tool(
        description = "Explain a Rust compiler error code (E0xxx) with common causes, an ordered idiomatic fix, and rustc --explain. Optional source snippet stays inside the workspace."
    )]
    async fn explain_error(
        &self,
        Parameters(params): Parameters<ExplainParams>,
    ) -> Result<CallToolResult, McpError> {
        Ok(match explain_error(&self.limits, params).await {
            Ok(report) => tool_ok(report.summary_text(), &report),
            Err(err) => tool_err(err.to_string()),
        })
    }

    #[tool(
        description = "Bounded fix-until-compiles loop. Applies only compiler fixes marked MachineApplicable, never unsafe unless allow_unsafe, rechecks, and reverts a round that does not reduce errors. Hard cap: 5 iterations."
    )]
    async fn fix_until_compiles(
        &self,
        Parameters(params): Parameters<FixLoopParams>,
    ) -> Result<CallToolResult, McpError> {
        Ok(
            match fix_until_compiles(&self.cache, &self.limits, params).await {
                Ok(report) => tool_ok(report.summary_text(), &report),
                Err(err) => tool_err(err.to_string()),
            },
        )
    }

    #[tool(
        description = "Run cargo clippy --message-format=json. Returns safe automatic fixes. Writes them only when apply_safe is true, then rechecks and reverts if errors increase."
    )]
    async fn clippy_suggest(
        &self,
        Parameters(params): Parameters<ClippyParams>,
    ) -> Result<CallToolResult, McpError> {
        Ok(
            match clippy_suggest(&self.cache, &self.limits, params).await {
                Ok(report) => tool_ok(report.summary_text(), &report),
                Err(err) => tool_err(err.to_string()),
            },
        )
    }

    #[tool(
        description = "Inspect the Cargo workspace: members, targets, features, edition and rust-version. Does not compile."
    )]
    async fn workspace_inspect(
        &self,
        Parameters(params): Parameters<WorkspaceParams>,
    ) -> Result<CallToolResult, McpError> {
        Ok(match workspace_inspect(&self.limits, params).await {
            Ok(report) => tool_ok(report.summary_text(), &report),
            Err(err) => tool_err(err.to_string()),
        })
    }
}

#[tool_handler]
impl ServerHandler for MrustServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo {
            capabilities: ServerCapabilities::builder().enable_tools().build(),
            server_info: Implementation {
                name: "mrust".into(),
                title: Some("mrust".into()),
                version: env!("CARGO_PKG_VERSION").into(),
                description: Some(env!("CARGO_PKG_DESCRIPTION").into()),
                icons: None,
                website_url: None,
            },
            instructions: Some(
                "Rust toolchain MCP. Prefer structured diagnostics over raw compiler output. Always rank ownership and lifetime errors first. Call explain_error on each E0xxx before editing. Do not start with clone or unsafe. fix_until_compiles only applies fixes the compiler marked MachineApplicable."
                    .into(),
            ),
            ..Default::default()
        }
    }
}

fn tool_ok(summary: String, value: &impl Serialize) -> CallToolResult {
    match serde_json::to_value(value) {
        Ok(value) => {
            let mut result = CallToolResult::structured(value);
            result.content.insert(0, Content::text(summary));
            result
        }
        Err(err) => tool_err(format!("failed to serialize the report: {err}")),
    }
}

fn tool_err(message: String) -> CallToolResult {
    CallToolResult::error(vec![Content::text(message)])
}
