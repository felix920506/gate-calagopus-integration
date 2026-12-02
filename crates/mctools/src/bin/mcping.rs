//! Minecraft status/login probe for the lab.
//!
//! `mcping 10.10.0.11:25565 --host survival.play.example.com` prints the MOTD.
//! `--login` prints the login disconnect reason instead. `--proxy-v2 SRC`
//! prepends a PROXY v2 header claiming SRC (to test proxy-mode gateways).

use anyhow::{bail, Context, Result};
use clap::Parser;
use mctools::*;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::{lookup_host, TcpStream};

#[derive(Parser)]
struct Args {
    addr: String,
    /// Virtual host sent in the handshake (defaults to the address host)
    #[arg(long)]
    host: Option<String>,
    #[arg(long, default_value_t = 770)]
    protocol: i32,
    #[arg(long)]
    login: bool,
    #[arg(long)]
    proxy_v2: Option<SocketAddr>,
    #[arg(long, default_value_t = 5)]
    timeout: u64,
    /// Print the raw JSON response
    #[arg(long)]
    json: bool,
}

async fn run(a: Args) -> Result<String> {
    let dst = lookup_host(&a.addr).await?.next().context("cannot resolve address")?;
    let mut s = TcpStream::connect(dst).await?;
    if let Some(src) = a.proxy_v2 {
        s.write_all(&encode_proxy_v2(src, dst)).await?;
    }
    let host = a.host.clone().unwrap_or_else(|| a.addr.rsplit_once(':').map(|x| x.0).unwrap_or(&a.addr).to_string());
    let hs = Handshake { protocol: a.protocol, address: host, port: dst.port(), next_state: if a.login { 2 } else { 1 } };
    write_packet(&mut s, 0x00, &encode_handshake(&hs)).await?;
    if a.login {
        let mut p = Vec::new();
        write_string(&mut p, "LabPlayer");
        p.extend_from_slice(&[0u8; 16]);
        write_packet(&mut s, 0x00, &p).await?;
        let (id, payload) = read_packet(&mut s).await?;
        if id != 0x00 {
            bail!("unexpected login packet 0x{id:02x}");
        }
        let mut pos = 0;
        let reason = read_string_slice(&payload, &mut pos)?;
        let v: serde_json::Value = serde_json::from_str(&reason).unwrap_or(serde_json::Value::String(reason.clone()));
        return Ok(if a.json { reason } else { component_text(&v) });
    }
    write_packet(&mut s, 0x00, &[]).await?;
    let (id, payload) = read_packet(&mut s).await?;
    if id != 0x00 {
        bail!("unexpected status packet 0x{id:02x}");
    }
    let mut pos = 0;
    let body = read_string_slice(&payload, &mut pos)?;
    if a.json {
        return Ok(body);
    }
    let v: serde_json::Value = serde_json::from_str(&body)?;
    Ok(component_text(&v["description"]))
}

#[tokio::main]
async fn main() {
    let a = Args::parse();
    let t = Duration::from_secs(a.timeout);
    match tokio::time::timeout(t, run(a)).await {
        Ok(Ok(out)) => println!("{out}"),
        Ok(Err(e)) => {
            eprintln!("error: {e:#}");
            std::process::exit(1)
        }
        Err(_) => {
            eprintln!("error: timed out");
            std::process::exit(2)
        }
    }
}
