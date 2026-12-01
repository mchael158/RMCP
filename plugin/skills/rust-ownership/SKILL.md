---
name: rust-ownership
description: Fix or design Rust ownership, borrowing and lifetimes. Use for E0382 (use of moved value), E0499/E0502 (conflicting borrows), E0505/E0506, E0507 (move out of a borrow), E0596, E0597/E0716 (does not live long enough / temporary dropped), E0515 (returns a reference to a local), E0106 (missing lifetime), E0373 (closure may outlive); when choosing between &T, owned values, Cow, Rc/Arc and clone; or when the user is "fighting the borrow checker" / "brigando com o borrow checker".
---

# Ownership, borrowing, lifetimes

Every value has one owner. `&T` allows many readers, `&mut T` exactly one writer, and a borrow lasts until its **last use**, not until the end of the block. Most borrow errors are fixed by changing *where* something is used or *who* owns it, not by copying it.

Worked, compiler-verified examples for every code below: [references/cookbook.md](references/cookbook.md). Open the matching section before editing.

## Three questions before any edit

1. **Who owns it, and who needs to?** If the callee only reads, it takes `&T`/`&str`/`&[T]`. If it keeps the data, it takes `T`.
2. **How long must the borrow live?** If a reference must outlive its owner, the owner moves out (return `String`, not `&str`) or moves up (declare it in the outer scope).
3. **Who mutates, and when?** Two live `&mut`s, or a `&` and a `&mut`, to the same place at the same time is the whole problem. Split the place, or separate the times.

## Ladder: try in this order

1. **Reorder.** The use that consumes or mutates goes after the last read.
2. **Borrow instead of move.** The signature takes `&T`; loops iterate `&collection`.
3. **Shorten the borrow.** Copy out the small value you need (`let len = v.len();`), or end the borrow in an inner block, then mutate.
4. **Borrow less.** Borrow the field, not `self`; split the struct when two methods fight over different fields.
5. **Disjoint parts.** `split_at_mut`, `slice::get_disjoint_mut` / `HashMap::get_disjoint_mut` (Rust 1.86+), `iter_mut`, or `swap`, instead of two loose `&mut`.
6. **Take, don't move out.** Behind `&mut`, use `Option::take`, `std::mem::take`, or `std::mem::replace`. Behind `&`, use `as_ref` / `as_deref`.
7. **Owned return.** Data created inside a function leaves it as an owner (`String`, `Vec<T>`, a struct).
8. **The right API.** `HashMap::entry` for get-or-insert; `retain` / `extend` instead of mutating while iterating.
9. **Shared ownership, when it is real.** `Rc<T>` on one thread, `Arc<T>` across threads or tasks; mutation inside through `RefCell` / `Mutex` / `RwLock`.
10. **Clone, stated honestly.** Right when the data is small, the clone is an `Rc`/`Arc` handle, or you really need an independent snapshot. Say why in one sentence. Wrong as the first move on an ownership error, which is why mrust refuses to auto-apply it there.

Never: `unsafe` or raw pointers to escape the checker, `Box::leak` / `'static` to silence lifetimes, `Copy` on a type just to make moves go away, or a struct that owns data and holds references into it.

## Code to first move

| Code | Symptom | First move | Cookbook |
|---|---|---|---|
| E0382 | use of moved value | reorder, or borrow (`&x`, `for x in &v`) | §E0382 |
| E0499 | two `&mut` at once | disjoint borrow, `entry`, or sequential scopes | §E0499 |
| E0502 | `&` and `&mut` overlap | finish reading first (collect, copy out), then write | §E0502 |
| E0505 | move while borrowed | last use of the borrow before the move | §E0505 |
| E0506 | assign while borrowed | copy the value out, or assign after the last use | §E0506 |
| E0507 | move out of `&`/`&mut` | `take` / `mem::take` / `mem::replace` / `as_ref` | §E0507 |
| E0596 | mutate through `&` | signature takes `&mut`; binding is `let mut` | §E0596 |
| E0597 | borrowed value does not live long enough | own the result, or move the owner to the outer scope | §E0597 |
| E0716 | temporary dropped while borrowed | bind the temporary (`let guard = m.lock()...`) | §E0716 |
| E0515 | returns a reference to a local | return the owned value | §E0515 |
| E0106 | missing lifetime specifier | tie output to the input it borrows from (`'a`) | §E0106 |
| E0373 | closure may outlive the function | `move` closure, or `thread::scope` | §E0373 |

## Traps that waste attempts

- `let _ = x;` does **not** move or bind `x`; `let _x = x;` does. `let _ = mutex.lock()` drops the guard immediately; `let _guard = ...` keeps it.
- In the same function, a type error hides borrow errors (see `rust-fix-loop`, "Compiler phase order"). Expect new ones after fixing types.
- `if let Some(v) = map.get_mut(k) { return v; } map.insert(..)` is a known checker limitation (E0499), not your logic: use `entry`.
- `for x in v` consumes `v`; `for x in &v` and `for x in &mut v` do not.
- `self.items.iter()` while calling `&mut self` methods: collect what you need first (indices, keys, values), then mutate.
- A method returning `&T` from `&mut self` keeps `self` mutably borrowed while that `&T` lives. Copy out what you need.

## Signatures that prevent errors

| Need | Parameter | Return |
|---|---|---|
| read text | `&str` | `String` if created, `&str` tied to an input if borrowed |
| read a list | `&[T]` | `Vec<T>` if created |
| maybe-modified text | `&str` | `Cow<'_, str>` |
| file paths | `impl AsRef<Path>` | `PathBuf` |
| keep the value | `T` (caller decides to clone or move) | |
| optional field view | | `Option<&T>` via `.as_ref()`, `Option<&str>` via `.as_deref()` |

Async specifics (`Send`, `'static` in `tokio::spawn`, guards across `.await`) live in the `rust-async` skill.
