# RMCP

`mrust` runs `cargo` and `rustc` and returns each diagnostic as data: span, code, severity, category, related spans, and suggestion. Compile errors come before warnings. Within that, the order is ownership, lifetime, type, unresolved, other, style.

A fix is written only when rustc marked it `MachineApplicable` and the span has byte offsets inside the workspace. The next `cargo check` must report fewer errors. If it does not, the files go back to the snapshot taken at the start of the round.

## Install

Rust 1.85 or newer (edition 2024).

```powershell
cargo test
cargo install --path .
```

## Run

```powershell
mrust serve
mrust serve --transport http --bind 127.0.0.1:7337
```

`serve` uses stdio. `--transport http` listens at `http://127.0.0.1:7337/mcp` and keeps a session. Tracing goes to stderr so it stays off the stdio stream. `RUST_LOG=info`. `MRUST_LOG_JSON=1` prints JSON logs.

`plugin/.mcp.json` is a client config that launches `mrust serve`. Replace `command` with the absolute path of the binary when it is not on `PATH`.

Leaving `offline` unset passes `--offline` and sets `CARGO_NET_OFFLINE=true`. Resolving dependencies that are not already in the local registry needs `offline: false`.

## Tools

| Tool | Input | Result |
| --- | --- | --- |
| `cargo_check` | `project_path`, optional `package`, `clippy`, `fmt_check`, `features`, `no_default_features`, `offline`, `refresh` | Diagnostics from `cargo check`. `clippy: true` runs `cargo clippy --no-deps` and falls back to `cargo check` if clippy is missing. `fmt_check` adds rustfmt drift as style. |
| `explain_error` | `code` (`E0382`, `e0382`, or `0382`), optional `project_path`, `file`, `line` | Local notes (causes, fixes in order, what to skip) plus `rustc --explain`. A snippet is read only from inside the workspace. |
| `fix_until_compiles` | `project_path`, optional `max_iterations` (default 3, cap 5), `timeout_secs` (default 120, cap 300), `dry_run`, `allow_unsafe`, package selection | Diffs and a final status: `compiles`, or `still_failing` with the remaining diagnostics. `dry_run` returns the first diff and writes nothing. |
| `clippy_suggest` | same package selection, plus `apply_safe` and `allow_unsafe` | Safe clippy fixes. Files change only when `apply_safe` is true, and the write is reverted if the error count rises. |
| `workspace_inspect` | `project_path`, optional `offline` | `cargo metadata --no-deps`: members, targets, features, edition, `rust-version`. Does not compile. |

Package and feature names are checked before they reach cargo: non-empty, at most 64 characters, ASCII alphanumeric plus `_` and `-`, and they must not start with `-`. Arguments are passed as a list, not through a shell.

## Edits that are dropped

These are dropped even when rustc says `MachineApplicable`:

- a span that contains the token `unsafe` (`allow_unsafe` permits it; `UnsafeCell` does not count);
- `.clone()`, `::clone(`, or `clone()` on an ownership or lifetime diagnostic;
- a path outside the workspace, under `target/`, in the sysroot, or not a `.rs` or `.toml` file;
- a span without byte offsets, a replacement larger than 8 KiB, or a deletion larger than 2 KiB.

One suggestion is applied as a whole. If any of its spans cannot be planned, none of them are written. Two insertions of the same bytes at the same offset (two `E0384`s both inserting `mut `) are applied once.

## Process limits

Each `cargo` and `rustc` starts with a cleared environment. The child keeps `PATH` and the rustup and cargo home variables, plus the Windows system variables needed to start a process. Registry tokens are removed. The working directory is the workspace root.

`MRUST_CHECK_TIMEOUT_SECS` defaults to 90. `MRUST_EXPLAIN_TIMEOUT_SECS` defaults to 15. On timeout the process and its children are killed: `taskkill /T` on Windows, the process group on Unix.

`MRUST_MEMORY_LIMIT_MB` (default 4096) is applied as `RLIMIT_AS` on Unix. Windows does not apply that cap; the report field `sandbox.memory_enforced` is false there. The timeout and the working directory still apply. Captured output is capped at 8 MiB.

Check results are cached in the process. The key is a fingerprint of `Cargo.toml`, `Cargo.lock`, and `*.rs`, skipping `target/`, `.git`, and `.mrust`. More than 5000 source files skips the cache. `refresh: true` bypasses it. `fix_until_compiles` does not read the cache and drops the manifest entry after it writes a file.

## Layout

```
src/main.rs            stdio and streamable HTTP
src/server.rs          tool router
src/tools/             check, explain, fix loop, workspace
src/diagnostics/       JSON parser, priority, E0xxx notes
src/toolchain/         cargo runner, sandbox, cache
plugin/                client config and reference notes
```

`plugin/skills/` contains notes and Rust examples for ownership, async, and API shape. `plugin/scripts/check-snippets` compiles every `rust` fence in those notes under editions 2021 and 2024. A fence tagged `compile_fail,E0xxx` must fail with that code.

```powershell
cargo run --release --manifest-path plugin/scripts/check-snippets/Cargo.toml
```

The crate depends on `rmcp` 0.16, which is the release that provides `tool_router`, stdio, and streamable HTTP together.
