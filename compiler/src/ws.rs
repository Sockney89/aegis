//! Minimal RFC 6455 WebSocket transport (no TLS, no compression, no
//! fragmentation) used by the S6 `aegis-daemon` WS server and its
//! client-driven integration tests.
//!
//! SHA-1 (RFC 3174) and base64 (RFC 4648) are implemented inline so the crate
//! keeps its zero-dependency ethos. Frames are single-message text/binary with
//! ping/pong/close handled; the wire protocol is one JSON document per text
//! frame.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{SystemTime, UNIX_EPOCH};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// Hard cap for a single frame payload (defensive against a hostile peer).
const MAX_FRAME: usize = 16 * 1024 * 1024;

// ---------------------------------------------------------------------------
// SHA-1 (RFC 3174)
// ---------------------------------------------------------------------------

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;

    let mut msg = data.to_vec();
    let bitlen = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());

    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for i in 0..80 {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w[i]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, h) in [h0, h1, h2, h3, h4].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&h.to_be_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// base64 (RFC 4648, standard alphabet)
// ---------------------------------------------------------------------------

pub fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// RFC 6455 Sec-WebSocket-Accept value for a client handshake key.
pub fn ws_accept(key: &str) -> String {
    let sum = sha1(format!("{}{}", key, WS_GUID).as_bytes());
    base64_encode(&sum)
}

// ---------------------------------------------------------------------------
// frame codec
// ---------------------------------------------------------------------------

const OP_TEXT: u8 = 0x1;
const OP_BINARY: u8 = 0x2;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

/// A small deterministic xorshift PRNG for mask keys / client nonces.
fn random_bytes(n: usize) -> Vec<u8> {
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E3779B97F4A7C15)
        ^ (std::process::id() as u64).rotate_left(32);
    let mut state = seed.wrapping_mul(0x2545F4914F6CDD1D).wrapping_add(0x9E3779B9);
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.push((state & 0xFF) as u8);
    }
    out
}

fn encode_frame(opcode: u8, payload: &[u8], masked: bool, mask: &[u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | opcode); // FIN | opcode
    let len = payload.len();
    if len <= 125 {
        out.push(if masked { 0x80 | len as u8 } else { len as u8 });
    } else if len <= 0xFFFF {
        out.push(if masked { 0x80 | 126 } else { 126 });
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(if masked { 0x80 | 127 } else { 127 });
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    if masked {
        out.extend_from_slice(mask);
        for (i, b) in payload.iter().enumerate() {
            out.push(b ^ mask[i % 4]);
        }
    } else {
        out.extend_from_slice(payload);
    }
    out
}

// ---------------------------------------------------------------------------
// connection
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Server,
    Client,
}

/// A decoded inbound frame (close frames are consumed by the reader, not
/// surfaced — the reader returns `None` instead).
pub enum Frame {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
}

pub struct WsConn {
    stream: TcpStream,
    send_masked: bool,
    /// Server must see masked frames from clients; a client must see unmasked
    /// frames from the server.
    require_masked: bool,
}

impl WsConn {
    fn new(stream: TcpStream, role: Role) -> WsConn {
        let send_masked = role == Role::Client;
        let require_masked = role == Role::Server;
        WsConn { stream, send_masked, require_masked }
    }

