//! Compile every ```` ```rust ```` block in the skills and check it does what it claims.
//!
//! Fence tags follow rustdoc:
//!
//! | Fence                        | Expectation                                   |
//! |------------------------------|-----------------------------------------------|
//! | `rust`                       | must compile                                  |
//! | `rust,compile_fail`          | must fail to compile                          |
//! | `rust,compile_fail,E0382`    | must fail, and the output must contain E0382  |
//! | `rust,ignore`                | not checked (illustrative fragment)           |
//!
//! Each snippet becomes the whole `lib.rs` of a scratch crate (prefixed with
//! `#![allow(dead_code, unused)]`) and is checked under edition 2021 and 2024.
//! The scratch crate depends on tokio (full), tokio-util, thiserror and anyhow,
//! resolved with `--offline`, so they must already be in the local cargo cache.
//!
//! ```text
//! cargo run --release --manifest-path plugin/scripts/check-snippets/Cargo.toml -- [SKILLS_DIR] [--edition 2021|2024]... [-k SUBSTRING]
//! ```
//!
//! Exit code 0 when every snippet behaves as tagged.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{SystemTime, UNIX_EPOCH};

const PRELUDE: &str = "#![allow(dead_code, unused)]\n";

struct Snippet {
    file: PathBuf,
    line: usize,
    tags: Vec<String>,
    code: String,
}

impl Snippet {
    fn expect_fail(&self) -> bool {
        self.tags.iter().any(|tag| tag == "compile_fail")
    }

    fn codes(&self) -> impl Iterator<Item = &str> {
        self.tags
            .iter()
            .map(String::as_str)
            .filter(|tag| is_error_code(tag))
    }

    fn location(&self, root: &Path) -> String {
        let relative = self.file.strip_prefix(root).unwrap_or(&self.file);
        format!("{}:{}", relative.display(), self.line)
    }
}

struct Args {
    skills: PathBuf,
    editions: Vec<String>,
    filter: Option<String>,
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let skills = match args.skills.canonicalize() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("skills dir {}: {err}", args.skills.display());
            return ExitCode::from(2);
        }
    };

    let mut snippets = Vec::new();
    if let Err(err) = collect(&skills, &mut snippets) {
        eprintln!("reading {}: {err}", skills.display());
        return ExitCode::from(2);
    }
    if let Some(filter) = &args.filter {
        snippets.retain(|snippet| snippet.location(&skills).contains(filter.as_str()));
    }
    if snippets.is_empty() {
        eprintln!("no ```rust snippets found under {}", skills.display());
        return ExitCode::FAILURE;
    }

    let base = scratch_dir();
    let result = run(&base, &skills, &snippets, &args.editions);
    let _ = fs::remove_dir_all(&base);
    match result {
        Ok(0) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(2)
        }
    }
}

fn parse_args() -> Result<Args, String> {
    let mut skills = None;
    let mut editions = Vec::new();
    let mut filter = None;
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--edition" => {
                let value = iter.next().ok_or("--edition needs 2021 or 2024")?;
                if value != "2021" && value != "2024" {
                    return Err(format!("unsupported edition {value}"));
                }
                editions.push(value);
            }
            "-k" => filter = Some(iter.next().ok_or("-k needs a substring")?),
            "-h" | "--help" => {
                return Err(
                    "usage: check-snippets [SKILLS_DIR] [--edition 2021|2024]... [-k SUBSTRING]"
                        .into(),
                );
            }
            other if other.starts_with('-') => return Err(format!("unknown flag {other}")),
            other => skills = Some(PathBuf::from(other)),
        }
    }
    if editions.is_empty() {
        editions = vec!["2021".into(), "2024".into()];
    }
    // Default: ../../skills relative to this crate (plugin/scripts/check-snippets).
    let skills = skills.unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("skills")
    });
    Ok(Args {
        skills,
        editions,
        filter,
    })
}

fn collect(dir: &Path, out: &mut Vec<Snippet>) -> std::io::Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect(&path, out)?;
        } else if path.extension().is_some_and(|ext| ext == "md") {
            parse_markdown(&path, &fs::read_to_string(&path)?, out);
        }
    }
    Ok(())
}

fn parse_markdown(file: &Path, text: &str, out: &mut Vec<Snippet>) {
    // Editors on Windows often save UTF-8 with a BOM; without this the first fence is missed.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        let Some(info) = lines[index].trim().strip_prefix("```rust") else {
            index += 1;
            continue;
        };
        let tags: Vec<String> = info
            .split(',')
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .map(String::from)
            .collect();
        let start = index + 1;
        let mut end = start;
        while end < lines.len() && lines[end].trim() != "```" {
            end += 1;
        }
        if !tags.iter().any(|tag| tag == "ignore") {
            let mut code = lines[start..end].join("\n");
            code.push('\n');
            out.push(Snippet {
                file: file.to_path_buf(),
                line: start,
                tags,
                code,
            });
        }
        index = end + 1;
    }
}

