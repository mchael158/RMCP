# Idiomatic Rust: before and after

Every block is compiled by the Rust tool `plugin/scripts/check-snippets` (editions 2021 and 2024). "Before" blocks compile too: they are legal, just worse.

## Borrow in, own out

```rust
// Before: forces callers to allocate, and borrows a `&String`.
pub fn shout(name: &String) -> String {
    let mut out = name.clone();
    out.make_ascii_uppercase();
    out
}
```

```rust
// After: accepts &str, &String and string literals alike.
pub fn shout(name: &str) -> String {
    name.to_ascii_uppercase()
}
```

## Enums instead of boolean flags

```rust
// Before: `open("a.txt", true, false)` cannot be read at the call site.
pub fn open(path: &str, read_only: bool, create: bool) -> String {
    format!("{path} ro={read_only} create={create}")
}
```

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IfMissing {
    Fail,
    Create,
}

// After: `open("a.txt", Access::ReadOnly, IfMissing::Fail)`.
pub fn open(path: &str, access: Access, if_missing: IfMissing) -> String {
    format!("{path} {access:?} {if_missing:?}")
}
```

## Newtypes for IDs and units

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UserId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Millis(pub u64);

// Swapping the arguments is now a compile error instead of a bug.
pub fn ban(user: UserId, duration: Millis) -> String {
    format!("ban {} for {} ms", user.0, duration.0)
}
```

## Make invalid states unrepresentable

```rust
// Before: which combinations of these fields are valid?
pub struct Connection {
    pub connected: bool,
    pub session_id: Option<String>,
    pub error: Option<String>,
}
```

```rust
// After: every value is a valid state.
pub enum Connection {
    Disconnected,
    Connected { session_id: String },
    Failed { error: String },
}

impl Connection {
    pub fn session(&self) -> Option<&str> {
        match self {
            Connection::Connected { session_id } => Some(session_id),
            _ => None,
        }
    }
}
```

## Library errors with `thiserror`

```rust
use std::num::ParseIntError;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigError {
    #[error("missing key `{0}`")]
    Missing(String),
    #[error("invalid port")]
    Port(#[from] ParseIntError),
    #[error("could not read config")]
    Io(#[from] std::io::Error),
}

pub fn port(raw: &std::collections::HashMap<String, String>) -> Result<u16, ConfigError> {
    let value = raw
        .get("port")
        .ok_or_else(|| ConfigError::Missing("port".into()))?;
    Ok(value.trim().parse()?)
}
```

## Application errors with `anyhow`

```rust
use anyhow::{Context, Result};

pub fn load(path: &str) -> Result<u16> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading config {path}"))?;
    let port = text
        .trim()
        .parse::<u16>()
        .context("config must contain a port number")?;
    Ok(port)
}
```

## `let ... else` and `?` instead of unwrap chains

```rust
// Before
pub fn first_word_len(text: Option<&str>) -> usize {
    if text.is_none() {
        return 0;
    }
    let text = text.unwrap();
    let word = text.split_whitespace().next();
    if word.is_some() { word.unwrap().len() } else { 0 }
}
```

```rust
// After
pub fn first_word_len(text: Option<&str>) -> usize {
    let Some(word) = text.and_then(|t| t.split_whitespace().next()) else {
        return 0;
    };
    word.len()
}
```

## Option and Result helpers

```rust
pub struct User {
    pub nickname: Option<String>,
    pub name: String,
}

pub fn display_name(user: &User) -> &str {
    user.nickname.as_deref().unwrap_or(&user.name)
}

pub fn nickname_len(user: &User) -> usize {
    user.nickname.as_ref().map_or(0, |n| n.len())
}

pub fn require_nickname(user: &User) -> Result<&str, String> {
    user.nickname
        .as_deref()
        .ok_or_else(|| format!("{} has no nickname", user.name))
}
```

## Iterators that say what, loops that do things

```rust
pub fn total_adult_age(ages: &[u32]) -> u32 {
    ages.iter().filter(|&&age| age >= 18).sum()
}

pub fn has_admin(roles: &[&str]) -> bool {
    roles.iter().any(|role| *role == "admin")
}

// A loop is clearer with early exits and `?`.
pub fn parse_all(lines: &[&str]) -> Result<Vec<u32>, std::num::ParseIntError> {
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        if line.starts_with('#') {
            continue;
        }
        out.push(line.trim().parse()?);
    }
    Ok(out)
}
```

`collect` can also gather a `Result`: `lines.iter().map(|l| l.parse()).collect::<Result<Vec<u32>, _>>()`.

## Conversions: implement `From`, get `Into`

```rust
pub struct Celsius(pub f64);
pub struct Fahrenheit(pub f64);

impl From<Celsius> for Fahrenheit {
    fn from(c: Celsius) -> Self {
        Fahrenheit(c.0 * 9.0 / 5.0 + 32.0)
    }
}

pub fn boiling() -> Fahrenheit {
    Celsius(100.0).into()
}
```

## Builders for many optional settings

```rust
#[derive(Debug, Clone)]
#[must_use]
pub struct Request {
    url: String,
    timeout_ms: u64,
    retries: u32,
    headers: Vec<(String, String)>,
}

impl Request {
    pub fn new(url: impl Into<String>) -> Self {
        Self { url: url.into(), timeout_ms: 30_000, retries: 0, headers: Vec::new() }
    }

    pub fn timeout_ms(mut self, ms: u64) -> Self {
        self.timeout_ms = ms;
        self
    }

    pub fn retries(mut self, n: u32) -> Self {
        self.retries = n;
        self
    }

    pub fn header(mut self, key: &str, value: &str) -> Self {
        self.headers.push((key.into(), value.into()));
        self
    }
}

pub fn example() -> Request {
    Request::new("https://example.com").timeout_ms(5_000).retries(2).header("accept", "json")
}
```

## Silencing a lint honestly

```rust
#[expect(clippy::too_many_arguments, reason = "mirrors the 8-field wire record one to one")]
pub fn record(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8, g: u8, h: u8) -> u32 {
    [a, b, c, d, e, f, g, h].iter().map(|&x| u32::from(x)).sum()
}
```
