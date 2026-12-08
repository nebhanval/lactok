//! Lossless notation: encoder, decoder and round-trip verification.
//!
//! Grammar (one directive per line):
//!   @lactok 1 [nonl] [doc] [verbatim] [hex]
//!   @head|@gap|@tail <esc>          document framing (doc flag)
//!   @schema<id><sep><skeleton>      template; § marks a slot; hoisted constants inline
//!   @cols<id> <i><mode> ...         per-slot modes: r d[w] t<fmt> q<start>,<step>[,w]
//!   @<id>[*<n>][<sep><cells>]       row (header omitted when template unchanged)
//!   <cells>                         row of the current template
//!   @.<esc>                         literal unit

use crate::core::{analyze, Kind, NONE};
use crate::json;
use crate::util::*;
use std::collections::HashMap;

#[derive(Clone, Copy)]
enum Mode {
    Plain,
    Repeat,
    Delta(usize),
    Time(TimeFmt),
    Seq(i64, i64, usize),
}

struct Slot {
    orig: usize,
    mode: Mode,
}

struct TEnc {
    pieces: Vec<String>,
    slots: Vec<Slot>,
    sep: u8,
    reject: bool,
    has_seq: bool,
}

const SEPS: [u8; 8] = [b' ', b'|', b'\t', b';', b'~', b'^', 0x1f, 0x1e];