fn run(
    base: &Path,
    skills: &Path,
    snippets: &[Snippet],
    editions: &[String],
) -> Result<usize, String> {
    let mut crates = Vec::new();
    for edition in editions {
        crates.push((edition.as_str(), make_crate(base, edition)?));
    }
    let mut failures = 0;
    for snippet in snippets {
        let kind = if snippet.expect_fail() {
            format!("fail {}", snippet.codes().collect::<Vec<_>>().join(","))
        } else {
            "ok".to_string()
        };
        for (edition, dir) in &crates {
            if let Err(detail) = check(dir, snippet)? {
                failures += 1;
                println!(
                    "FAIL {} [{kind}] ed{edition}: {detail}",
                    snippet.location(skills)
                );
            }
        }
    }
    let total = snippets.len() * crates.len();
    println!(
        "{}/{total} checks passed ({} snippets x {} editions)",
        total - failures,
        snippets.len(),
        crates.len()
    );
    Ok(failures)
}

fn scratch_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!("skill-snippets-{}-{nanos}", std::process::id()))
}

fn make_crate(base: &Path, edition: &str) -> Result<PathBuf, String> {
    let dir = base.join(format!("ed{edition}"));
    fs::create_dir_all(dir.join("src")).map_err(|err| format!("{}: {err}", dir.display()))?;
    let manifest = format!(
        r#"[package]
name = "snippet"
version = "0.0.0"
edition = "{edition}"
publish = false

[lib]
path = "src/lib.rs"

[dependencies]
tokio = {{ version = "1", features = ["full"] }}
tokio-util = "0.7"
thiserror = "2"
anyhow = "1"
"#
    );
    fs::write(dir.join("Cargo.toml"), manifest).map_err(|err| err.to_string())?;
    Ok(dir)
}

/// Outer `Err`: the check itself could not run. Inner `Err`: the snippet misbehaved.
fn check(dir: &Path, snippet: &Snippet) -> Result<Result<(), String>, String> {
    fs::write(
        dir.join("src").join("lib.rs"),
        format!("{PRELUDE}{}", snippet.code),
    )
    .map_err(|err| err.to_string())?;
    let output = Command::new("cargo")
        .args(["check", "--offline", "--quiet", "--message-format=short"])
        .env("CARGO_TERM_COLOR", "never")
        .current_dir(dir)
        .output()
        .map_err(|err| format!("running cargo: {err}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let failed = !output.status.success();

    if !snippet.expect_fail() {
        if !failed {
            return Ok(Ok(()));
        }
        let errors: Vec<&str> = text
            .lines()
            .filter(|line| line.contains("error"))
            .take(6)
            .collect();
        return Ok(Err(errors.join("\n")));
    }
    if !failed {
        return Ok(Err("compiled, but was tagged compile_fail".into()));
    }
    let missing: Vec<&str> = snippet
        .codes()
        .filter(|code| !text.contains(&format!("[{code}]")))
        .collect();
    if missing.is_empty() {
        return Ok(Ok(()));
    }
    let seen: BTreeSet<&str> = text
        .match_indices("[E")
        .filter_map(|(at, _)| text.get(at + 1..at + 6))
        .filter(|code| is_error_code(code))
        .collect();
    let seen: Vec<&str> = seen.into_iter().collect();
    Ok(Err(format!(
        "expected {}; got {}",
        missing.join(", "),
        if seen.is_empty() {
            "no code".to_string()
        } else {
            seen.join(", ")
        }
    )))
}

fn is_error_code(tag: &str) -> bool {
    tag.len() == 5 && tag.starts_with('E') && tag[1..].bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tags_and_skips_ignore() {
        let md = "text\n```rust,compile_fail,E0382\nfn a() {}\n```\n```rust,ignore\nx\n```\n```rust\nfn b() {}\n```\n```text\nno\n```\n";
        let mut out = Vec::new();
        parse_markdown(Path::new("x.md"), md, &mut out);
        assert_eq!(out.len(), 2);
        assert!(out[0].expect_fail());
        assert_eq!(out[0].codes().collect::<Vec<_>>(), ["E0382"]);
        assert_eq!(out[0].line, 2);
        assert_eq!(out[0].code, "fn a() {}\n");
        assert!(!out[1].expect_fail());
    }

    #[test]
    fn first_fence_after_utf8_bom_is_found() {
        let mut out = Vec::new();
        parse_markdown(
            Path::new("x.md"),
            "\u{feff}```rust\nfn a() {}\n```\n",
            &mut out,
        );
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn error_code_shape() {
        assert!(is_error_code("E0382"));
        assert!(!is_error_code("E038"));
        assert!(!is_error_code("compile_fail"));
    }
}
