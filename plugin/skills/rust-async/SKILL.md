---
name: rust-async
description: Write, review or debug async Rust and Tokio. Use for "future cannot be sent between threads safely", `Rc`/`RefCell`/`MutexGuard` held across `.await`, E0373/E0597/E0521 around `tokio::spawn`, `'static` and `Send` bounds, blocking calls inside async code, std vs tokio Mutex, `select!` and cancellation safety, timeouts, `JoinSet`, graceful shutdown, async fn in traits, or an async program that hangs, deadlocks or never finishes.
---

# Async Rust (Tokio)

A failing build still goes through `rust-fix-loop`: `cargo_check`, then `explain_error`, then the smallest patch. Async is never a reason for `unsafe`, for `Box::leak`, or for cloning on every `.await`.

Verified patterns for everything below are in [references/patterns.md](references/patterns.md).

## Mental model

- An `async fn` returns a state machine. Every local that is alive at an `.await` is stored inside that future.
- So the future is `Send` only if every value alive across each `.await` is `Send`. That is why `Rc`, `RefCell` borrows and `std::sync::MutexGuard` break `tokio::spawn` when they cross an `.await`.
- `tokio::spawn` needs `Future + Send + 'static`: the task may outlive the caller and run on any worker thread. It cannot borrow the caller's locals. Move owned data or an `Arc` in.
- Nothing runs until polled. A future that is created but never `.await`ed or spawned does nothing (there is a `must_use` warning: don't ignore it).

## Symptom to fix

| Symptom | Cause | Fix |
|---|---|---|
| `future cannot be sent between threads safely` (`Rc<...>` / `RefCell` named in the note) | a `!Send` value is alive at an `.await` | `Arc` (plus `Mutex`/`RwLock` when mutated), or end the value's scope in a `{ }` block before the `.await` |
| the same error naming `MutexGuard` | a std guard is alive at an `.await` | end the guard in a `{ }` block before the `.await`; switch to `tokio::sync::Mutex` only if the lock must be held across it |
| still the same error after `drop(x)` before the `.await` | `drop()` does not shorten the scope the `Send` check sees (verified on rustc 1.97) | use a `{ }` block instead of `drop()` |
| E0373 `async block may outlive the current function` | the spawned block borrows a local | `async move`, moving an owned clone or an `Arc` in |
| E0521 / E0597 `borrowed data escapes` with `spawn` | a `&T` parameter is captured into a `'static` task | take owned data (`String`, `Arc<T>`) or use `JoinSet` with owned inputs |
| the program hangs, or tasks stall | blocking call on a runtime thread (`std::fs`, `std::thread::sleep`, heavy CPU, sync network) | `tokio::fs`/`tokio::time::sleep`, or `spawn_blocking` for sync/CPU work |
| `Cannot start a runtime from within a runtime` panic | `block_on` / `Runtime::new` inside async code | `.await` the future; from sync code inside a task, use `spawn_blocking` + `Handle::block_on` |
| a task's panic or error disappears | the `JoinHandle` was dropped | `.await` it (or use `JoinSet`) and handle `JoinError` |
| data lost when `select!` picks another branch | the losing branch was not cancellation-safe | keep the stateful future outside the loop (`tokio::pin!`), or use a cancel-safe method |
| async fn in a trait can't be used with `dyn`, or `Send` is not provable | native `async fn` in traits (1.75+) is not dyn-compatible, and the caller can't require `Send` | declare `fn f(&self) -> impl Future<Output = T> + Send`; for `dyn`, use the `async-trait` crate or box the future |

## Rules

**Locks**
- `std::sync::Mutex` is the default, and it is fine in async code when the guard never lives across `.await`. Keep critical sections short.
- Use `tokio::sync::Mutex` only when the lock must be held across an `.await` (for example, serialising access to a connection).
- Never hold any guard while awaiting something that might need the same lock.

**Spawning**
- Prefer `JoinSet` for "run N things and collect results"; it aborts the remaining tasks when dropped.
- Give tasks owned inputs. Clone the `Arc` *before* `async move`, in its own `let`.
- For loops that must stop: pass a `tokio_util::sync::CancellationToken` (or a `watch` channel) and `select!` on it.

**Time**
- Wrap external I/O in `tokio::time::timeout`. A future without a deadline can wait forever.
- `tokio::time::sleep`, never `std::thread::sleep`, inside async code.

**Cancellation**
- Dropping a future cancels it at its current `.await`. Any half-done state must be safe to abandon.
- In a `select!` loop, `mpsc::Receiver::recv`, `CancellationToken::cancelled` and `tokio::time::sleep` are cancel-safe. Multi-step reads like `AsyncReadExt::read_exact` or `AsyncBufReadExt::read_line` are not: data already read is lost when another branch wins.

**Channels over shared state** when data flows in one direction: `mpsc` for work queues, `oneshot` for one reply, `broadcast` for fan-out, `watch` for "latest value" (config, shutdown).

## Review checklist

- [ ] No `Rc`/`RefCell`/std guard alive across `.await` on a spawned path.
- [ ] No blocking call on a runtime thread (`std::fs`, `std::net`, `thread::sleep`, long CPU loops).
- [ ] Every spawned task is joined, tracked in a `JoinSet`, or deliberately detached with a comment.
- [ ] Every external wait has a timeout or a cancellation path.
- [ ] `select!` branches are cancel-safe, or their state lives outside the loop.
- [ ] Shutdown is explicit: a token or channel, and tasks drain.
