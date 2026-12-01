---
name: rust-idiomatic
description: Polish or review Rust that already compiles. Use for clippy warnings and the mrust clippy_suggest tool, API and signature design, error handling (Result, `?`, thiserror vs anyhow, unwrap/expect policy), naming and conversions (as_/to_/into_, From), iterator vs loop choices, public API stability, or requests like "make this idiomatic", "deixar idiomático", "review this Rust code/PR", "clean up this module".
---

# Idiomatic Rust

Order matters: **compiles** (`rust-fix-loop`) → **correct** → **clippy-clean** → **idiomatic**. Do not restyle code that does not build yet.

Before/after examples, all compiler-checked: [references/examples.md](references/examples.md).

## Clippy workflow with mrust

1. `clippy_suggest { project_path }`. Read every diagnostic: `code` (e.g. `clippy::needless_borrow`), `suggested_fixes[].safe`, `reject_reason`.
2. If `safe_fixes > 0` and the user accepts writes: `clippy_suggest { project_path, apply_safe: true }`. It writes only machine-applicable, non-`unsafe` fixes inside the workspace, rechecks, and reverts if errors increase. Report the `diffs`.
3. Handle what is left by hand, by lint group:

| Group | Policy |
|---|---|
| `correctness`, `suspicious` | Fix. These are usually real bugs. |
| `perf` | Fix when trivial or on a hot path. |
| `complexity`, `style` | Follow by default; skip only when the result reads worse, and then say why. |
| `pedantic`, `nursery`, `restriction` | Only if the project enables them. Don't turn them on unasked. |

4. Silencing is a last resort, and always local and explained: `#[expect(clippy::too_many_arguments, reason = "mirrors the wire format")]` (stable since 1.81, and it warns once the lint stops firing). Never use a crate-wide `#![allow(clippy::all)]`, and never silence `correctness`.

## API shape

- **Borrow in, own out.** Parameters take the loosest view the function reads (`&str`, `&[T]`, `impl AsRef<Path>`, `impl IntoIterator<Item = T>`). Return owned data when the function creates it.
- **Types over flags.** Replace `bool` parameters with a two-variant `enum` (`Mode::ReadOnly`); wrap IDs and units in newtypes (`UserId(u64)`, `Millis(u64)`).
- **Make invalid states unrepresentable.** Use an `enum` with data instead of several `Option` fields that are only valid together.
- **Constructors.** Use `new` for the obvious one, `with_*`/`from_*` for alternatives, and a builder past about 3 optional parameters. Implement `Default` only when the empty value is valid in the domain.
- **Conversions.** `as_` is cheap and borrowed, `to_` is expensive or owned, `into_` consumes. Implement `From` (you get `Into` for free) and `TryFrom` for fallible conversions.
- **Attributes.** `#[must_use]` on pure functions and builders whose result would be a bug to ignore. `#[non_exhaustive]` on public enums/structs that will grow. `#[derive(Debug)]` on every public type.
- **Traits in scope.** `use std::io::Write;` instead of reimplementing `write_all`. Implement `Display` for anything users read and `Error` for errors, not ad-hoc `to_string` methods.

## Errors

| Context | Use |
|---|---|
| Library / reusable module | Your own `enum` with `thiserror`, `#[from]` for wrapped sources, `#[error("...")]` messages in lowercase without a trailing period. No `anyhow` in public signatures. |
| Binary / application glue | `anyhow::Result`, `.context("what we were doing")` at each boundary, `fn main() -> anyhow::Result<()>`. |
| Truly impossible state | `expect("why this cannot fail")`, which documents the invariant. A bare `unwrap()` only in tests and examples. |
| Recoverable condition in a library | `Result`, never `panic!`, never `process::exit`. |

Use `?` everywhere a match only rethrows. Don't use sentinel values (`-1`, `""`, `0`) for "not found": use `Option`.

## Expressions

- Use `let ... else` to unwrap-or-return; `if let` / `match` instead of `is_some()` followed by `unwrap()`.
- Use `matches!` instead of a `match` that returns `true`/`false`.
- Use iterators when they say *what* (`filter`, `map`, `any`, `sum`, `collect`). A plain `for` is better with early `return`, `?`, or several side effects. Don't contort a loop into `fold`.
- Use `Option::as_deref`, `map_or`, `unwrap_or_default`, `ok_or_else` instead of manual matches.
- Don't call `to_string()` / `clone()` on something that could have been borrowed, and don't use `&String` / `&Vec<T>` / `&Box<T>` as parameter types.
- Use `impl Trait` in argument position for one-off generics, and named generics when the caller must name the type or when it appears twice.

## What not to do to "look idiomatic"

- A trait with one implementation and no test double, created "for flexibility".
- `impl Into<String>` on every argument when `&str` was the contract.
- Iterator chains five adapters deep that nobody can debug.
- `Rc<RefCell<...>>` everywhere to avoid designing ownership.
- `unsafe` for "performance" without a benchmark and a `// SAFETY:` comment proving the invariant.
- Renaming or reformatting unrelated code in the same change.

## Review checklist

- [ ] Builds, tests compile (`cargo test --no-run`), clippy clean or each exception has a `reason`.
- [ ] No `unwrap()` outside tests; each `expect` states the invariant.
- [ ] Public functions: borrowed inputs, owned outputs, `#[must_use]` where ignoring the result is a bug.
- [ ] Errors: a typed enum in libraries, `context` in binaries, no panics on recoverable paths.
- [ ] No `bool` parameters that should be enums; IDs and units are newtypes.
- [ ] No `clone()` that only exists to satisfy the borrow checker (see `rust-ownership`).
- [ ] Each `unsafe` block has a `// SAFETY:` comment.
- [ ] Public enums that will grow are `#[non_exhaustive]`.