    /// Server side: perform the HTTP Upgrade handshake, returns on success.
    pub fn server_handshake(stream: TcpStream) -> io::Result<WsConn> {
        let mut conn = WsConn::new(stream, Role::Server);
        let mut request = String::new();
        let mut buf = [0u8; 1];
        // read header lines until the blank line
        loop {
            let mut line = String::new();
            let mut done = false;
            while !done {
                let n = conn.stream.read(&mut buf)?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "ws: connection closed during handshake"));
                }
                let c = buf[0] as char;
                line.push(c);
                if line.ends_with("\r\n") {
                    done = true;
                }
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
            request.push_str(&line);
        }
        let mut key: Option<String> = None;
        for line in request.lines() {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("sec-websocket-key") {
                    key = Some(v.trim().to_string());
                }
            }
        }
        let key = key.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "ws: missing Sec-WebSocket-Key"))?;
        let accept = ws_accept(&key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {}\r\n\r\n",
            accept
        );
        conn.stream.write_all(resp.as_bytes())?;
        conn.stream.flush()?;
        Ok(conn)
    }

    /// Client side: perform the HTTP Upgrade handshake, returns on success.
    pub fn client_handshake(mut stream: TcpStream) -> io::Result<WsConn> {
        let key = base64_encode(&random_bytes(16));
        let req = format!(
            "GET / HTTP/1.1\r\n\
             Host: localhost\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n",
            key
        );
        stream.write_all(req.as_bytes())?;
        stream.flush()?;

        let mut response = String::new();
        let mut buf = [0u8; 1];
        loop {
            let n = stream.read(&mut buf)?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "ws: server closed during handshake"));
            }
            response.push(buf[0] as char);
            if response.ends_with("\r\n\r\n") {
                break;
            }
            if response.len() > 8192 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "ws: handshake response too large"));
            }
        }
        if !response.starts_with("HTTP/1.1 101") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("ws: handshake rejected: {}", response.lines().next().unwrap_or("")),
            ));
        }
        let mut accept: Option<String> = None;
        for line in response.lines().skip(1) {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("sec-websocket-accept") {
                    accept = Some(v.trim().to_string());
                }
            }
        }
        let expect = ws_accept(&key);
        match accept {
            Some(a) if a == expect => {}
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("ws: Sec-WebSocket-Accept mismatch (got {:?}, want {})", other, expect),
                ))
            }
        }
        Ok(WsConn::new(stream, Role::Client))
    }

    /// Write one masked (client) or unmasked (server) text frame.
    pub fn send_text(&mut self, text: &str) -> io::Result<()> {
        let mask = {
            let bytes = random_bytes(4);
            [bytes[0], bytes[1], bytes[2], bytes[3]]
        };
        let frame = encode_frame(OP_TEXT, text.as_bytes(), self.send_masked, &mask);
        self.write_all(&frame)
    }

    /// Send a close frame (no payload beyond the status code).
    pub fn send_close(&mut self, code: u16) -> io::Result<()> {
        let mask = {
            let bytes = random_bytes(4);
            [bytes[0], bytes[1], bytes[2], bytes[3]]
        };
        let payload = code.to_be_bytes();
        let frame = encode_frame(OP_CLOSE, &payload, self.send_masked, &mask);
        self.write_all(&frame)
    }

    /// Send a ping frame with the given payload (liveness probe).
    pub fn send_ping(&mut self, payload: &[u8]) -> io::Result<()> {
        self.write_frame(OP_PING, payload)
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream.write_all(bytes)?;
        self.stream.flush()
    }

    /// Reads one message, transparently answering pings and echoing close
    /// frames. Returns `Ok(None)` when the peer sent a close frame (the echoed
    /// close has already been written); the caller should then drop the conn.
    pub fn read_text(&mut self) -> io::Result<Option<String>> {
        loop {
            match self.read_frame()? {
                None => return Ok(None),
                Some(Frame::Ping(payload)) => self.write_frame(OP_PONG, &payload)?,
                Some(Frame::Pong(_)) => {}
                Some(Frame::Binary(_)) => {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "ws: binary frames unsupported"));
                }
                Some(Frame::Text(t)) => return Ok(Some(t)),
            }
        }
    }

    fn write_frame(&mut self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let mask = {
            let b = random_bytes(4);
            [b[0], b[1], b[2], b[3]]
        };
        let frame = encode_frame(opcode, payload, self.send_masked, &mask);
        self.write_all(&frame)
    }

    fn read_frame(&mut self) -> io::Result<Option<Frame>> {
        let mut hdr = [0u8; 2];
        self.read_exact(&mut hdr)?;
        let fin = hdr[0] & 0x80 != 0;
        let rsv = hdr[0] & 0x70;
        let opcode = hdr[0] & 0x0F;
        if rsv != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "ws: RSV bits set (extensions unsupported)"));
        }
        if !fin {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "ws: fragmented frames unsupported"));
        }
        let masked = hdr[1] & 0x80 != 0;
        if masked != self.require_masked {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ws: masking rule violation",
            ));
        }
        let mut len = (hdr[1] & 0x7F) as u64;
        match len {
            126 => {
                let mut b = [0u8; 2];
                self.read_exact(&mut b)?;
                len = u16::from_be_bytes(b) as u64;
            }
            127 => {
                let mut b = [0u8; 8];
                self.read_exact(&mut b)?;
                len = u64::from_be_bytes(b);
            }
            _ => {}
        }
        if len > MAX_FRAME as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "ws: frame too large"));
        }
        let mut mask = [0u8; 4];
        if masked {
            self.read_exact(&mut mask)?;
        }
        let mut payload = vec![0u8; len as usize];
        self.read_exact(&mut payload)?;
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }

        match opcode {
            OP_TEXT => {
                let text = String::from_utf8(payload)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "ws: text frame is not UTF-8"))?;
                Ok(Some(Frame::Text(text)))
            }
            OP_BINARY => Ok(Some(Frame::Binary(payload))),
            OP_PING => Ok(Some(Frame::Ping(payload))),
            OP_PONG => Ok(Some(Frame::Pong(payload))),
            OP_CLOSE => {
                // echo the close frame back; the caller terminates the session
                self.write_frame(OP_CLOSE, &payload)?;
                Ok(None)
            }
            other => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("ws: unsupported opcode {:#x}", other),
            )),
        }
    }
}

impl Read for WsConn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }
}

impl Write for WsConn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_known_vector() {
        assert_eq!(sha1(b"abc"), hex("a9993e364706816aba3e25717850c26c9cd0d89d"));
        assert_eq!(sha1(b""), hex("da39a3ee5e6b4b0d3255bfef95601890afd80709"));
        assert_eq!(
            sha1(b"The quick brown fox jumps over the lazy dog"),
            hex("2fd4e1c67a2d28fced849ee1bb76e7391b93eb12")
        );
    }

    #[test]
    fn base64_known_vector() {
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(b""), "");
    }

    #[test]
    fn rfc6455_accept_vector() {
        // RFC 6455 §1.3: the exact example nonce.
        assert_eq!(ws_accept("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn frame_roundtrip_server_client_set() {
        let bytes = encode_frame(OP_TEXT, b"{\"ok\":true}", true, &[1, 2, 3, 4]);
        // header: FIN|0x1, masked, len 11
        assert_eq!((bytes[0], bytes[1]), (0x81, 0x8B));
        let mut payload = bytes[6..].to_vec();
        for i in 0..payload.len() {
            payload[i] ^= [1, 2, 3, 4][i % 4];
        }
        assert_eq!(&payload, b"{\"ok\":true}");
    }

    fn hex(s: &str) -> [u8; 20] {
        let mut out = [0u8; 20];
        for i in 0..20 {
            out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
        }
        out
    }
}