fn choose_mode(cells: &[&str]) -> (Mode, usize) {
    let n = cells.len();
    let m = n.min(512);
    let scale = |c: usize| c * n / m;
    let samp = &cells[..m];
    let ests: Vec<usize> = samp.iter().map(|c| est_tokens(c)).collect();
    let plain: usize = ests.iter().sum();
    let mut best = (Mode::Plain, scale(plain));
    let mut rep = 0;
    let mut prev = "";
    for (c, e) in samp.iter().zip(&ests) {
        if *c != prev {
            rep += (*e).max(1);
        }
        prev = c;
    }
    if scale(rep) < best.1 {
        best = (Mode::Repeat, scale(rep));
    }
    if let Some((vals, w)) = int_column(cells) {
        if n >= 3 {
            let step = vals[1] - vals[0];
            if step != 0 && vals.windows(2).all(|p| p[1] - p[0] == step) {
                return (Mode::Seq(vals[0], step, w), 0);
            }
        }
        let mut prev = 0;
        let mut cost = 0;
        for &v in &vals[..m] {
            if v != prev {
                cost += est_tokens(&fmt_delta(v - prev));
            }
            prev = v;
        }
        if scale(cost) < best.1 {
            best = (Mode::Delta(w), scale(cost));
        }
    }
    if let Some(f) = TimeFmt::detect(cells[0]) {
        let mut buf = String::new();
        let mut vals = Vec::with_capacity(m);
        let mut ok = true;
        for (i, c) in cells.iter().enumerate() {
            match f.parse(c) {
                Some(v) => {
                    buf.clear();
                    f.format_into(v, &mut buf);
                    if buf != *c {
                        ok = false;
                        break;
                    }
                    if i < m {
                        vals.push(v);
                    }
                }
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            let mut prev = 0;
            let mut cost = 0;
            for &v in &vals {
                if v != prev {
                    cost += est_tokens(&fmt_delta(v - prev));
                }
                prev = v;
            }
            if scale(cost) < best.1 {
                best = (Mode::Time(f), scale(cost));
            }
        }
    }
    best
}
fn mode_spec(m: &Mode) -> Option<String> {
    match m {
        Mode::Plain => None,
        Mode::Repeat => Some("r".into()),
        Mode::Delta(w) => Some(if *w == 0 { "d".into() } else { format!("d{}", w) }),
        Mode::Time(f) => Some(f.spec()),
        Mode::Seq(a, s, w) => Some(if *w == 0 { format!("q{},{}", a, s) } else { format!("q{},{},{}", a, s, w) }),
    }
}

fn esc_cell(c: &str, first: bool, out: &mut String) {
    if c.starts_with('\\') || (first && c.starts_with('@')) {
        out.push('\\');
    }
    out.push_str(c);
}

pub enum Frame<'a> {
    Lines { nonl: bool },
    Doc { head: &'a str, gap: &'a str, tail: &'a str },
}

pub fn split_units(text: &str) -> (Vec<&str>, Frame<'_>) {
    if text.len() >= 200 {
        if let Some(el) = json::find_records(text) {
            let gap = &text[el[0].1..el[1].0];
            if el.windows(2).all(|w| &text[w[0].1..w[1].0] == gap) {
                let units = el.iter().map(|&(s, e)| &text[s..e]).collect();
                let head = &text[..el[0].0];
                let tail = &text[el[el.len() - 1].1..];
                return (units, Frame::Doc { head, gap, tail });
            }
        }
    }
    let nonl = !text.ends_with('\n');
    let body = if nonl { text } else { &text[..text.len() - 1] };
    (body.split('\n').collect(), Frame::Lines { nonl })
}

fn build_enc(p: &crate::core::Parsed, ti: usize, kind: Kind) -> TEnc {
    let t = &p.tpls[ti];
    let ns = t.nslots();
    let mut const_val: Vec<Option<&str>> = Vec::with_capacity(ns);
    let mut modes: Vec<(Mode, usize)> = Vec::new();
    let mut cols: Vec<Vec<&str>> = Vec::new();
    for j in 0..ns {
        let cells: Vec<&str> = t.units.iter().map(|&u| p.cell(u as usize, j)).collect();
        if cells.iter().all(|c| *c == cells[0]) {
            const_val.push(Some(cells[0]));
        } else {
            const_val.push(None);
            modes.push(choose_mode(&cells));
            cols.push(cells);
        }
    }
    let mut pieces = Vec::new();
    let mut cur = t.pieces[0].clone();
    let mut slots = Vec::new();
    for j in 0..ns {
        match const_val[j] {
            Some(v) => {
                cur.push_str(v);
                cur.push_str(&t.pieces[j + 1]);
            }
            None => {
                pieces.push(std::mem::take(&mut cur));
                cur = t.pieces[j + 1].clone();
                slots.push(Slot { orig: j, mode: modes[slots.len()].0 });
            }
        }
    }
    pieces.push(cur);
    let has_seq = slots.iter().any(|s| matches!(s.mode, Mode::Seq(..)));
    let mut cands: Vec<u8> = Vec::new();
    if let Kind::Csv(d) = kind {
        cands.push(d);
    }
    cands.extend_from_slice(&SEPS);
    let mut sep = 0u8;
    for &c in &cands {
        let ch = c as char;
        let clash = slots.iter().zip(cols.iter()).any(|(s, cells)| {
            matches!(s.mode, Mode::Plain | Mode::Repeat) && cells.iter().any(|x| x.contains(ch))
        });
        if !clash {
            sep = c;
            break;
        }
    }
    let mut reject = sep == 0;
    if !reject {
        let skel: usize = pieces.iter().map(|s| est_tokens(s)).sum::<usize>() + 4;
        let rows: usize = modes.iter().map(|m| m.1).sum::<usize>() + t.units.len() * 2;
        let ls = t.units.len().min(64);
        let lit: usize = t.units[..ls].iter().map(|&u| est_tokens(p.units[u as usize])).sum::<usize>() * t.units.len() / ls;
        reject = skel + rows >= lit;
    }
    TEnc { pieces, slots, sep: if sep == 0 { b' ' } else { sep }, reject, has_seq }
}

struct EState {
    prev_s: Vec<String>,
    prev_i: Vec<i64>,
}

fn encode_structured(text: &str) -> String {
    let (units, frame) = split_units(text);
    encode_units(&units, frame, None, text.len() / 2)
}

fn encode_mixed(input: &[u8]) -> Option<String> {
    if !input.contains(&b'\n') {
        return None;
    }
    let nonl = !input.ends_with(b"\n");
    let body = if nonl { input } else { &input[..input.len() - 1] };
    let raw_lines: Vec<&[u8]> = body.split(|&b| b == b'\n').collect();
    let mut units: Vec<&str> = Vec::with_capacity(raw_lines.len());
    let mut hex_lines: Vec<Option<&[u8]>> = Vec::with_capacity(raw_lines.len());
    let mut non_utf8 = 0usize;
    for raw in raw_lines {
        match std::str::from_utf8(raw) {
            Ok(s) => {
                units.push(s);
                hex_lines.push(None);
            }
            Err(_) => {
                non_utf8 += 1;
                units.push("");
                hex_lines.push(Some(raw));
            }
        }
    }
    if non_utf8 * 4 >= units.len().max(1) {
        return None;
    }
    Some(encode_units(&units, Frame::Lines { nonl }, Some(&hex_lines), input.len() / 2))
}

fn extract_prefixes(units: &[&str]) -> Vec<String> {
    if units.len() < 4 || units.iter().any(|u| u.contains(PH)) {
        return Vec::new();
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for u in units {
        let mut pos = 0;
        while let Some(rel) = u[pos..].find("http") {
            let s = pos + rel;
            let rest = &u[s..];
            let scheme = if rest.starts_with("https://") {
                8
            } else if rest.starts_with("http://") {
                7
            } else {
                pos = s + 4;
                continue;
            };
            let after_scheme = &rest[scheme..];
            if let Some(s1) = after_scheme.find('/') {
                let after_host = &after_scheme[s1 + 1..];
                if let Some(s2) = after_host.find('/') {
                    let end = scheme + s1 + 1 + s2 + 1;
                    let cand = &rest[..end];
                    if cand.len() >= 16 && !cand.contains('"') && !cand.contains('\\') && !cand.contains('\n') {
                        *counts.entry(cand).or_insert(0) += 1;
                    }
                    pos = s + end;
                    continue;
                }
            }
            pos = s + scheme;
        }
    }
    let mut cands: Vec<(&str, usize, usize)> = counts
        .into_iter()
        .filter_map(|(p, c)| {
            let gain = (p.len().saturating_sub(2)) * c;
            if c >= 6 && gain > p.len() + 12 {
                Some((p, c, gain))
            } else {
                None
            }
        })
        .collect();
    cands.sort_by(|a, b| b.2.cmp(&a.2).then(b.0.len().cmp(&a.0.len())));
    let mut out: Vec<String> = Vec::new();
    for (p, _, _) in cands {
        if out.len() >= 16 {
            break;
        }
        if !out.iter().any(|x| x.starts_with(p) || p.starts_with(x.as_str())) {
            out.push(p.to_string());
        }
    }
    out
}

fn subst_prefixes(s: &str, prefixes: &[String], out: &mut String) {
    if prefixes.is_empty() || !s.contains("http") {
        out.push_str(s);
        return;
    }
    let mut i = 0;
    let b = s.as_bytes();
    while i < b.len() {
        if b[i] == b'h' && (s[i..].starts_with("https://") || s[i..].starts_with("http://")) {
            let mut matched = None;
            for (idx, p) in prefixes.iter().enumerate() {
                if s[i..].starts_with(p.as_str()) {
                    matched = Some((idx, p.len()));
                    break;
                }
            }
            if let Some((idx, len)) = matched {
                out.push(PH);
                out.push(char::from_digit(idx as u32, 16).unwrap());
                i += len;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
}

fn expand_prefixes(s: &str, prefixes: &[String]) -> String {
    if prefixes.is_empty() || !s.contains(PH) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == PH {
            if let Some(&nx) = it.peek() {
                if let Some(d) = nx.to_digit(16) {
                    if let Some(p) = prefixes.get(d as usize) {
                        it.next();
                        out.push_str(p);
                        continue;
                    }
                }
            }
        }
        out.push(c);
    }
    out
}

fn encode_units(units: &[&str], frame: Frame<'_>, hex_lines: Option<&[Option<&[u8]>]>, cap: usize) -> String {
    let kind = crate::core::detect_kind_opts(units, matches!(frame, Frame::Doc { .. }), false);
    let force = if matches!(kind, Kind::Csv(_) | Kind::Table) { 1 } else { 0 };
    let p = analyze(units, kind, force);
    let n = units.len();
    let prefixes = if matches!(kind, Kind::Json | Kind::Log) { extract_prefixes(units) } else { Vec::new() };
    let encs: Vec<TEnc> = (0..p.tpls.len()).map(|i| build_enc(&p, i, kind)).collect();
    let mut out = String::with_capacity(cap);
    out.push_str("@lactok 1");
    match &frame {
        Frame::Lines { nonl } => {
            if *nonl {
                out.push_str(" nonl");
            }
            out.push('\n');
        }
        Frame::Doc { head, gap, tail } => {
            out.push_str(" doc\n");
            for (tag, s) in [("@head ", head), ("@gap ", gap), ("@tail ", tail)] {
                out.push_str(tag);
                esc(s, false, &mut out);
                out.push('\n');
            }
        }
    }
    for (idx, pf) in prefixes.iter().enumerate() {
        out.push_str(&format!("@p{} ", char::from_digit(idx as u32, 16).unwrap()));
        esc(pf, false, &mut out);
        out.push('\n');
    }
    let mut tmp_cell = String::new();
    let mut defined = vec![false; encs.len()];
    let mut st: Vec<EState> = encs
        .iter()
        .map(|e| EState { prev_s: vec![String::new(); e.slots.len()], prev_i: vec![0; e.slots.len()] })
        .collect();
    let mut cur: Option<usize> = None;
    let mut row = String::new();
    let mut u = 0;
    while u < n {
        if let Some(hl) = hex_lines {
            if let Some(raw) = hl[u] {
                out.push_str("@h");
                for &b in raw {
                    out.push_str(&format!("{:02x}", b));
                }
                out.push('\n');
                cur = None;
                u += 1;
                continue;
            }
        }
        let t = p.tid[u];
        if t == NONE || encs[t as usize].reject {
            out.push_str("@.");
            if prefixes.is_empty() {
                esc(units[u], false, &mut out);
            } else {
                tmp_cell.clear();
                subst_prefixes(units[u], &prefixes, &mut tmp_cell);
                esc(&tmp_cell, false, &mut out);
            }
            out.push('\n');
            cur = None;
            u += 1;
            continue;
        }
        let t = t as usize;
        let e = &encs[t];
        if !defined[t] {
            defined[t] = true;
            out.push_str(&format!("@schema{}", t));
            out.push(e.sep as char);
            for (i, pc) in e.pieces.iter().enumerate() {
                if i > 0 {
                    out.push(PH);
                }
                esc(pc, true, &mut out);
            }
            out.push('\n');
            let specs: Vec<String> =
                e.slots.iter().enumerate().filter_map(|(i, s)| mode_spec(&s.mode).map(|m| format!("{}{}", i, m))).collect();
            if !specs.is_empty() {
                out.push_str(&format!("@cols{} {}\n", t, specs.join(" ")));
            }
        }
        let mut r = 1;
        if !e.has_seq {
            let tpl = &p.tpls[t];
            while u + r < n && p.tid[u + r] == t as u32 && (0..tpl.nslots()).all(|j| p.cell(u + r, j) == p.cell(u, j)) {
                r += 1;
            }
        }
        row.clear();
        let mut first = true;
        for (si, s) in e.slots.iter().enumerate() {
            if matches!(s.mode, Mode::Seq(..)) {
                continue;
            }
            if !first {
                row.push(e.sep as char);
            }
            let c = p.cell(u, s.orig);
            let stt = &mut st[t];
            match s.mode {
                Mode::Plain => {
                    if prefixes.is_empty() {
                        esc_cell(c, first, &mut row);
                    } else {
                        tmp_cell.clear();
                        subst_prefixes(c, &prefixes, &mut tmp_cell);
                        esc_cell(&tmp_cell, first, &mut row);
                    }
                }
                Mode::Repeat => {
                    if c != stt.prev_s[si] {
                        if c.is_empty() {
                            row.push('\\');
                        } else if prefixes.is_empty() {
                            esc_cell(c, first, &mut row);
                        } else {
                            tmp_cell.clear();
                            subst_prefixes(c, &prefixes, &mut tmp_cell);
                            esc_cell(&tmp_cell, first, &mut row);
                        }
                    }
                    stt.prev_s[si].clear();
                    stt.prev_s[si].push_str(c);
                }
                Mode::Delta(_) => {
                    let v = int_cell(c).map(|x| x.0).unwrap_or(0);
                    if v != stt.prev_i[si] {
                        push_delta(&mut row, v - stt.prev_i[si]);
                    }
                    stt.prev_i[si] = v;
                }
                Mode::Time(f) => {
                    let v = f.parse(c).unwrap_or(0);
                    if v != stt.prev_i[si] {
                        push_delta(&mut row, v - stt.prev_i[si]);
                    }
                    stt.prev_i[si] = v;
                }
                Mode::Seq(..) => {}
            }
            first = false;
        }
        let k = e.slots.iter().filter(|s| !matches!(s.mode, Mode::Seq(..))).count();
        if cur != Some(t) || r > 1 {
            out.push_str(&format!("@{}", t));
            if r > 1 {
                out.push_str(&format!("*{}", r));
            }
            if k > 0 {
                out.push(e.sep as char);
            }
        }
        out.push_str(&row);
        out.push('\n');
        cur = Some(t);
        u += r;
    }
    out
}

// ---------------------------------------------------------------------------
// Decoder
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum DMode {
    Plain,
    Repeat,
    Delta(usize),
    Time(TimeFmt),
    Seq(i64, i64, usize),
}

struct DTpl {
    pieces: Vec<String>,
    sep: char,
    modes: Vec<DMode>,
    prev_s: Vec<String>,
    prev_i: Vec<i64>,
    count: i64,
}

fn parse_mode(s: &str) -> Result<DMode, String> {
    let bad = || format!("bad mode '{}'", s);
    match s.as_bytes().first() {
        Some(b'r') if s.len() == 1 => Ok(DMode::Repeat),
        Some(b'd') => Ok(DMode::Delta(if s.len() == 1 { 0 } else { s[1..].parse().map_err(|_| bad())? })),
        Some(b't') => TimeFmt::from_spec(s).map(DMode::Time).ok_or_else(bad),
        Some(b'q') => {
            let parts: Vec<&str> = s[1..].split(',').collect();
            if parts.len() < 2 || parts.len() > 3 {
                return Err(bad());
            }
            let a = parts[0].parse().map_err(|_| bad())?;
            let st = parts[1].parse().map_err(|_| bad())?;
            let w = if parts.len() == 3 { parts[2].parse().map_err(|_| bad())? } else { 0 };
            Ok(DMode::Seq(a, st, w))
        }
        _ => Err(bad()),
    }
}

fn parse_skel(s: &str) -> Result<Vec<String>, String> {
    let mut pieces = Vec::new();
    let mut cur = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            PH => pieces.push(std::mem::take(&mut cur)),
            '\\' => match it.next() {
                Some('\\') => cur.push('\\'),
                Some('n') => cur.push('\n'),
                Some('r') => cur.push('\r'),
                Some('p') => cur.push(PH),
                _ => return Err("bad escape in schema".into()),
            },
            c => cur.push(c),
        }
    }
    pieces.push(cur);
    Ok(pieces)
}

fn split_id(s: &str) -> Result<(usize, &str), String> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let id = s[..end].parse::<usize>().map_err(|_| "bad id".to_string())?;
    Ok((id, &s[end..]))
}

pub fn decode(data: &[u8]) -> Result<Vec<u8>, String> {
    let text = std::str::from_utf8(data).map_err(|_| "input is not UTF-8".to_string())?;
    let nl = text.find('\n').unwrap_or(text.len());
    let header = &text[..nl];
    let rest = if nl < text.len() { &text[nl + 1..] } else { "" };
    let mut hw = header.split(' ');
    if hw.next() != Some("@lactok") || hw.next() != Some("1") {
        return Err("not a lactok stream".into());
    }
    let flags: Vec<&str> = hw.collect();
    if flags.contains(&"verbatim") {
        return Ok(rest.as_bytes().to_vec());
    }
    if flags.contains(&"hex") {
        let h: Vec<u8> = rest.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        return decode_hex(&h);
    }
    let nonl = flags.contains(&"nonl");
    let doc = flags.contains(&"doc");
    let mut lines = rest.split('\n').collect::<Vec<_>>();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let mut li = 0;
    let (mut head, mut gap, mut tail) = (String::new(), String::new(), String::new());
    if doc {
        for (tag, dst) in [("@head ", &mut head), ("@gap ", &mut gap), ("@tail ", &mut tail)] {
            let l = lines.get(li).ok_or("missing doc frame")?;
            *dst = unesc(l.strip_prefix(tag).ok_or("bad doc frame")?)?;
            li += 1;
        }
    }
    let mut tpls: HashMap<usize, DTpl> = HashMap::new();
    let mut prefixes: Vec<String> = Vec::new();
    let mut units: Vec<Vec<u8>> = Vec::new();
    let mut cur: Option<usize> = None;
    while li < lines.len() {
        let l = lines[li];
        li += 1;
        if let Some(r) = l.strip_prefix("@p") {
            let sp = r.find(' ').ok_or("bad prefix")?;
            let idx = usize::from_str_radix(&r[..sp], 16).map_err(|_| "bad prefix id")?;
            if idx != prefixes.len() {
                return Err("out-of-order prefix".into());
            }
            prefixes.push(unesc(&r[sp + 1..])?);
        } else if let Some(r) = l.strip_prefix("@schema") {
            let (id, r) = split_id(r)?;
            let sep = r.chars().next().ok_or("empty schema")?;
            let pieces = parse_skel(&r[sep.len_utf8()..])?;
            let ns = pieces.len() - 1;
            tpls.insert(
                id,
                DTpl { pieces, sep, modes: vec![DMode::Plain; ns], prev_s: vec![String::new(); ns], prev_i: vec![0; ns], count: 0 },
            );
        } else if let Some(r) = l.strip_prefix("@cols") {
            let (id, r) = split_id(r)?;
            let t = tpls.get_mut(&id).ok_or("cols before schema")?;
            for ent in r.split(' ').filter(|s| !s.is_empty()) {
                let (i, m) = split_id(ent)?;
                *t.modes.get_mut(i).ok_or("cols index")? = parse_mode(m)?;
            }
        } else if let Some(r) = l.strip_prefix("@.") {
            let s = unesc(r)?;
            units.push(expand_prefixes(&s, &prefixes).into_bytes());
            cur = None;
        } else if let Some(r) = l.strip_prefix("@h") {
            units.push(decode_hex(r.as_bytes())?);
            cur = None;
        } else {
            let (tid, row) = if let Some(r) = l.strip_prefix('@') {
                let (id, r) = split_id(r)?;
                let (rep, r) = if let Some(r2) = r.strip_prefix('*') {
                    let (n, r3) = split_id(r2)?;
                    (n, r3)
                } else {
                    (1, r)
                };
                cur = Some(id);
                (id, (rep, r))
            } else {
                (cur.ok_or("row without template")?, (1, l))
            };
            let (rep, mut rowtext) = row;
            let t = tpls.get_mut(&tid).ok_or("unknown template")?;
            let k = t.modes.iter().filter(|m| !matches!(m, DMode::Seq(..))).count();
            if l.starts_with('@') && k > 0 {
                rowtext = rowtext.strip_prefix(t.sep).ok_or("missing separator")?;
            }
            let cells: Vec<&str> = if k == 0 { Vec::new() } else { rowtext.split(t.sep).collect() };
            if cells.len() != k {
                return Err(format!("expected {} cells, got {}", k, cells.len()));
            }
            let mut vals: Vec<String> = Vec::with_capacity(t.modes.len());
            let mut ci = 0;
            for j in 0..t.modes.len() {
                match t.modes[j] {
                    DMode::Seq(a, s, w) => vals.push(fmt_int(a + s * t.count, w)),
                    m => {
                        let c = cells[ci];
                        ci += 1;
                        let v = match m {
                            DMode::Plain => {
                                let raw = c.strip_prefix('\\').unwrap_or(c);
                                expand_prefixes(raw, &prefixes)
                            }
                            DMode::Repeat => {
                                if c.is_empty() {
                                    t.prev_s[j].clone()
                                } else {
                                    let raw = c.strip_prefix('\\').unwrap_or(c);
                                    expand_prefixes(raw, &prefixes)
                                }
                            }
                            DMode::Delta(w) => {
                                if !c.is_empty() {
                                    t.prev_i[j] += parse_delta(c).ok_or("bad delta")?;
                                }
                                fmt_int(t.prev_i[j], w)
                            }
                            DMode::Time(f) => {
                                if !c.is_empty() {
                                    t.prev_i[j] += parse_delta(c).ok_or("bad delta")?;
                                }
                                f.format(t.prev_i[j])
                            }
                            DMode::Seq(..) => String::new(),
                        };
                        t.prev_s[j] = v.clone();
                        vals.push(v);
                    }
                }
            }
            let mut line = String::new();
            for (j, pc) in t.pieces.iter().enumerate() {
                line.push_str(pc);
                if j < vals.len() {
                    line.push_str(&vals[j]);
                }
            }
            let b = line.into_bytes();
            for _ in 0..rep {
                units.push(b.clone());
            }
            t.count += rep as i64;
        }
    }
    let mut out = Vec::new();
    if doc {
        out.extend_from_slice(head.as_bytes());
        for (i, u) in units.iter().enumerate() {
            if i > 0 {
                out.extend_from_slice(gap.as_bytes());
            }
            out.extend_from_slice(u);
        }
        out.extend_from_slice(tail.as_bytes());
    } else {
        for (i, u) in units.iter().enumerate() {
            if i > 0 {
                out.push(b'\n');
            }
            out.extend_from_slice(u);
        }
        if !units.is_empty() && !nonl {
            out.push(b'\n');
        }
    }
    Ok(out)
}

fn decode_hex(h: &[u8]) -> Result<Vec<u8>, String> {
    if h.len() % 2 != 0 {
        return Err("odd hex length".into());
    }
    let nib = |c: u8| (c as char).to_digit(16).map(|d| d as u8).ok_or("bad hex");
    let mut out = Vec::with_capacity(h.len() / 2);
    for pr in h.chunks(2) {
        out.push(nib(pr[0])? * 16 + nib(pr[1])?);
    }
    Ok(out)
}

fn hex_fallback(input: &[u8]) -> Vec<u8> {
    let mut s = String::from("@lactok 1 hex\n");
    for ch in input.chunks(48) {
        for b in ch {
            s.push_str(&format!("{:02x}", b));
        }
        s.push('\n');
    }
    s.into_bytes()
}

fn verbatim(text: &str) -> Vec<u8> {
    let mut v = b"@lactok 1 verbatim\n".to_vec();
    v.extend_from_slice(text.as_bytes());
    v
}

/// Encode `input`. With `verify`, the result is decoded and compared before
/// being returned; any mismatch falls back to a verbatim or hex stream.
pub fn encode(input: &[u8], verify: bool) -> Vec<u8> {
    if input.is_empty() {
        return b"@lactok 1\n".to_vec();
    }
    let text = match std::str::from_utf8(input) {
        Ok(t) => t,
        Err(_) => {
            if let Some(enc_str) = encode_mixed(input) {
                let enc = enc_str.into_bytes();
                if enc.len() < input.len() + 20 && (!verify || decode(&enc).ok().as_deref() == Some(input)) {
                    return enc;
                }
            }
            return hex_fallback(input);
        }
    };
    let enc = encode_structured(text).into_bytes();
    if enc.len() >= input.len() + 20 {
        return verbatim(text);
    }
    if verify && decode(&enc).ok().as_deref() != Some(input) {
        return verbatim(text);
    }
    enc
}


