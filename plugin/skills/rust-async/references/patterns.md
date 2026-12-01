# Async patterns (Tokio)

Every block is compiled by the Rust tool `plugin/scripts/check-snippets` (editions 2021 and 2024, tokio `full` + tokio-util). `compile_fail` blocks are checked to fail.

## `!Send` value alive across `.await`

```rust,compile_fail
use std::rc::Rc;

async fn tick() {}

pub fn start() {
    tokio::spawn(async {
        let shared = Rc::new(5);
        tick().await;
        println!("{shared}");
    });
}
```

The same trap applies to `drop(shared)`:

```rust,compile_fail
use std::rc::Rc;

async fn tick() {}

pub fn start() {
    tokio::spawn(async {
        let shared = Rc::new(5);
        println!("{shared}");
        drop(shared);
        tick().await;
    });
}
```

A `{ }` block that ends before the `.await` does work:

```rust
use std::rc::Rc;

async fn tick() {}

pub fn start() {
    tokio::spawn(async {
        {
            let shared = Rc::new(5);
            println!("{shared}");
        }
        tick().await;
    });
}
```

When the value is needed after the `.await`, use `Arc`, which is `Send`:

```rust
use std::sync::Arc;

async fn tick() {}

pub fn start() {
    tokio::spawn(async {
        let shared = Arc::new(5);
        tick().await;
        println!("{shared}");
    });
}
```

## std `MutexGuard` across `.await`

```rust,compile_fail
use std::sync::{Arc, Mutex};

async fn save(_value: u64) {}

pub fn start(counter: Arc<Mutex<u64>>) {
    tokio::spawn(async move {
        let mut guard = counter.lock().unwrap();
        *guard += 1;
        save(*guard).await;
    });
}
```

Copy out what you need inside a block, so the guard is gone before the `.await`:

```rust
use std::sync::{Arc, Mutex};

async fn save(_value: u64) {}

pub fn start(counter: Arc<Mutex<u64>>) {
    tokio::spawn(async move {
        let value = {
            let mut guard = counter.lock().unwrap();
            *guard += 1;
            *guard
        };
        save(value).await;
    });
}
```

Trap: an explicit `drop(guard)` before the `.await` is **not** enough (checked on rustc 1.97). The `Send` analysis still sees the binding's scope spanning the `.await`. Use the block above.

```rust,compile_fail
use std::sync::{Arc, Mutex};

async fn save(_value: u64) {}

pub fn start(counter: Arc<Mutex<u64>>) {
    tokio::spawn(async move {
        let mut guard = counter.lock().unwrap();
        *guard += 1;
        let value = *guard;
        drop(guard);
        save(value).await;
    });
}
```

When the lock really must be held across the `.await`, use the async mutex:

```rust
use std::sync::Arc;
use tokio::sync::Mutex;

async fn send(_conn: &mut Vec<u8>, _msg: &[u8]) {}

pub fn start(conn: Arc<Mutex<Vec<u8>>>) {
    tokio::spawn(async move {
        let mut conn = conn.lock().await;
        send(&mut conn, b"one").await;
        send(&mut conn, b"two").await;
    });
}
```

## Spawned task borrows a local

```rust,compile_fail,E0373
pub async fn greet() {
    let name = String::from("ferris");
    let handle = tokio::spawn(async {
        println!("hi {name}");
    });
    handle.await.unwrap();
}
```

```rust
pub async fn greet() {
    let name = String::from("ferris");
    let handle = tokio::spawn(async move {
        println!("hi {name}");
    });
    handle.await.unwrap();
}
```

Share one value with many tasks: clone the `Arc` in its own `let`, *before* `async move`:

```rust
use std::sync::Arc;

pub async fn fan_out(config: Arc<String>) {
    let mut handles = Vec::new();
    for id in 0..3 {
        let config = Arc::clone(&config);
        handles.push(tokio::spawn(async move {
            format!("{id}: {config}")
        }));
    }
    for handle in handles {
        println!("{}", handle.await.unwrap());
    }
}
```

