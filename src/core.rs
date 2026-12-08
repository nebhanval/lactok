//! Schema-free template discovery. Units (lines or JSON records) are
//! tokenized, grouped by structural shape, and split into templates whose
//! variable slots become columns.

use crate::json;
use crate::util::{fnv, TimeFmt, FNV0};
use std::collections::{HashMap, HashSet};

pub const NONE: u32 = u32::MAX;
const MAX_LINE: usize = 1 << 20;
const MAX_LOG_TOKS: usize = 200;
const MAX_STRUCT_TOKS: usize = 4096;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Log,
    Json,
    Sql,
    Csv(u8),
    Table,
}

pub struct Tpl {
    /// Literal text between slots; `pieces.len() == slots + 1`.
    pub pieces: Vec<String>,
    pub units: Vec<u32>,
}

impl Tpl {
    pub fn nslots(&self) -> usize {
        self.pieces.len() - 1
    }
}

pub struct Parsed<'a> {
    pub kind: Kind,
    pub units: &'a [&'a str],
    /// Template index per unit, `NONE` for units kept as literals.
    pub tid: Vec<u32>,
    /// Key-structure signature per unit (JSON only; 0 otherwise).
    pub sig: Vec<u64>,
    cell_off: Vec<u32>,
    cells: Vec<(u32, u32)>,
    pub tpls: Vec<Tpl>,
}

impl<'a> Parsed<'a> {
    pub fn cell(&self, u: usize, j: usize) -> &'a str {
        let (s, e) = self.cells[self.cell_off[u] as usize + j];
        &self.units[u][s as usize..e as usize]
    }
}

#[derive(Clone, Copy)]
struct Tok {
    s: u32,
    e: u32,
    var: bool,
}

fn push(toks: &mut Vec<Tok>, s: usize, e: usize, var: bool) {
    toks.push(Tok { s: s as u32, e: e as u32, var });
}

fn tok_log(t: &str, toks: &mut Vec<Tok>) -> bool {
    let b = t.as_bytes();
    let n = b.len();
    if n == 0 || n > MAX_LINE {
        return false;
    }
    let start = toks.len();
    let mut i = 0;
    loop {
        while i < n && !b[i].is_ascii_alphanumeric() {
            i += 1;
        }
        if i >= n {
            break;
        }
        let t0 = i;
        if let Some((_, len)) = TimeFmt::prefix(&b[i..]) {
            let after = i + len;
            if after >= n || !(b[after].is_ascii_alphanumeric() || b[after] == b'_') {
                push(toks, t0, after, true);
                i = after;
                if toks.len() - start > MAX_LOG_TOKS {
                    toks.truncate(start);
                    return false;
                }
                continue;
            }
        }
        let mut scan = i;
        let mut dots = 0;
        let mut has_alpha = false;
        while scan < n {
            let c = b[scan];
            if c.is_ascii_alphanumeric() || c == b'_' {
                if c.is_ascii_alphabetic() {
                    has_alpha = true;
                }
                scan += 1;
            } else if (c == b'.' || c == b'-') && scan + 1 < n && b[scan + 1].is_ascii_alphanumeric() {
                if c == b'.' {
                    dots += 1;
                }
                scan += 1;
            } else {
                break;
            }
        }
        if dots >= 2 || (dots == 1 && has_alpha) {
            i = scan;
        } else {
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
        }
        let var = b[t0..i].iter().any(|c| c.is_ascii_digit());
        push(toks, t0, i, var);
        if toks.len() - start > MAX_LOG_TOKS {
            toks.truncate(start);
            return false;
        }
    }
    toks.len() > start
}

