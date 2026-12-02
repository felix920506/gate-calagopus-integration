//! Minimal Minecraft Java protocol helpers (handshake, status, login
//! disconnect) and PROXY protocol v1/v2 parsing/encoding.

use anyhow::{bail, Context, Result};
use std::net::{IpAddr, SocketAddr};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub fn write_varint(buf: &mut Vec<u8>, mut v: i32) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v = ((v as u32) >> 7) as i32;
        if v != 0 {
            b |= 0x80;
        }
        buf.push(b);
        if v == 0 {
            break;
        }
    }
}

pub async fn read_varint<R: AsyncRead + Unpin>(r: &mut R) -> Result<i32> {
    let mut out = 0i32;
    for i in 0..5 {
        let b = r.read_u8().await?;
        out |= ((b & 0x7f) as i32) << (7 * i);
        if b & 0x80 == 0 {
            return Ok(out);
        }
    }
    bail!("varint too long")
}

pub fn read_varint_slice(buf: &[u8], pos: &mut usize) -> Result<i32> {
    let mut out = 0i32;
    for i in 0..5 {
        let b = *buf.get(*pos).context("eof in varint")?;
        *pos += 1;
        out |= ((b & 0x7f) as i32) << (7 * i);
        if b & 0x80 == 0 {
            return Ok(out);
        }
    }
    bail!("varint too long")
}

pub fn write_string(buf: &mut Vec<u8>, s: &str) {
    write_varint(buf, s.len() as i32);
    buf.extend_from_slice(s.as_bytes());
}

pub fn read_string_slice(buf: &[u8], pos: &mut usize) -> Result<String> {
    let len = read_varint_slice(buf, pos)? as usize;
    let s = buf.get(*pos..*pos + len).context("eof in string")?;
    *pos += len;
    Ok(String::from_utf8_lossy(s).into_owned())
}

/// Packet = varint(len) + varint(id) + payload
pub fn frame(id: i32, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    write_varint(&mut body, id);
    body.extend_from_slice(payload);
    let mut out = Vec::new();
    write_varint(&mut out, body.len() as i32);
    out.extend(body);
    out
}

pub async fn read_packet<R: AsyncRead + Unpin>(r: &mut R) -> Result<(i32, Vec<u8>)> {
    let len = read_varint(r).await? as usize;
    if len > 2 * 1024 * 1024 {
        bail!("packet too large");
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await?;
    let mut pos = 0;
    let id = read_varint_slice(&body, &mut pos)?;
    Ok((id, body[pos..].to_vec()))
}

pub async fn write_packet<W: AsyncWrite + Unpin>(w: &mut W, id: i32, payload: &[u8]) -> Result<()> {
    w.write_all(&frame(id, payload)).await?;
    Ok(())
}

pub struct Handshake {
    pub protocol: i32,
    pub address: String,
    pub port: u16,
    pub next_state: i32,
}

pub fn encode_handshake(h: &Handshake) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, h.protocol);
    write_string(&mut p, &h.address);
    p.extend_from_slice(&h.port.to_be_bytes());
    write_varint(&mut p, h.next_state);
    p
}

pub fn decode_handshake(payload: &[u8]) -> Result<Handshake> {
    let mut pos = 0;
    let protocol = read_varint_slice(payload, &mut pos)?;
    let address = read_string_slice(payload, &mut pos)?;
    let port = u16::from_be_bytes(payload.get(pos..pos + 2).context("eof in port")?.try_into()?);
    pos += 2;
    let next_state = read_varint_slice(payload, &mut pos)?;
    Ok(Handshake { protocol, address, port, next_state })
}

pub const PROXY_V2_SIG: [u8; 12] = [0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A];

/// Encodes a PROXY v2 header (PROXY command, TCP).
pub fn encode_proxy_v2(src: SocketAddr, dst: SocketAddr) -> Vec<u8> {
    let mut out = PROXY_V2_SIG.to_vec();
    out.push(0x21);
    match (src.ip(), dst.ip()) {
        (IpAddr::V4(s), IpAddr::V4(d)) => {
            out.push(0x11);
            out.extend_from_slice(&12u16.to_be_bytes());
            out.extend_from_slice(&s.octets());
            out.extend_from_slice(&d.octets());
        }
        (s, d) => {
            let to6 = |ip: IpAddr| match ip {
                IpAddr::V4(v) => v.to_ipv6_mapped(),
                IpAddr::V6(v) => v,
            };
            out.push(0x21);
            out.extend_from_slice(&36u16.to_be_bytes());
            out.extend_from_slice(&to6(s).octets());
            out.extend_from_slice(&to6(d).octets());
        }
    }
    out.extend_from_slice(&src.port().to_be_bytes());
    out.extend_from_slice(&dst.port().to_be_bytes());
    out
}

/// Reads a PROXY v1/v2 header if one is present (detected by peeking).
/// Returns the source address it asserts.
pub async fn read_proxy_header(stream: &mut tokio::net::TcpStream) -> Result<Option<SocketAddr>> {
    let mut peek = [0u8; 12];
    let n = stream.peek(&mut peek).await?;
    if n >= 12 && peek == PROXY_V2_SIG {
        let mut hdr = [0u8; 16];
        stream.read_exact(&mut hdr).await?;
        let fam = hdr[13];
        let len = u16::from_be_bytes([hdr[14], hdr[15]]) as usize;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).await?;
        if hdr[12] & 0x0F == 0 {
            return Ok(None); // LOCAL command
        }
        return Ok(match fam >> 4 {
            1 if len >= 12 => Some(SocketAddr::new(
                IpAddr::from([body[0], body[1], body[2], body[3]]),
                u16::from_be_bytes([body[8], body[9]]),
            )),
            2 if len >= 36 => {
                let mut a = [0u8; 16];
                a.copy_from_slice(&body[0..16]);
                Some(SocketAddr::new(IpAddr::from(a), u16::from_be_bytes([body[32], body[33]])))
            }
            _ => None,
        });
    }
    if n >= 6 && &peek[..6] == b"PROXY " {
        let mut line = Vec::new();
        loop {
            let b = stream.read_u8().await?;
            line.push(b);
            if line.ends_with(b"\r\n") || line.len() > 107 {
                break;
            }
        }
        let s = String::from_utf8_lossy(&line);
        let parts: Vec<&str> = s.trim().split(' ').collect();
        if parts.len() >= 6 {
            let ip: IpAddr = parts[2].parse()?;
            let port: u16 = parts[4].parse()?;
            return Ok(Some(SocketAddr::new(ip, port)));
        }
        return Ok(None);
    }
    Ok(None)
}

/// Flattens a chat component (string or object with text/extra) to text.
pub fn component_text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Object(o) => {
            let mut s = o.get("text").and_then(|t| t.as_str()).unwrap_or_default().to_string();
            if let Some(serde_json::Value::Array(extra)) = o.get("extra") {
                for e in extra {
                    s.push_str(&component_text(e));
                }
            }
            s
        }
        serde_json::Value::Array(a) => a.iter().map(component_text).collect(),
        _ => String::new(),
    }
}