## Run N tasks and collect: `JoinSet`

Failures surface as `JoinError`, and dropping the set aborts whatever is left:

```rust
use tokio::task::JoinSet;

async fn fetch(id: u32) -> Result<String, String> {
    Ok(format!("item {id}"))
}

pub async fn fetch_all(ids: Vec<u32>) -> Vec<Result<String, String>> {
    let mut set = JoinSet::new();
    for id in ids {
        set.spawn(fetch(id));
    }
    let mut results = Vec::new();
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(result) => results.push(result),
            Err(join_error) => results.push(Err(format!("task failed: {join_error}"))),
        }
    }
    results
}
```

## Blocking and CPU work

```rust
use std::path::PathBuf;

pub async fn checksum(path: PathBuf) -> std::io::Result<u64> {
    tokio::task::spawn_blocking(move || {
        let bytes = std::fs::read(&path)?;
        Ok(bytes.iter().map(|b| u64::from(*b)).sum())
    })
    .await
    .expect("checksum task panicked")
}

pub async fn read_config(path: &str) -> std::io::Result<String> {
    tokio::fs::read_to_string(path).await
}
```

## Timeouts

```rust
use std::time::Duration;
use tokio::time::timeout;

async fn call_service() -> Result<String, std::io::Error> {
    Ok("pong".into())
}

pub async fn ping() -> Result<String, String> {
    match timeout(Duration::from_secs(5), call_service()).await {
        Ok(Ok(reply)) => Ok(reply),
        Ok(Err(io)) => Err(format!("service error: {io}")),
        Err(_elapsed) => Err("service timed out after 5s".into()),
    }
}
```

## Graceful shutdown with `select!`

`recv`, `cancelled` and `sleep` are cancel-safe, so losing a race loses nothing:

```rust
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub async fn worker(mut jobs: mpsc::Receiver<String>, shutdown: CancellationToken) -> usize {
    let mut done = 0;
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => break,
            job = jobs.recv() => match job {
                Some(job) => {
                    println!("processing {job}");
                    done += 1;
                }
                None => break,
            },
            _ = tokio::time::sleep(Duration::from_secs(30)) => {
                println!("idle");
            }
        }
    }
    done
}

pub async fn run() {
    let (tx, rx) = mpsc::channel(16);
    let shutdown = CancellationToken::new();
    let handle = tokio::spawn(worker(rx, shutdown.clone()));
    tx.send("a".to_string()).await.unwrap();
    shutdown.cancel();
    let processed = handle.await.unwrap();
    println!("processed {processed}");
}
```

A future that is *not* cancel-safe keeps its progress if it lives outside the loop and is polled by reference:

```rust
use std::time::Duration;

async fn long_download() -> Vec<u8> {
    tokio::time::sleep(Duration::from_millis(50)).await;
    vec![1, 2, 3]
}

pub async fn download_with_progress() -> Vec<u8> {
    let download = long_download();
    tokio::pin!(download);
    loop {
        tokio::select! {
            bytes = &mut download => return bytes,
            _ = tokio::time::sleep(Duration::from_millis(10)) => println!("still downloading"),
        }
    }
}
```

## Async functions in traits

Native `async fn` in a trait works for generics. Spell out the `Send` bound when implementations will be spawned:

```rust
use std::future::Future;

pub trait Store {
    fn get(&self, key: &str) -> impl Future<Output = Option<String>> + Send;
}

pub struct Memory(std::collections::HashMap<String, String>);

impl Store for Memory {
    async fn get(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
}

pub fn spawn_lookup<S: Store + Send + Sync + 'static>(store: std::sync::Arc<S>) {
    tokio::spawn(async move {
        let _ = store.get("k").await;
    });
}
```

For `dyn Store` (runtime polymorphism), native async traits are not dyn-compatible: use the `async-trait` crate or return `Pin<Box<dyn Future<Output = T> + Send + '_>>`.
