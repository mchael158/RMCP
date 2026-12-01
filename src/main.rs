//! `mrust serve` speaks MCP over stdio. `mrust serve --transport http` starts streamable HTTP.

mod diagnostics;
mod error;
mod server;
mod toolchain;
mod tools;

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Context;
use rmcp::ServiceExt;
use rmcp::transport::stdio;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService,
    session::local::{LocalSessionManager, SessionConfig},
};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

use crate::server::MrustServer;

enum Transport {
    Stdio,
    Http,
}

struct Serve {
    transport: Transport,
    bind: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();
    let serve = parse_args()?;
    let server = MrustServer::new();
    match serve.transport {
        Transport::Stdio => {
            tracing::info!("mrust on stdio");
            let running = server.serve(stdio()).await.context("stdio MCP")?;
            running.waiting().await.context("stdio session")?;
        }
        Transport::Http => {
            serve_http(server, &serve.bind).await?;
        }
    }
    Ok(())
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let json = std::env::var("MRUST_LOG_JSON").ok().as_deref() == Some("1");
    if json {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .json()
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .with_ansi(false)
            .init();
    }
}

async fn serve_http(server: MrustServer, bind: &str) -> anyhow::Result<()> {
    let addr: SocketAddr = bind
        .parse()
        .with_context(|| format!("invalid bind address: {bind}"))?;
    let cancellation = CancellationToken::new();
    let manager = Arc::new(LocalSessionManager {
        sessions: tokio::sync::RwLock::new(std::collections::HashMap::new()),
        session_config: SessionConfig::default(),
    });
    let config = StreamableHttpServerConfig {
        cancellation_token: cancellation.child_token(),
        stateful_mode: true,
        ..Default::default()
    };
    let service = StreamableHttpService::new(
        move || Ok::<_, std::io::Error>(server.clone()),
        manager,
        config,
    );
    let router = axum::Router::new().nest_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("could not listen on {addr}"))?;
    tracing::info!("mrust streamable HTTP at http://{addr}/mcp");
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            cancellation.cancel();
        })
        .await
        .context("HTTP server")?;
    Ok(())
}

fn parse_args() -> anyhow::Result<Serve> {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "serve".to_string());
    match command.as_str() {
        "-h" | "--help" | "help" => {
            print_help();
            std::process::exit(0);
        }
        "-V" | "--version" => {
            println!("mrust {}", env!("CARGO_PKG_VERSION"));
            std::process::exit(0);
        }
        "serve" => {}
        other => anyhow::bail!("unknown command: {other}. Use `mrust serve`."),
    }

    let mut transport = Transport::Stdio;
    let mut bind = "127.0.0.1:7337".to_string();
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--transport" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--transport needs stdio or http"))?;
                transport = match value.as_str() {
                    "stdio" => Transport::Stdio,
                    "http" => Transport::Http,
                    other => anyhow::bail!("unknown transport: {other}"),
                };
            }
            "--bind" => {
                bind = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--bind needs host:port"))?;
            }
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown argument: {other}"),
        }
    }
    Ok(Serve { transport, bind })
}

fn print_help() {
    println!(
        "\
mrust {version} — Rust toolchain MCP

Usage:
  mrust serve [--transport stdio|http] [--bind 127.0.0.1:7337]

stdio is the default (Cursor and Claude Code). HTTP serves http://<bind>/mcp.
Logs go to stderr. RUST_LOG sets the level; MRUST_LOG_JSON=1 emits JSON.

Cargo sandbox: timeout, cwd locked to the workspace, filtered environment, offline by default.
MRUST_CHECK_TIMEOUT_SECS (90), MRUST_MEMORY_LIMIT_MB (4096, enforced on Unix only).",
        version = env!("CARGO_PKG_VERSION")
    );
}
