---
name: rust-fix-loop
description: Drive Rust code from "does not compile" to a verified green build with the mrust MCP tools (cargo_check, explain_error, fix_until_compiles, clippy_suggest, workspace_inspect). Use whenever a Rust build fails, the user pastes rustc/cargo output or an error code (E0382, E0502, E0597, E0308, E0277...), says "fix the build", "não compila", "erro de compilação", "borrow checker reclamando", or after you edit Rust code and need proof it still compiles.
---

# Rust fix loop

Goal: the smallest correct change, proven by the compiler. Never claim "this should compile" without a fresh `cargo_check` showing `status: compiles`.

## What each tool really does

| Tool | Writes files | Use it for |
|---|---|---|
| `workspace_inspect` | no | First contact with an unknown workspace: members, targets, features, edition, rust-version. Does not compile. |
| `cargo_check` | no | Ranked diagnostics. The cache key is a content hash of `Cargo.toml`, `Cargo.lock` and every `*.rs`, so calling it again right after an edit is correct and cheap. Pass `refresh: true` only when something outside the tree changed (env vars, a path dependency outside the root, the toolchain). |
| `explain_error` | no | Per code: `knowledge.causes`, `knowledge.idiomatic_fixes` (already ordered), `knowledge.avoid`, plus `rustc --explain`. Pass `project_path` + `file` + `line` to get the source excerpt in the same call. |
| `fix_until_compiles` | **yes**, compiler fixes only | Applies rustc's own `MachineApplicable` suggestions, rechecks, and reverts any round that does not lower the error count. It does **not** apply or validate *your* edits: validate with `cargo_check`. |
| `clippy_suggest` | only with `apply_safe: true` | Lint pass once the code compiles. See the `rust-idiomatic` skill. |

Blind spots of `cargo_check` (say so in your report when they matter):
- Only the library and binaries are checked. **Tests, examples and benches are not compiled.** If you touched code they use, also run `cargo test --no-run` (or `cargo check --all-targets`) in the shell.
- Offline by default. "failed to download", "no matching package" or "lock file needs to be updated" mean a missing dependency: retry with `offline: false` only if the user accepts network access.
- `#[cfg(feature = ...)]` code is only checked under the `features` you pass.
- At most 80 diagnostics are returned; `summary.omitted > 0` means there are more.

## Reading a diagnostic

Diagnostics come sorted: errors before warnings, then ownership > lifetime > type > unresolved > other > style. For each one look at:
- `primary_span` (`file`, `line_start`, `label`): where rustc *noticed* the problem.
- `related_spans` and `notes`: usually where the *cause* is (the move, the first borrow, the declaration). Read them before editing.
- `suggested_fixes[]`: `safe: true` means `fix_until_compiles` may apply it. When `safe` is false, `reject_reason` says why, e.g. a `.clone()` on an ownership error is refused on purpose.

## Compiler phase order (verified on rustc 1.97)

rustc only borrow-checks a function body after that body type-checks. **A function with an E0308 or E0425 hides its own E0382/E0502/E0597.** Other functions still report theirs. Consequences:
- After you fix a type or name error, new borrow errors can appear in the same function and the count can go **up**. That is progress, not regression.
- Inside one function, fix unresolved names and type errors first, then trust the borrow-checker picture. Across different functions, follow the ranking.
- `fix_until_compiles` reverts a round that raises the count, so it can undo a correct type fix that uncovered borrow errors. If you get `reverted` with `errors_after > errors_before`, read the round's `applied` labels and apply the change by hand if it is right.

## The loop

1. **Check.** `cargo_check { project_path }`. If `status` is `compiles`, go to step 6.
2. **Pick one root cause.** Take rank 1. Errors with the same code, same variable or same signature usually share a cause; fix them together.
3. **Understand.** The first time you meet a code in this session, call `explain_error { code, project_path, file, line }`. Read the real code around both the primary and the related spans. For ownership and lifetime codes, use the `rust-ownership` skill and its cookbook.
4. **Edit.** Apply the first entry of `idiomatic_fixes` that fits, as the smallest diff. Do not reformat or refactor unrelated code in the same edit.
5. **Recheck** with `cargo_check` and compare by *code + location*, not by count. Repeat from step 2.
   - When remaining errors carry `safe: true` fixes, run `fix_until_compiles` (`dry_run: true` first if the user has not given you write autonomy, or to show the diff).
6. **Finish.** Once it compiles, run `clippy_suggest` if the user cares about lints, and cover the blind spots above (`cargo test --no-run` when tests are affected).

### Stop rules

- The same error (code + file + line) survives **two** of your attempts: stop tweaking. Re-read `knowledge.avoid` and the related spans, consider a design change (shorter borrows, owned return, splitting the struct), and tell the user what you tried.
- Changing a public signature, or more than a handful of call sites, needs a short proposal to the user first.
- Never "fix" the build with any of these:
  - `unsafe`, `Box::leak`, or `'static` sprinkled to silence lifetimes;
  - `.clone()` added only to quiet the borrow checker, without saying so and why the copy is cheap;
  - `#[allow(...)]`, or deleting, commenting out or `todo!()`-ing the failing code;
  - editing a test to accept a bug.

## `fix_until_compiles` results

| `status` | Meaning | Next step |
|---|---|---|
| `compiles` | `cargo check` is clean. | Report `diffs`; cover the blind spots. |
| `dry_run` | Nothing was written; `diffs` is what round 1 would write. | Show or apply with `dry_run: false`. |
| `no_safe_fix` | rustc offered nothing that passed the filter; `rejected[].reason` says why. | Manual loop above. |
| `reverted` | The last round was rolled back; earlier kept rounds stay. | Read `iterations[]`; see "Compiler phase order". |
| `budget_exhausted` | Iteration cap (default 3, max 5) or timeout (default 120 s, max 300 s). Kept rounds stay on disk. | Look at `remaining`; continue manually or call again. |

Files on disk changed whenever `diffs` is non-empty and `dry_run` is false: always tell the user which ones.

## Report

Keep it short:
1. **Cause:** code, `file:line`, one sentence on why.
2. **Change:** a diff or a precise description.
3. **Proof:** `cargo_check` status and error/warning counts.
4. **Not verified:** tests not compiled, features not enabled, warnings left.

## Without mrust

Use the same loop with `cargo check --message-format=short 2>&1` and `rustc --explain E0xxx` in the shell.
