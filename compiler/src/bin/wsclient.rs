//! aegis-ws: thin RFC 6455 WS client for `aegis-daemon` compile sessions.
//!
//! Connects to a running daemon, forwards every JSON-lines chunk read from
//! stdin (or a file) as one masked text frame, and prints each report frame
//! to stdout as it arrives. The connection is kept open across the server's
//! live repair loop: an EoS failure leaves the session alive, so a fix can be
//! streamed and re-EoS'd over the same connection, and stdin-driven.
//!
//! Usage: aegis-ws <addr> [chunks.jsonl]
//!        aegis-ws 127.0.0.1:8787 < draft.jsonl
//!
//! Stdout carries only the report frames; status goes to stderr.

#![allow(dead_code)]

#[path = "../ws.rs"]
mod ws;

use std::io::{self, BufRead};
use std::net::TcpStream;
use std::process::exit;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut addr: Option<String> = None;
    let mut input_file: Option<String> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("usage: aegis-ws <addr> [chunks.jsonl]");
                println!("RFC 6455 WS client for aegis-daemon; one stdin line per text frame.");
                return;
            }
            s if s.starts_with('-') => {
                eprintln!("aegis-ws: unknown option: {}", s);
                exit(2);
            }
            _ => {
                if addr.is_none() {
                    addr = Some(arg);
                } else if input_file.is_none() {
                    input_file = Some(arg);
                } else {
                    eprintln!("aegis-ws: too many arguments");
                    exit(2);
                }
            }
        }
    }
    let Some(addr) = addr else {
        eprintln!("usage: aegis-ws <addr> [chunks.jsonl]");
        exit(2);
    };

    let stream = TcpStream::connect(&addr).unwrap_or_else(|e| {
        eprintln!("aegis-ws: connect {}: {}", addr, e);
        exit(1);
    });
    let mut conn = ws::WsConn::client_handshake(stream).unwrap_or_else(|e| {
        eprintln!("aegis-ws: handshake: {}", e);
        exit(1);
    });
    eprintln!("aegis-ws: connected to {}", addr);

    let mut reader: Box<dyn BufRead> = match &input_file {
        Some(p) => match std::fs::File::open(p) {
            Ok(f) => Box::new(io::BufReader::new(f)),
            Err(e) => {
                eprintln!("aegis-ws: cannot open '{}': {}", p, e);
                exit(2);
            }
        },
        None => Box::new(io::BufReader::new(io::stdin())),
    };

    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                eprintln!("aegis-ws: read error: {}", e);
                exit(1);
            }
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Err(e) = conn.send_text(trimmed) {
            eprintln!("aegis-ws: send: {}", e);
            exit(1);
        }
        // The daemon answers with exactly one report frame per request, and
        // closes only after a successful EoS; drain the close (and any extra
        // done-reports) in that case.
        match conn.read_text() {
            Ok(Some(text)) => {
                println!("{}", text);
                if text.contains("\"ok\": true") && text.contains("\"phase\": \"done\"") {
                    drain_to_close(&mut conn);
                    return;
                }
            }
            Ok(None) => return,
            Err(e) => {
                eprintln!("aegis-ws: read: {}", e);
                drain_to_close(&mut conn);
                return;
            }
        }
    }

    if let Err(e) = conn.send_close(1000) {
        eprintln!("aegis-ws: close: {}", e);
    }
    drain_to_close(&mut conn);
}

fn drain_to_close(conn: &mut ws::WsConn) {
    loop {
        match conn.read_text() {
            Ok(Some(text)) => println!("{}", text),
            Ok(None) => break,
            Err(e) => {
                eprintln!("aegis-ws: read: {}", e);
                break;
            }
        }
    }
}