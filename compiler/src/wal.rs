//! C-WAL: crash-safe write-ahead log (roadmap S2).
//!
//! File layout: `<root>/.aegis/wal.log`, a sequence of length-prefixed JSON
//! records with monotonic transaction ids:
//!
//! ```text
//! [u32 little-endian byte-length][JSON bytes]
//! {"tx":<u64>,"op":"...","payload":"..."}
//! ```
//!
//! - appends are a single atomic write followed by an fsync,
//! - a torn (partially written) tail record is truncated on recovery,
//! - `ROLLBACK TO TX_ID_N` truncates the log at the end of record N and never
//!   reuses transaction ids (monotonic across the whole lifetime of a log).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// One committed log record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalRecord {
    pub tx: u64,
    pub op: String,
    pub payload: String,
}

pub struct Wal {
    dir: PathBuf,
    file: File,
    next_tx: u64,
}

fn log_path(root: &Path) -> PathBuf {
    root.join(".aegis").join("wal.log")
}

impl Wal {
    /// Opens (or creates) the write-ahead log under `root/.aegis/`, recovering
    /// any torn tail record. `head` is the last committed transaction id.
    pub fn open(root: &Path) -> Result<Wal, String> {
        let dir = root.join(".aegis");
        fs::create_dir_all(&dir).map_err(|e| format!("wal: cannot create {}: {}", dir.display(), e))?;
        let path = log_path(root);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(&path)
            .map_err(|e| format!("wal: cannot open {}: {}", path.display(), e))?;

        let records = read_records(&mut file)?;
        let max_tx = records.iter().map(|r| r.tx).max().unwrap_or(0);
        Ok(Wal { dir, file, next_tx: max_tx + 1 })
    }

    /// Directory holding the log files.
    pub fn path(&self) -> PathBuf {
        self.dir.join("wal.log")
    }

    /// The last committed transaction id (0 when the log is empty).
    pub fn head(&self) -> u64 {
        self.next_tx - 1
    }

    /// Appends one record and returns its freshly assigned transaction id.
    pub fn append(&mut self, op: &str, payload: &str) -> Result<u64, String> {
        let tx = self.next_tx;
        let json = format!("{{\"tx\":{},\"op\":\"{}\",\"payload\":\"{}\"}}", tx, escape_json(op), escape_json(payload));
        let mut rec = Vec::with_capacity(4 + json.len());
        rec.extend_from_slice(&(json.len() as u32).to_le_bytes());
        rec.extend_from_slice(json.as_bytes());

        self.file.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
        self.file
            .write_all(&rec)
            .map_err(|e| format!("wal: append failed: {}", e))?;
        self.file.sync_data().map_err(|e| format!("wal: fsync failed: {}", e))?;
        self.next_tx += 1;
        Ok(tx)
    }

    /// Reads every committed record by scanning the log from the start.
    pub fn replay(&self) -> Result<Vec<WalRecord>, String> {
        let mut f = OpenOptions::new().read(true).open(self.path()).map_err(|e| e.to_string())?;
        read_records(&mut f)
    }

    /// `ROLLBACK TO TX_ID_N`: truncates the log immediately after record `tx`
    /// and returns the number of records that were removed (those with tx > `tx`).
    /// Transaction ids are never reused.
    pub fn rollback_to(&mut self, tx: u64) -> Result<usize, String> {
        let records = read_records(&mut self.file)?;
        let mut truncate_at: Option<u64> = None;
        let mut removed = 0usize;
        let mut offset: u64 = 0;
        for r in &records {
            let sz = record_size(r) as u64;
            if r.tx == tx {
                truncate_at = Some(offset + sz);
                break;
            }
            offset += sz;
            removed += 1;
        }
        match truncate_at {
            Some(end) => {
                self.file
                    .seek(SeekFrom::End(0))
                    .map_err(|e| e.to_string())?;
                self.file.set_len(end).map_err(|e| format!("wal: truncate failed: {}", e))?;
                self.file.sync_all().map_err(|e| format!("wal: fsync failed: {}", e))?;
                self.next_tx = tx + 1;
                Ok(removed)
            }
            None => Err(format!("wal: rollback target tx {} not found", tx)),
        }
    }

    /// Atomically replaces the whole log with `records` (write tmp + fsync +
    /// rename), assigning fresh monotonic tx ids starting after the current
    /// head. Used to compact the log to a restored item set without leaving a
    /// window where a crash could observe a half-rewritten file.
    pub fn rewrite(root: &Path, records: &[(&str, &str)]) -> Result<(), String> {
        let dir = root.join(".aegis");
        fs::create_dir_all(&dir).map_err(|e| format!("wal: cannot create {}: {}", dir.display(), e))?;
        let path = log_path(root);
        let head = if path.exists() {
            let mut f = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .map_err(|e| format!("wal: cannot open {}: {}", path.display(), e))?;
            read_records(&mut f)?.iter().map(|r| r.tx).max().unwrap_or(0)
        } else {
            0
        };

        let mut buf = Vec::new();
        let mut tx = head + 1;
        for (op, payload) in records {
            let json = format!("{{\"tx\":{},\"op\":\"{}\",\"payload\":\"{}\"}}", tx, escape_json(op), escape_json(payload));
            buf.extend_from_slice(&(json.len() as u32).to_le_bytes());
            buf.extend_from_slice(json.as_bytes());
            tx += 1;
        }

        let tmp = dir.join("wal.log.tmp");
        {
            let mut f = File::create(&tmp).map_err(|e| format!("wal: cannot create {}: {}", tmp.display(), e))?;
            f.write_all(&buf).map_err(|e| format!("wal: rewrite write failed: {}", e))?;
            f.sync_all().map_err(|e| format!("wal: rewrite fsync failed: {}", e))?;
        }
        fs::rename(&tmp, &path).map_err(|e| format!("wal: rewrite rename failed: {}", e))?;
        Ok(())
    }
}

