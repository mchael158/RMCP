//! In-memory cache. The key includes the request; the value is valid only while the source fingerprint matches.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::SystemTime;

use crate::tools::CheckReport;

#[derive(Hash, Eq, PartialEq, Clone)]
pub struct CacheKey {
    pub manifest: String,
    pub package: Option<String>,
    pub clippy: bool,
    pub fmt_check: bool,
    pub offline: bool,
    pub features: String,
    pub no_default_features: bool,
}

struct Entry {
    fingerprint: u64,
    report: CheckReport,
}

#[derive(Default)]
pub struct DiagnosticCache {
    entries: HashMap<CacheKey, Entry>,
}

impl DiagnosticCache {
    pub fn get(&self, key: &CacheKey, fingerprint: u64) -> Option<CheckReport> {
        self.entries.get(key).and_then(|entry| {
            (entry.fingerprint == fingerprint).then(|| {
                let mut report = entry.report.clone();
                report.cache_hit = true;
                report
            })
        })
    }

    pub fn insert(&mut self, key: CacheKey, fingerprint: u64, mut report: CheckReport) {
        report.cache_hit = false;
        self.entries.insert(
            key,
            Entry {
                fingerprint,
                report,
            },
        );
    }

    pub fn invalidate_manifest(&mut self, manifest: &str) {
        self.entries.retain(|key, _| key.manifest != manifest);
    }
}

/// Hash of `Cargo.toml`, `Cargo.lock`, and `*.rs`, skipping `target/` and `.git`.
/// `None` when the tree is too large for an honest fingerprint: the caller then skips the cache.
pub fn fingerprint(root: &Path) -> Option<u64> {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut budget = Budget::default();
    walk(root, &mut hasher, &mut budget);
    if budget.partial {
        None
    } else {
        Some(hasher.finish())
    }
}

#[derive(Default)]
struct Budget {
    files: usize,
    partial: bool,
}

fn walk(dir: &Path, hasher: &mut impl Hasher, budget: &mut Budget) {
    if budget.partial {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    for path in paths {
        if budget.files > 5_000 {
            budget.partial = true;
            return;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if name == "target" || name == ".git" || name == ".mrust" {
            continue;
        }
        if path.is_dir() {
            walk(&path, hasher, budget);
            continue;
        }
        if name == "Cargo.toml" || name == "Cargo.lock" || name.ends_with(".rs") {
            budget.files += 1;
            hash_file(&path, hasher);
        }
    }
}

fn hash_file(path: &Path, hasher: &mut impl Hasher) {
    path.to_string_lossy().hash(hasher);
    let meta = std::fs::metadata(path).ok();
    meta.as_ref()
        .map(|meta| meta.len())
        .unwrap_or(0)
        .hash(hasher);
    meta.and_then(|meta| meta.modified().ok())
        .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
        .hash(hasher);
    if let Ok(bytes) = std::fs::read(path) {
        let head = bytes.len().min(4096);
        bytes[..head].hash(hasher);
        if bytes.len() > 4096 {
            let tail = bytes.len() - 4096;
            bytes[tail..].hash(hasher);
        }
    }
}
