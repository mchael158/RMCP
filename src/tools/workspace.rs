//! Workspace inspection via `cargo metadata --no-deps`. Does not compile.

use rmcp::schemars;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::MrustError;
use crate::toolchain::{Limits, resolve_project, run_tool};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WorkspaceParams {
    /// Path to Cargo.toml or to the package/workspace directory.
    pub project_path: String,
    /// When omitted, metadata is fetched offline.
    pub offline: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceReport {
    pub workspace_root: String,
    pub target_directory: String,
    pub members: Vec<PackageInfo>,
}

#[derive(Debug, Serialize)]
pub struct PackageInfo {
    pub name: String,
    pub version: String,
    pub manifest_path: String,
    pub edition: String,
    pub rust_version: Option<String>,
    pub features: Vec<String>,
    pub targets: Vec<TargetInfo>,
}

#[derive(Debug, Serialize)]
pub struct TargetInfo {
    pub name: String,
    pub kinds: Vec<String>,
    pub src_path: String,
}

impl WorkspaceReport {
    pub fn summary_text(&self) -> String {
        let names: Vec<_> = self.members.iter().map(|pkg| pkg.name.as_str()).collect();
        format!(
            "workspace {} — {} package(s): {}",
            self.workspace_root,
            self.members.len(),
            names.join(", ")
        )
    }
}

pub async fn workspace_inspect(
    limits: &Limits,
    params: WorkspaceParams,
) -> Result<WorkspaceReport, MrustError> {
    let project = resolve_project(&params.project_path)?;
    let offline = params.offline.unwrap_or(true);
    let mut args = vec![
        "metadata".to_string(),
        "--format-version".to_string(),
        "1".to_string(),
        "--no-deps".to_string(),
        "--manifest-path".to_string(),
        project.manifest.display().to_string(),
    ];
    if offline {
        args.push("--offline".to_string());
    }
    let output = run_tool(
        "cargo",
        &project.root,
        &args,
        offline,
        limits
            .explain_timeout
            .max(std::time::Duration::from_secs(30)),
        limits,
    )
    .await?;
    if !output.success {
        return Err(MrustError::Message(format!(
            "cargo metadata failed: {}",
            tail(&output.stderr, 1_200)
        )));
    }
    let metadata: cargo_metadata::Metadata = serde_json::from_str(&output.stdout)
        .map_err(|err| MrustError::Message(format!("invalid metadata JSON: {err}")))?;
    let member_ids: std::collections::HashSet<_> = metadata.workspace_members.iter().collect();
    let mut members = Vec::new();
    for package in metadata
        .packages
        .iter()
        .filter(|pkg| member_ids.contains(&pkg.id))
    {
        let mut features: Vec<String> = package.features.keys().cloned().collect();
        features.sort();
        members.push(PackageInfo {
            name: package.name.to_string(),
            version: package.version.to_string(),
            manifest_path: package.manifest_path.to_string(),
            edition: package.edition.to_string(),
            rust_version: package
                .rust_version
                .as_ref()
                .map(|version| version.to_string()),
            features,
            targets: package
                .targets
                .iter()
                .map(|target| TargetInfo {
                    name: target.name.clone(),
                    kinds: target.kind.iter().map(|kind| kind.to_string()).collect(),
                    src_path: target.src_path.to_string(),
                })
                .collect(),
        });
    }
    members.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(WorkspaceReport {
        workspace_root: metadata.workspace_root.to_string(),
        target_directory: metadata.target_directory.to_string(),
        members,
    })
}

fn tail(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    trimmed
        .chars()
        .rev()
        .take(max)
        .collect::<String>()
        .chars()
        .rev()
        .collect()
}