fn tok_sql(t: &str, toks: &mut Vec<Tok>) -> bool {
    let b = t.as_bytes();
    let n = b.len();
    if n == 0 || n > MAX_LINE {
        return false;
    }
    let start = toks.len();
    let mut i = 0;
    while i < n {
        let c = b[i];
        if c == b'\'' {
            let s = i + 1;
            i += 1;
            loop {
                if i >= n {
                    toks.truncate(start);
                    return false;
                }
                if b[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if b[i] == b'\'' {
                    if i + 1 < n && b[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            push(toks, s, i, true);
            i += 1;
        } else if c.is_ascii_digit() || (c == b'-' && i + 1 < n && b[i + 1].is_ascii_digit()) {
            let prev_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'.');
            let mut j = i + (c == b'-') as usize;
            while j < n && b[j].is_ascii_digit() {
                j += 1;
            }
            if j + 1 < n && b[j] == b'.' && b[j + 1].is_ascii_digit() {
                j += 1;
                while j < n && b[j].is_ascii_digit() {
                    j += 1;
                }
            }
            if prev_ok && (j >= n || !(b[j].is_ascii_alphanumeric() || b[j] == b'_')) {
                push(toks, i, j, true);
            }
            i = j.max(i + 1);
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
        } else {
            i += 1;
        }
        if toks.len() - start > MAX_STRUCT_TOKS {
            toks.truncate(start);
            return false;
        }
    }
    toks.len() > start
}

fn tok_csv(t: &str, d: u8, toks: &mut Vec<Tok>) -> bool {
    let b = t.as_bytes();
    let n = b.len();
    if n == 0 || n > MAX_LINE {
        return false;
    }
    let start = toks.len();
    let mut i = 0;
    loop {
        let s = i;
        if i < n && b[i] == b'"' {
            i += 1;
            loop {
                if i >= n {
                    toks.truncate(start);
                    return false;
                }
                if b[i] == b'"' {
                    if i + 1 < n && b[i + 1] == b'"' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
        }
        while i < n && b[i] != d {
            i += 1;
        }
        push(toks, s, i, true);
        if toks.len() - start > MAX_STRUCT_TOKS {
            toks.truncate(start);
            return false;
        }
        if i >= n {
            break;
        }
        i += 1;
    }
    true
}

fn shape_key(text: &str, ts: &[Tok]) -> u64 {
    let b = text.as_bytes();
    let mut h = FNV0;
    let mut prev = 0usize;
    for t in ts {
        h = fnv(h, &b[prev..t.s as usize]);
        h = fnv(h, &[0xFE, t.var as u8]);
        prev = t.e as usize;
    }
    fnv(h, &b[prev..])
}

/// Decide which literal-word positions become slots and split the group into
/// sub-templates over low-cardinality word positions.
fn split_words(units: &[&str], toks: &[Tok], toff: &[u32], group: &[u32]) -> Vec<(Vec<bool>, Vec<u32>)> {
    let first = group[0] as usize;
    let nt = (toff[first + 1] - toff[first]) as usize;
    let tk = |u: usize| &toks[toff[u] as usize..toff[u + 1] as usize];
    let word_pos: Vec<usize> = (0..nt).filter(|&p| !tk(first)[p].var).collect();
    if word_pos.is_empty() {
        return vec![(vec![true; nt], group.to_vec())];
    }
    let text = |u: usize, t: &Tok| &units[u][t.s as usize..t.e as usize];
    let mut distinct: Vec<Vec<&str>> = vec![Vec::new(); word_pos.len()];
    for &g in group {
        let u = g as usize;
        let ts = tk(u);
        for (wi, &p) in word_pos.iter().enumerate() {
            let s = text(u, &ts[p]);
            let d = &mut distinct[wi];
            if d.len() < 4 && !d.contains(&s) {
                d.push(s);
            }
        }
    }
    let mut is_var: Vec<bool> = distinct.iter().map(|d| d.len() >= 4).collect();
    let combo_key = |u: usize, spl: &[usize]| {
        let ts = tk(u);
        let mut h = FNV0;
        for &w in spl {
            h = fnv(h, text(u, &ts[word_pos[w]]).as_bytes());
            h = fnv(h, &[0]);
        }
        h
    };
    loop {
        let spl: Vec<usize> = (0..word_pos.len()).filter(|&w| !is_var[w] && distinct[w].len() >= 2).collect();
        if spl.is_empty() {
            break;
        }
        let mut set = HashSet::new();
        for &g in group {
            set.insert(combo_key(g as usize, &spl));
            if set.len() > 6 {
                break;
            }
        }
        if set.len() <= 6 {
            break;
        }
        let w = *spl.iter().max_by_key(|&&w| distinct[w].len()).unwrap();
        is_var[w] = true;
    }
    let spl: Vec<usize> = (0..word_pos.len()).filter(|&w| !is_var[w] && distinct[w].len() >= 2).collect();
    let mut mask = vec![true; nt];
    for (wi, &p) in word_pos.iter().enumerate() {
        if !is_var[wi] {
            mask[p] = false;
        }
    }
    let mut idx: HashMap<u64, usize> = HashMap::new();
    let mut out: Vec<(Vec<bool>, Vec<u32>)> = Vec::new();
    for &g in group {
        let k = combo_key(g as usize, &spl);
        let gi = match idx.get(&k) {
            Some(&i) => i,
            None => {
                out.push((mask.clone(), Vec::new()));
                idx.insert(k, out.len() - 1);
                out.len() - 1
            }
        };
        out[gi].1.push(g);
    }
    out
}

pub fn analyze<'a>(units: &'a [&'a str], kind: Kind, force_lit: usize) -> Parsed<'a> {
    let n = units.len();
    let mut toks: Vec<Tok> = Vec::with_capacity(n * 8);
    let mut toff: Vec<u32> = Vec::with_capacity(n + 1);
    let mut ok = vec![false; n];
    let mut sig = vec![0u64; n];
    let mut leaves = Vec::new();
    let table_cols = if kind == Kind::Table { detect_table_cols(units) } else { None };
    for i in 0..n {
        toff.push(toks.len() as u32);
        if i < force_lit {
            continue;
        }
        let u = units[i];
        ok[i] = match kind {
            Kind::Log => tok_log(u, &mut toks),
            Kind::Table => table_cols.as_ref().map_or(false, |cols| tok_table(u, cols, &mut toks)),
            Kind::Json => {
                leaves.clear();
                match json::leaves(u, &mut leaves, MAX_STRUCT_TOKS) {
                    Some(s) if !leaves.is_empty() => {
                        sig[i] = s;
                        for l in &leaves {
                            push(&mut toks, l.s, l.e, true);
                        }
                        true
                    }
                    _ => false,
                }
            }
            Kind::Sql => tok_sql(u, &mut toks),
            Kind::Csv(d) => tok_csv(u, d, &mut toks),
        };
    }
    toff.push(toks.len() as u32);

    let mut gmap: HashMap<u64, usize> = HashMap::new();
    let mut groups: Vec<Vec<u32>> = Vec::new();
    for i in 0..n {
        if !ok[i] {
            continue;
        }
        let h = shape_key(units[i], &toks[toff[i] as usize..toff[i + 1] as usize]);
        let gi = match gmap.get(&h) {
            Some(&g) => g,
            None => {
                groups.push(Vec::new());
                gmap.insert(h, groups.len() - 1);
                groups.len() - 1
            }
        };
        groups[gi].push(i as u32);
    }

    let mut o = Out { tid: vec![NONE; n], cell_off: vec![0u32; n], cells: Vec::with_capacity(toks.len()), tpls: Vec::new() };
    for g in groups {
        if g.len() < 2 {
            continue;
        }
        let f = g[0] as usize;
        let nt = toff[f + 1] - toff[f];
        let g: Vec<u32> = g.into_iter().filter(|&u| toff[u as usize + 1] - toff[u as usize] == nt).collect();
        let subs = if kind == Kind::Log {
            split_words(units, &toks, &toff, &g)
        } else {
            vec![(vec![true; nt as usize], g)]
        };
        for (mask, us) in subs {
            if us.len() >= 2 {
                make_tpl(&mut o, units, &toks, &toff, &mask, us, None);
            }
        }
    }
    if kind == Kind::Log {
        // Lines with unique shapes: cluster by event prefix and keep the rest as one tail cell.
        for depth in [3usize, 2] {
            let mut by_key: HashMap<u64, usize> = HashMap::new();
            let mut clusters: Vec<(usize, Vec<u32>)> = Vec::new();
            for u in 0..n {
                if !ok[u] || o.tid[u] != NONE {
                    continue;
                }
                let ts = &toks[toff[u] as usize..toff[u + 1] as usize];
                let b = units[u].as_bytes();
                let mut words = 0;
                let mut cut = None;
                for (i, t) in ts.iter().enumerate() {
                    if !t.var {
                        words += 1;
                        if words == depth {
                            cut = Some(i);
                            break;
                        }
                    }
                }
                let Some(cut) = cut else { continue };
                let mut h = FNV0;
                let mut prev = 0usize;
                for t in &ts[..=cut] {
                    h = fnv(h, &b[prev..t.s as usize]);
                    h = if t.var { fnv(h, &[0xFE]) } else { fnv(h, &b[t.s as usize..t.e as usize]) };
                    prev = t.e as usize;
                }
                let gi = *by_key.entry(h).or_insert_with(|| {
                    clusters.push((cut, Vec::new()));
                    clusters.len() - 1
                });
                clusters[gi].1.push(u as u32);
            }
            for (cut, us) in clusters {
                if us.len() >= 2 {
                    let mask: Vec<bool> = toks[toff[us[0] as usize] as usize..toff[us[0] as usize + 1] as usize].iter().map(|t| t.var).collect();
                    make_tpl(&mut o, units, &toks, &toff, &mask, us, Some(cut));
                }
            }
        }
    }
    Parsed { kind, units, tid: o.tid, sig, cell_off: o.cell_off, cells: o.cells, tpls: o.tpls }
}

struct Out {
    tid: Vec<u32>,
    cell_off: Vec<u32>,
    cells: Vec<(u32, u32)>,
    tpls: Vec<Tpl>,
}

/// Register a template for `us`. With `cut`, only tokens up to and including
/// `cut` are structured and the remainder of the line becomes a final tail slot.
fn make_tpl(o: &mut Out, units: &[&str], toks: &[Tok], toff: &[u32], mask: &[bool], us: Vec<u32>, cut: Option<usize>) {
    let first = us[0] as usize;
    let text = units[first];
    let ft = &toks[toff[first] as usize..toff[first + 1] as usize];
    let lim = cut.map_or(ft.len(), |c| c + 1);
    let mut pieces = Vec::new();
    let mut cur = String::new();
    let mut prev = 0usize;
    for (p, t) in ft[..lim].iter().enumerate() {
        cur.push_str(&text[prev..t.s as usize]);
        if mask[p] {
            pieces.push(std::mem::take(&mut cur));
        } else {
            cur.push_str(&text[t.s as usize..t.e as usize]);
        }
        prev = t.e as usize;
    }
    if cut.is_some() {
        pieces.push(cur);
        pieces.push(String::new());
    } else {
        cur.push_str(&text[prev..]);
        pieces.push(cur);
    }
    let ti = o.tpls.len() as u32;
    for &u in &us {
        let u = u as usize;
        o.tid[u] = ti;
        o.cell_off[u] = o.cells.len() as u32;
        let ts = &toks[toff[u] as usize..toff[u + 1] as usize];
        for (p, t) in ts[..lim].iter().enumerate() {
            if mask[p] {
                o.cells.push((t.s, t.e));
            }
        }
        if cut.is_some() {
            o.cells.push((ts[lim - 1].e, units[u].len() as u32));
        }
    }
    o.tpls.push(Tpl { pieces, units: us });
}

fn csv_count(line: &str, d: u8) -> Option<usize> {
    let mut t = Vec::new();
    if tok_csv(line, d, &mut t) {
        Some(t.len())
    } else {
        None
    }
}

/// Pick the unit interpretation for a set of lines.
pub fn detect_kind(units: &[&str], doc: bool) -> Kind {
    detect_kind_opts(units, doc, true)
}

pub fn detect_kind_opts(units: &[&str], doc: bool, allow_table: bool) -> Kind {
    if doc {
        return Kind::Json;
    }
    let sample: Vec<&str> = units.iter().copied().filter(|u| !u.is_empty()).take(64).collect();
    if sample.is_empty() {
        return Kind::Log;
    }
    let m = sample.len();
    let mut leaves = Vec::new();
    let js = sample
        .iter()
        .filter(|u| {
            leaves.clear();
            json::leaves(u, &mut leaves, MAX_STRUCT_TOKS).is_some()
        })
        .count();
    if js * 10 >= m * 8 {
        return Kind::Json;
    }
    let sq = sample.iter().filter(|u| u.len() > 12 && u[..12].eq_ignore_ascii_case("INSERT INTO ")).count();
    if sq * 2 >= m {
        return Kind::Sql;
    }
    if m >= 3 {
        for &d in &[b',', b'\t', b';', b'|'] {
            let counts: Vec<Option<usize>> = sample.iter().map(|u| csv_count(u, d)).collect();
            if let Some(Some(c0)) = counts.first() {
                let c0 = *c0;
                if c0 >= 2 && counts.iter().filter(|c| **c == Some(c0)).count() * 10 >= m * 9 {
                    let spaces: usize = sample.iter().map(|u| u.bytes().filter(|&b| b == b' ').count()).sum();
                    // prose-like lines with a stray delimiter are logs, not tables
                    if c0 >= 3 || spaces <= 2 * m {
                        return Kind::Csv(d);
                    }
                }
            }
        }
    }
    if allow_table && detect_table_cols(&sample).is_some() {
        return Kind::Table;
    }
    Kind::Log
}

/// Detect fixed-width CLI table column start offsets from a header line
/// (e.g. `kubectl get pods`, `docker ps`, `ps aux`).
fn detect_table_cols(units: &[&str]) -> Option<Vec<usize>> {
    let mut non_empty = units.iter().copied().filter(|u| !u.trim().is_empty());
    let hdr = non_empty.next()?;
    let hb = hdr.as_bytes();
    let mut cols = Vec::new();
    let mut i = 0;
    while i < hb.len() && hb[i] == b' ' {
        i += 1;
    }
    if i >= hb.len() {
        return None;
    }
    cols.push(i);
    let mut spaces = 0usize;
    while i < hb.len() {
        if hb[i] == b' ' {
            spaces += 1;
        } else {
            if spaces >= 2 {
                cols.push(i);
            }
            spaces = 0;
        }
        i += 1;
    }
    if cols.len() < 3 {
        return None;
    }
    // Header tokens should look like column names, not timestamps/log lines.
    if hb[0].is_ascii_digit() || hdr.contains("://") || hdr.contains(':') || TimeFmt::prefix(hb).is_some() {
        return None;
    }
    let rows: Vec<&str> = non_empty.take(32).collect();
    if rows.len() < 3 {
        return None;
    }
    let last_col = *cols.last().unwrap();
    let aligned = rows
        .iter()
        .filter(|r| {
            let rb = r.as_bytes();
            rb.len() > last_col && cols[1..].iter().all(|&c| rb[c - 1] == b' ')
        })
        .count();
    if aligned * 10 >= rows.len() * 8 {
        Some(cols)
    } else {
        None
    }
}

fn tok_table(t: &str, cols: &[usize], toks: &mut Vec<Tok>) -> bool {
    let b = t.as_bytes();
    let n = b.len();
    if n == 0 || n > MAX_LINE || n <= *cols.last().unwrap() {
        return false;
    }
    let start = toks.len();
    for j in 0..cols.len() {
        let s = cols[j];
        let end = if j + 1 < cols.len() { cols[j + 1] } else { n };
        if s >= n {
            toks.truncate(start);
            return false;
        }
        let e = end.min(n);
        if j + 1 < cols.len() && e < n && b[e - 1] != b' ' && b[e] != b' ' {
            toks.truncate(start);
            return false;
        }
        push(toks, s, e, true);
    }
    true
}


