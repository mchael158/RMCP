# Ownership cookbook

Every block here is compiled by `plugin/scripts/check-snippets` (a Rust tool) under editions 2021 and 2024. Blocks tagged `compile_fail,E0xxx` are checked to fail with that exact code; untagged blocks are checked to compile. Copy the shape, not the names.

## E0382: use of moved value

A non-`Copy` value moved into a call; the next use sees nothing.

```rust,compile_fail,E0382
fn consume(s: String) -> usize { s.len() }

pub fn total(name: String) -> usize {
    let n = consume(name);
    n + name.len()
}
```

The callee only reads, so it borrows:

```rust
fn measure(s: &str) -> usize { s.len() }

pub fn total(name: String) -> usize {
    let n = measure(&name);
    n + name.len()
}
```

If the callee really must own the value, read what you need **before** the move: `let extra = name.len(); consume(name) + extra`.

### In a loop: `for x in v` consumes `v`

```rust,compile_fail,E0382
pub fn twice(names: Vec<String>) -> usize {
    let mut total = 0;
    for _ in 0..2 {
        for n in names {
            total += n.len();
        }
    }
    total
}
```

```rust
pub fn twice(names: Vec<String>) -> usize {
    let mut total = 0;
    for _ in 0..2 {
        for n in &names {
            total += n.len();
        }
    }
    total
}
```

## E0499: two mutable borrows at once

```rust,compile_fail,E0499
pub fn swap_ends(v: &mut Vec<i32>) {
    let n = v.len();
    let first = &mut v[0];
    let last = &mut v[n - 1];
    std::mem::swap(first, last);
}
```

Ask the collection for disjoint access:

```rust
pub fn swap_ends(v: &mut [i32]) {
    let n = v.len();
    if n >= 2 {
        v.swap(0, n - 1);
    }
}

pub fn add_first_to_last(v: &mut [i32]) {
    let n = v.len();
    // Rust 1.86+. Err when the indices overlap or are out of bounds.
    if let Ok([first, last]) = v.get_disjoint_mut([0, n.wrapping_sub(1)]) {
        *last += *first;
    }
}

pub fn add_halves(v: &mut [i32]) {
    let mid = v.len() / 2;
    let (left, right) = v.split_at_mut(mid);
    for (a, b) in left.iter_mut().zip(right.iter()) {
        *a += *b;
    }
}
```

### Get-or-insert on a map

A known borrow-checker limitation (the returned borrow is considered live on every path):

```rust,compile_fail,E0499
use std::collections::HashMap;

pub fn bucket<'m>(map: &'m mut HashMap<String, Vec<u32>>, key: &str) -> &'m mut Vec<u32> {
    if let Some(v) = map.get_mut(key) {
        return v;
    }
    map.insert(key.to_string(), Vec::new());
    map.get_mut(key).unwrap()
}
```

```rust
use std::collections::HashMap;

pub fn bucket<'m>(map: &'m mut HashMap<String, Vec<u32>>, key: &str) -> &'m mut Vec<u32> {
    map.entry(key.to_string()).or_default()
}
```

## E0502: shared and mutable borrow overlap

Mutating a collection while iterating it:

```rust,compile_fail,E0502
pub fn add_doubles_of_evens(v: &mut Vec<i32>) {
    for x in v.iter() {
        if x % 2 == 0 {
            v.push(x * 2);
        }
    }
}
```

Finish reading, then write:

```rust
pub fn add_doubles_of_evens(v: &mut Vec<i32>) {
    let extra: Vec<i32> = v.iter().filter(|x| *x % 2 == 0).map(|x| x * 2).collect();
    v.extend(extra);
}
```

A `&mut self` call while a field is borrowed:

```rust,compile_fail,E0502
pub struct Inventory {
    items: Vec<String>,
    log: Vec<String>,
}

impl Inventory {
    fn record(&mut self, line: String) {
        self.log.push(line);
    }

    pub fn audit(&mut self) {
        for item in &self.items {
            self.record(format!("saw {item}"));
        }
    }
}
```

