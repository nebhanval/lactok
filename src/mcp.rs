//! Stdio MCP proxy: forwards JSON-RPC lines to a wrapped server and
//! compresses large text content in its tool results.

use crate::json;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;

pub struct Conf {
    pub lossless: bool,
    pub budget: Option<usize>,
    pub min_bytes: usize,
}

fn json_unescape(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next()? {
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            '/' => out.push('/'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'u' => {
                let hex = |it: &mut std::iter::Peekable<std::str::Chars>| -> Option<u32> {
                    let h: String = (0..4).filter_map(|_| it.next()).collect();
                    if h.len() == 4 {
                        u32::from_str_radix(&h, 16).ok()
                    } else {
                        None
                    }
                };
                let hi = hex(&mut it)?;
                if (0xD800..0xDC00).contains(&hi) {
                    if it.next()? != '\\' || it.next()? != 'u' {
                        return None;
                    }
                    let lo = hex(&mut it)?;
                    out.push(char::from_u32(0x10000 + ((hi - 0xD800) << 10) + (lo.checked_sub(0xDC00)?))?);
                } else {
                    out.push(char::from_u32(hi)?);
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

fn json_escape(s: &str, out: &mut String) {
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
}

fn compress_text(text: &str, conf: &Conf) -> Vec<u8> {
    if conf.lossless {
        crate::lossless::encode(text.as_bytes(), true)
    } else {
        crate::smart::compress(text.as_bytes(), &crate::smart::Opts { budget: conf.budget })
    }
}

/// Rewrite `"text":"..."` values of a JSON-RPC result line. Returns None when
/// nothing was compressed.
pub fn transform(line: &str, conf: &Conf) -> Option<String> {
    let t = line.trim_end();
    if !t.contains("\"result\"") || t.contains("\"isError\":true") || t.contains("\"isError\": true") {
        return None;
    }
    let mut leaves = Vec::new();
    json::leaves(t, &mut leaves, usize::MAX)?;
    let b = t.as_bytes();
    let mut out = String::with_capacity(t.len());
    let mut pos = 0;
    let mut changed = false;
    for l in &leaves {
        if l.e - l.s < conf.min_bytes || l.s < 8 {
            continue;
        }
        let mut k = l.s - 1;
        while k > 0 && (b[k - 1] == b' ' || b[k - 1] == b':') {
            k -= 1;
        }
        if !t[..k].ends_with("\"text\"") {
            continue;
        }
        let Some(raw) = json_unescape(&t[l.s..l.e]) else { continue };
        let comp = compress_text(&raw, conf);
        if comp.len() * 10 >= raw.len() * 9 {
            continue;
        }
        let Ok(cs) = String::from_utf8(comp) else { continue };
        crate::gain::record(
            if conf.lossless { "mcp:lossless" } else { "mcp:smart" },
            raw.len(),
            cs.len(),
            crate::util::est_tokens(&raw),
            crate::util::est_tokens(&cs),
        );
        out.push_str(&t[pos..l.s]);
        json_escape(&cs, &mut out);
        pos = l.e;
        changed = true;
    }
    if !changed {
        return None;
    }
    out.push_str(&t[pos..]);
    Some(out)
}

pub fn run(cmd: &[String], conf: Conf) -> i32 {
    let mut child = match Command::new(&cmd[0]).args(&cmd[1..]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("lactok mcp: cannot start '{}': {}", cmd[0], e);
            return 127;
        }
    };
    let mut child_in = child.stdin.take().unwrap();
    let child_out = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<()>();
    let fwd = thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut r = stdin.lock();
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match r.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if child_in.write_all(&buf).and_then(|_| child_in.flush()).is_err() {
                        break;
                    }
                }
            }
        }
        let _ = tx.send(());
    });
    let stdout = std::io::stdout();
    let mut w = stdout.lock();
    let mut r = BufReader::new(child_out);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let out: Vec<u8> = match std::str::from_utf8(&buf).ok().and_then(|s| transform(s, &conf)) {
                    Some(mut s) => {
                        s.push('\n');
                        s.into_bytes()
                    }
                    None => buf.clone(),
                };
                if w.write_all(&out).and_then(|_| w.flush()).is_err() {
                    break;
                }
            }
        }
    }
    let _ = rx.try_recv();
    drop(fwd);
    child.wait().ok().and_then(|s| s.code()).unwrap_or(1)
}
