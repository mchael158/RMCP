//! Runs cargo and rustc with a timeout, a working directory locked to the workspace, and a filtered environment.

mod cache;
mod cargo;

pub use cache::{CacheKey, DiagnosticCache, fingerprint};
pub use cargo::{Limits, Project, SandboxInfo, resolve_project, run_tool, selection_args};

use std::path::{Path, PathBuf};

use crate::error::MrustError;

/// `canonicalize` without Windows' `\\?\` verbatim prefix when it is unnecessary
/// (an ordinary drive path, under 260 characters). Messages and paths sent to
/// cargo stay readable; `starts_with` stays consistent because every project
/// path goes through here.
pub fn canonical(path: &Path) -> std::io::Result<PathBuf> {
    Ok(strip_verbatim(path.canonicalize()?))
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    let Some(text) = path.to_str() else {
        return path;
    };
    let Some(rest) = text.strip_prefix(r"\\?\") else {
        return path;
    };
    let bytes = rest.as_bytes();
    let is_drive =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    if is_drive && rest.len() < 260 {
        PathBuf::from(rest)
    } else {
        path
    }
}

/// Finds `Cargo.toml` and the workspace root without leaving what cargo considers the project.
pub fn find_manifest(path: &str) -> Result<PathBuf, MrustError> {
    let raw = Path::new(path);
    if path.contains('\0') || path.trim().is_empty() {
        return Err(MrustError::InvalidName {
            kind: "path",
            value: path.to_string(),
        });
    }
    let canon = canonical(raw).map_err(|_| MrustError::ManifestNotFound(raw.to_path_buf()))?;
    let manifest = if canon.is_file() {
        if canon.file_name().and_then(|name| name.to_str()) != Some("Cargo.toml") {
            return Err(MrustError::ManifestNotFound(canon));
        }
        canon
    } else {
        let candidate = canon.join("Cargo.toml");
        if !candidate.is_file() {
            return Err(MrustError::ManifestNotFound(candidate));
        }
        candidate
    };
    Ok(manifest)
}

/// Walks up at most a few levels to an ancestor `[workspace]`. Stops at a directory with no `Cargo.toml`.
pub fn workspace_root(manifest: &Path) -> PathBuf {
    let mut root = manifest
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let mut cursor = root.clone();
    for _ in 0..8 {
        let candidate = cursor.join("Cargo.toml");
        if !candidate.is_file() {
            break;
        }
        if let Ok(text) = std::fs::read_to_string(&candidate) {
            if is_workspace_manifest(&text) {
                root = cursor.clone();
            }
        }
        if !cursor.pop() {
            break;
        }
    }
    root
}

fn is_workspace_manifest(text: &str) -> bool {
    text.lines().any(|line| {
        let code = line.split('#').next().unwrap_or("").trim();
        code == "[workspace]"
    })
}

pub fn validate_package_name(name: &str) -> Result<(), MrustError> {
    validate_ident(name, "package")
}

pub fn validate_features(features: &[String]) -> Result<(), MrustError> {
    for feature in features {
        validate_ident(feature, "feature")?;
    }
    Ok(())
}

fn validate_ident(value: &str, kind: &'static str) -> Result<(), MrustError> {
    let ok = !value.is_empty()
        && value.len() <= 64
        && !value.starts_with('-')
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    if ok {
        Ok(())
    } else {
        Err(MrustError::InvalidName {
            kind,
            value: value.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn workspace_header_ignores_comments_and_stops_without_manifest() {
        assert!(is_workspace_manifest("# [workspace]\n[workspace]\n"));
        assert!(!is_workspace_manifest(
            "# [workspace]\n[package]\nname = \"x\"\n"
        ));

        let dir = std::env::temp_dir().join(format!("mrust-root-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("member")).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            "[workspace]\nmembers = [\"member\"]\n",
        )
        .unwrap();
        fs::write(
            dir.join("member").join("Cargo.toml"),
            "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        let manifest = find_manifest(&dir.join("member").to_string_lossy()).unwrap();
        let root = workspace_root(&manifest);
        assert_eq!(root.canonicalize().unwrap(), dir.canonicalize().unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_prefix_is_dropped_only_for_plain_drive_paths() {
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\C:\proj\Cargo.toml")),
            PathBuf::from(r"C:\proj\Cargo.toml")
        );
        // UNC needs the prefix; so does a long path.
        let unc = PathBuf::from(r"\\?\UNC\server\share\x");
        assert_eq!(strip_verbatim(unc.clone()), unc);
        let long = PathBuf::from(format!(r"\\?\C:\{}", "a".repeat(300)));
        assert_eq!(strip_verbatim(long.clone()), long);
        assert!(
            !canonical(Path::new("."))
                .unwrap()
                .to_string_lossy()
                .starts_with(r"\\?\")
        );
    }

    #[test]
    fn rejects_flag_like_package_names() {
        assert!(validate_package_name("--offline").is_err());
        assert!(validate_package_name("mrust").is_ok());
        assert!(validate_features(&["serde".into(), "foo-bar".into()]).is_ok());
    }
}
