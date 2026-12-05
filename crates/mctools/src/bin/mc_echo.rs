//! Fake Minecraft backend. Each listener answers status pings and login
//! attempts with a message naming itself, the virtual host from the
//! handshake and the client address it sees. If a PROXY v1/v2 header is
//! present it is honoured, so the lab can verify client IPs end to end.
//!
//! Usage: mc-echo --listen 0.0.0.0:25565=fra-survival --listen 0.0.0.0:25566=fra-creative

use anyhow::Result;
use clap::Parser;
use mctools::*;
use serde_json::json;
use std::net::SocketAddr;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

#[derive(Parser)]
struct Args {
    /// addr=name, repeatable
    #[arg(long = "listen", required = true)]
    listen: Vec<String>,
}

async fn handle(mut s: TcpStream, name: String) -> Result<()> {
    let peer = s.peer_addr()?;
    let proxied = read_proxy_header(&mut s).await?;
    let client = proxied.unwrap_or(peer);
    let (id, payload) = read_packet(&mut s).await?;
    anyhow::ensure!(id == 0, "expected handshake");
    let hs = decode_handshake(&payload)?;
    let host = hs.address.split('\0').next().unwrap_or_default().to_string();
    let text = format!("{name} host={host} client={}", client.ip());
    println!(
        "{}",
        json!({"listener": name, "host": host, "client": client.ip().to_string(), "peer": peer.ip().to_string(),
               "proxy_header": proxied.is_some(), "next_state": hs.next_state})
    );
    match hs.next_state {
        1 => {
            let (_id, _) = read_packet(&mut s).await?; // status request
            let resp = json!({
                "version": {"name": "mc-echo", "protocol": hs.protocol},
                "players": {"max": 0, "online": 0},
                "description": {"text": text},
            });
            let mut p = Vec::new();
            write_string(&mut p, &resp.to_string());
            write_packet(&mut s, 0x00, &p).await?;
            if let Ok((1, ping)) = read_packet(&mut s).await {
                write_packet(&mut s, 0x01, &ping).await?;
            }
        }
        _ => {
            let _ = read_packet(&mut s).await; // login start
            let mut p = Vec::new();
            write_string(&mut p, &json!({"text": text}).to_string());
            write_packet(&mut s, 0x00, &p).await?;
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let mut tasks = JoinSet::new();
    for l in args.listen {
        let (addr, name) = l.split_once('=').expect("--listen addr=name");
        let addr: SocketAddr = addr.parse()?;
        let name = name.to_string();
        let listener = TcpListener::bind(addr).await?;
        eprintln!("mc-echo {name} listening on {addr}");
        tasks.spawn(async move {
            loop {
                let Ok((s, _)) = listener.accept().await else { continue };
                let n = name.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle(s, n.clone()).await {
                        eprintln!("{n}: {e}");
                    }
                });
            }
        });
    }
    // the listeners never return: this only ends when one of them panics
    if let Some(r) = tasks.join_next().await {
        r?;
    }
    Ok(())
}