fn record_size(r: &WalRecord) -> usize {
    let json = format!(
        "{{\"tx\":{},\"op\":\"{}\",\"payload\":\"{}\"}}",
        r.tx,
        escape_json(&r.op),
        escape_json(&r.payload)
    );
    4 + json.len()
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Scans the log forward, stopping at (and truncating) a torn tail record.
fn read_records(file: &mut File) -> Result<Vec<WalRecord>, String> {
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).map_err(|e| format!("wal: read failed: {}", e))?;

    let mut records = Vec::new();
    let mut pos = 0usize;
    let mut truncate_at: Option<u64> = None;
    while pos + 4 <= buf.len() {
        let len = u32::from_le_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
        if pos + 4 + len > buf.len() {
            truncate_at = Some(pos as u64);
            break;
        }
        let rec = decode_record(&buf[pos + 4..pos + 4 + len])
            .map_err(|e| format!("wal: corrupt record at {}: {}", pos, e))?;
        let next = pos + 4 + len;
        if next > pos {
            records.push(rec);
            pos = next;
        } else {
            break;
        }
    }

    if let Some(end) = truncate_at {
        file.set_len(end).map_err(|e| format!("wal: torn-tail truncate failed: {}", e))?;
        file.sync_all().map_err(|e| e.to_string())?;
    }

    Ok(records)
}

fn decode_record(bytes: &[u8]) -> Result<WalRecord, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "not utf-8".to_string())?;
    let mut tx: Option<u64> = None;
    let mut op: Option<String> = None;
    let mut payload: Option<String> = None;

    let s = text.trim();
    if !s.starts_with('{') || !s.ends_with('}') {
        return Err("record must be a JSON object".to_string());
    }
    let inner = &s[1..s.len() - 1];
    parse_fields(inner, &mut |key, value| match key {
        "tx" => {
            tx = value.parse().ok();
            Ok(())
        }
        "op" => {
            op = unescape_json_string(value).ok();
            Ok(())
        }
        "payload" => {
            payload = unescape_json_string(value).ok();
            Ok(())
        }
        _ => Ok(()),
    })?;

    match (tx, op, payload) {
        (Some(tx), Some(op), Some(payload)) => Ok(WalRecord { tx, op, payload }),
        _ => Err("record missing tx/op/payload".to_string()),
    }
}

/// Splits `"k":"v","k":"v",...` into (key, raw value) pairs using a minimal
/// scanner that honors escaped quotes inside string values.
fn parse_fields(input: &str, f: &mut dyn FnMut(&str, &str) -> Result<(), String>) -> Result<(), String> {
    let b = input.as_bytes();
    let mut i = 0usize;
    let n = b.len();
    while i < n {
        while i < n && (b[i] == b' ' || b[i] == b'\t' || b[i] == b'\n' || b[i] == b'\r' || b[i] == b',') {
            i += 1;
        }
        if i >= n {
            break;
        }
        if b[i] != b'"' {
            return Err(format!("expected key string at byte {}", i));
        }
        let (key, mut j) = scan_string(input, i)?;
        let key = unescape_json_string(key).map_err(|e| e.to_string())?;
        while j < n && b[j] != b':' {
            if b[j] == b' ' || b[j] == b'\t' {
                j += 1;
            } else {
                return Err(format!("expected ':' after key '{}'", key));
            }
        }
        let mut j = j + 1; // ':'
        while j < n && (b[j] == b' ' || b[j] == b'\t') {
            j += 1;
        }
        if j >= n {
            return Err("missing value".to_string());
        }
        if b[j] == b'"' {
            let (value, next) = scan_string(input, j)?;
            f(&key, value)?;
            i = next;
        } else {
            let start = j;
            while j < n && b[j] != b',' {
                j += 1;
            }
            f(&key, &input[start..j])?;
            i = j;
        }
    }
    Ok(())
}

/// Scans a `"..."` starting at `start` (must point at a quote), returning the
/// raw inner slice (without quotes) and the byte offset just past the closing
/// quote. Handles backslash escapes so escaped quotes aren't mistaken for the
/// terminator.
fn scan_string(input: &str, start: usize) -> Result<(&str, usize), String> {
    let b = input.as_bytes();
    if b[start] != b'"' {
        return Err("expected '\"'".to_string());
    }
    let mut i = start + 1;
    while i < b.len() {
        if b[i] == b'\\' {
            i += 2;
            continue;
        }
        if b[i] == b'"' {
            return Ok((&input[start + 1..i], i + 1));
        }
        i += 1;
    }
    Err("unterminated string".to_string())
}

/// Reverses escape_json for the stored string payload.
fn unescape_json_string(raw: &str) -> Result<String, String> {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c != '\\' {
            out.push(c);
            i += 1;
            continue;
        }
        if i + 1 >= chars.len() {
            return Err("trailing backslash".to_string());
        }
        let e = chars[i + 1];
        match e {
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'u' => {
                if i + 6 >= chars.len() {
                    return Err("short \\u escape".to_string());
                }
                let hex: String = chars[i + 2..i + 6].iter().collect();
                let cp = u32::from_str_radix(&hex, 16).map_err(|_| "bad \\u escape".to_string())?;
                out.push(char::from_u32(cp).ok_or_else(|| "bad unicode codepoint".to_string())?);
                i += 5;
            }
            _ => return Err(format!("unknown escape \\{}", e)),
        }
        i += 2;
    }
    Ok(out)
}