Borrow the fields, not the whole `self`:

```rust
pub struct Inventory {
    items: Vec<String>,
    log: Vec<String>,
}

impl Inventory {
    pub fn audit(&mut self) {
        for item in &self.items {
            self.log.push(format!("saw {item}"));
        }
    }
}
```

If the helper must stay a method, make it an associated function over the field: `fn record(log: &mut Vec<String>, line: String)`, called as `Self::record(&mut self.log, ...)`.

## E0505: move out while borrowed

```rust,compile_fail,E0505
pub fn first_len(names: Vec<String>) -> usize {
    let first = &names[0];
    drop(names);
    first.len()
}
```

Last use of the borrow before the move:

```rust
pub fn first_len(names: Vec<String>) -> usize {
    let len = names[0].len();
    drop(names);
    len
}
```

## E0506: assign while borrowed

```rust,compile_fail,E0506
pub fn reset(mut total: i32) -> i32 {
    let before = &total;
    total = 0;
    *before + total
}
```

Copy the small value out instead of holding a reference to it:

```rust
pub fn reset(mut total: i32) -> i32 {
    let before = total;
    total = 0;
    before + total
}
```

## E0507: move out of a borrow

```rust,compile_fail,E0507
pub struct Job {
    pub name: String,
    pub output: Option<String>,
}

pub fn take_output(job: &mut Job) -> Option<String> {
    job.output
}
```

Leave something valid behind:

```rust
pub struct Job {
    pub name: String,
    pub output: Option<String>,
}

pub fn take_output(job: &mut Job) -> Option<String> {
    job.output.take()
}

pub fn take_name(job: &mut Job) -> String {
    std::mem::take(&mut job.name)
}

pub fn rename(job: &mut Job, new: String) -> String {
    std::mem::replace(&mut job.name, new)
}

pub fn peek_output(job: &Job) -> Option<&str> {
    job.output.as_deref()
}
```

Matching on a borrowed enum: match on a reference (`match &self.state`) or use `ref` bindings; move out only with `std::mem::replace(&mut self.state, State::Idle)`.

## E0596: mutation through a shared reference

```rust,compile_fail,E0596
pub fn add_default(v: &Vec<i32>) {
    v.push(0);
}
```

```rust
pub fn add_default(v: &mut Vec<i32>) {
    v.push(0);
}
```

For a local binding, the fix is `let mut x`. Use interior mutability (`Cell`, `RefCell`, `Mutex`) only when shared mutation is the design, not to dodge one `&mut`.

## E0597: borrowed value does not live long enough

A reference to a value created in the loop is stored somewhere that outlives the loop:

```rust,compile_fail,E0597
pub fn shout_into<'a>(lines: &[&str], out: &mut Vec<&'a str>) {
    for line in lines {
        let upper = line.to_uppercase();
        out.push(upper.as_str());
    }
}
```

New data is stored as an owner:

```rust
pub fn shout_into(lines: &[&str], out: &mut Vec<String>) {
    for line in lines {
        out.push(line.to_uppercase());
    }
}
```

The same mistake in a *returned* `Vec<&str>` is reported as E0515 instead (see below); the fix is identical: return `Vec<String>`.

When the owner just sits in the wrong scope, move the owner out, not the reference in:

```rust
pub fn label_len(prefix: &str) -> usize {
    let label = format!("{prefix}-1");
    let view: &str = &label;
    view.len()
}
```

## E0716: temporary dropped while borrowed

A method call on a temporary (here the `MutexGuard`) ends with the statement:

```rust,compile_fail,E0716
use std::sync::Mutex;

pub fn name_len(name: &Mutex<String>) -> usize {
    let view: &str = name.lock().unwrap().as_str();
    view.len()
}
```

Name the temporary. Naming is free and makes the lock scope visible:

```rust
use std::sync::Mutex;

pub fn name_len(name: &Mutex<String>) -> usize {
    let guard = name.lock().unwrap();
    let view: &str = guard.as_str();
    view.len()
}
```

## E0515: returning a reference to a local

```rust,compile_fail,E0515
pub fn greeting(name: &str) -> &str {
    let text = format!("hello, {name}");
    &text
}
```

```rust
pub fn greeting(name: &str) -> String {
    format!("hello, {name}")
}
```

If the result is *sometimes* the input unchanged, `Cow` avoids the allocation:

```rust
use std::borrow::Cow;

pub fn normalize(name: &str) -> Cow<'_, str> {
    if name.contains(' ') {
        Cow::Owned(name.replace(' ', "_"))
    } else {
        Cow::Borrowed(name)
    }
}
```

## E0106: missing lifetime specifier

Two borrowed inputs, so elision cannot pick one:

```rust,compile_fail,E0106
pub fn longer(a: &str, b: &str) -> &str {
    if a.len() >= b.len() { a } else { b }
}
```

```rust
pub fn longer<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.len() >= b.len() { a } else { b }
}
```

A struct that borrows carries the lifetime; the owner lives outside it:

```rust,compile_fail,E0106
pub struct Parser {
    input: &str,
    pos: usize,
}
```

```rust
pub struct Parser<'src> {
    input: &'src str,
    pos: usize,
}

impl<'src> Parser<'src> {
    pub fn new(input: &'src str) -> Self {
        Self { input, pos: 0 }
    }

    pub fn rest(&self) -> &'src str {
        &self.input[self.pos..]
    }
}
```

If the struct should own the text (it outlives the source, or crosses threads), store `String` and drop the lifetime.

## E0373: closure may outlive the current function

```rust,compile_fail,E0373
use std::thread;

pub fn announce(msg: String) -> thread::JoinHandle<()> {
    thread::spawn(|| println!("{msg}"))
}
```

```rust
use std::thread;

pub fn announce(msg: String) -> thread::JoinHandle<()> {
    thread::spawn(move || println!("{msg}"))
}
```

To *borrow* locals from threads without `move` or `Arc`, use a scope that joins before returning:

```rust
use std::thread;

pub fn parallel_sum(data: &[u64]) -> u64 {
    let (left, right) = data.split_at(data.len() / 2);
    thread::scope(|s| {
        let a = s.spawn(|| left.iter().sum::<u64>());
        let b = s.spawn(|| right.iter().sum::<u64>());
        a.join().unwrap() + b.join().unwrap()
    })
}
```

## Shared ownership done right

Many owners across threads, with mutation behind a lock. Cloning an `Arc` copies a pointer, which is the honest kind of clone:

```rust
use std::sync::{Arc, Mutex};
use std::thread;

pub fn count_in_parallel(workers: usize) -> u64 {
    let counter = Arc::new(Mutex::new(0_u64));
    let handles: Vec<_> = (0..workers)
        .map(|_| {
            let counter = Arc::clone(&counter);
            thread::spawn(move || *counter.lock().unwrap() += 1)
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    let total = *counter.lock().unwrap();
    total
}
```

## Self-referential data: use indices

A struct cannot own a `Vec` and also hold references into it. Store indices (or keys) and look them up:

```rust
pub struct Graph {
    names: Vec<String>,
    edges: Vec<(usize, usize)>,
}

impl Graph {
    pub fn add(&mut self, name: &str) -> usize {
        self.names.push(name.to_string());
        self.names.len() - 1
    }

    pub fn link(&mut self, from: usize, to: usize) {
        self.edges.push((from, to));
    }

    pub fn neighbors(&self, node: usize) -> impl Iterator<Item = &str> + '_ {
        self.edges
            .iter()
            .filter(move |(from, _)| *from == node)
            .map(|(_, to)| self.names[*to].as_str())
    }
}
```
