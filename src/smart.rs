//! Agent-context mode: fold repetitive rows into profiles while keeping every
//! anomaly (error keywords, rare templates, schema shifts, outliers, rare
//! categorical values) verbatim with original line numbers.

use crate::core::{analyze, detect_kind, Kind, Parsed, NONE};
use crate::json;
use crate::lossless::{split_units, Frame};
use crate::util::*;
use std::collections::HashMap;

pub struct Opts {
    pub budget: Option<usize>,
}

const SOFT_CAP_PCT: usize = 10;
const RARE_CAP_PCT: usize = 15;
const MIN_FOLD: usize = 3;
const MAX_CONT: usize = 200;

// ---------------------------------------------------------------------------
// Signals
// ---------------------------------------------------------------------------

/// Lowercase-keyword lexicon matched as substrings, grouped by first letter.
fn kw_candidates(c: u8) -> &'static [&'static str] {
    match c {
        b'e' => &["error", "exception", "exhausted", "evicted"],
        b'f' => &["fatal", "fail", "forbidden"],
        b't' => &["traceback", "timeout", "timed out", "throttl"],
        b'p' => &["panic"],
        b'd' => &["denied", "deadlock"],
        b'r' => &["refused"],
        b'c' => &["critical", "crash", "corrupt"],
        b'a' => &["abort", "assert"],
        b's' => &["segfault", "segmentation fault", "stack trace"],
        b'k' => &["killed"],
        b'o' => &["out of memory", "overflow"],
        b'u' => &["unreachable", "unauthorized"],
        b'w' => &["warn"],
        b'i' => &["invalid", "illegal"],
        b'n' => &["no space left"],
        _ => &[],
    }
}

fn benign_context(l: &[u8], start: usize, end: usize) -> bool {
    // "0 failed", "no errors", "errors=0", "failures: 0"
    if start >= 2 && l[start - 1] == b' ' && l[start - 2] == b'0' && !(start >= 3 && l[start - 3].is_ascii_digit()) {
        return true;
    }
    if start >= 3 && &l[start - 3..start] == b"no " {
        return true;
    }
    if start >= 8 && &l[start - 8..start] == b"without " {
        return true;
    }
    let mut e = end;
    while e < l.len() && l[e].is_ascii_alphabetic() {
        e += 1;
    }
    let rest = &l[e..];
    for pat in [&b"=0"[..], &b": 0"[..], &b" 0"[..], &b":0"[..]] {
        if rest.starts_with(pat) && !rest.get(pat.len()).map_or(false, |c| c.is_ascii_digit() || *c == b'.') {
            return true;
        }
    }
    false
}

pub fn kw_hit(line: &str, low: &mut Vec<u8>) -> bool {
    let b = line.as_bytes();
    low.clear();
    low.extend(b.iter().take(4096).map(|c| c.to_ascii_lowercase()));
    let n = low.len();
    let mut i = 0;
    while i < n {
        let c = low[i];
        if !matches!(c, b'e' | b'f' | b't' | b'p' | b'd' | b'r' | b'c' | b'a' | b's' | b'k' | b'o' | b'u' | b'w' | b'i' | b'n') {
            i += 1;
            continue;
        }
        let prev_alpha = i > 0 && low[i - 1].is_ascii_alphabetic();
        if !prev_alpha && (c == b'e' || c == b'o') {
            let w = if c == b'e' { &b"err"[..] } else { &b"oom"[..] };
            if low[i..].starts_with(w) && !low.get(i + 3).map_or(false, |x| x.is_ascii_alphanumeric()) {
                return true;
            }
        }
        for kw in kw_candidates(c) {
            if low[i..].starts_with(kw.as_bytes()) && !benign_context(low, i, i + kw.len()) {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn continuation_like(l: &str) -> bool {
    l.starts_with(' ')
        || l.starts_with('\t')
        || l.starts_with("at ")
        || l.starts_with("Caused by")
        || l.starts_with("File \"")
        || l.starts_with("...")
        || l.starts_with("E ")
        || l.starts_with("> ")
        || l.starts_with("___")
}

struct Flags {
    hard: Vec<bool>,
    rare: Vec<bool>,
    blank: Vec<bool>,
    soft_rank: Vec<usize>,
}

fn parse_f(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.is_empty() || !(b[0].is_ascii_digit() || b[0] == b'-') {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn compute_flags(p: &Parsed, doc: bool, force_lit: usize) -> Flags {
    let n = p.units.len();
    let units = p.units;
    let blank: Vec<bool> = units.iter().map(|u| u.trim().is_empty()).collect();
    let mut kbuf: Vec<u8> = Vec::new();
    let mut hard: Vec<bool> = (0..n).map(|u| !blank[u] && kw_hit(units[u], &mut kbuf)).collect();
    if !doc {
        let base = hard.clone();
        let mut in_cont = false;
        let mut run = 0;
        let mut pend: Vec<usize> = Vec::new();
        for u in 0..n {
            if base[u] {
                in_cont = true;
                run = 0;
                pend.clear();
                continue;
            }
            if !in_cont {
                continue;
            }
            if blank[u] {
                pend.push(u);
            } else if continuation_like(units[u]) && run < MAX_CONT {
                for &q in &pend {
                    hard[q] = true;
                }
                pend.clear();
                hard[u] = true;
                run += 1;
            } else {
                in_cont = false;
                pend.clear();
            }
        }
    }
    // rare templates / schema shifts
    let json = p.kind == Kind::Json;
    let key = |u: usize| -> Option<u64> {
        if json && p.sig[u] != 0 {
            Some(p.sig[u])
        } else if p.tid[u] != NONE {
            Some(p.tid[u] as u64 | (1 << 40))
        } else {
            None
        }
    };
    let mut counts: HashMap<u64, usize> = HashMap::new();
    for u in 0..n {
        if let Some(k) = key(u) {
            *counts.entry(k).or_insert(0) += 1;
        }
    }
    let live = blank.iter().filter(|b| !**b).count();
    let cnt = |u: usize| key(u).map_or(1, |k| counts[&k]);
    let mut thr = (live / 300).max(2);
    let mut rare: Vec<bool>;
    loop {
        rare = (0..n).map(|u| !blank[u] && cnt(u) <= thr).collect();
        let c = rare.iter().filter(|r| **r).count();
        if c * 100 <= RARE_CAP_PCT * live || thr == 1 {
            break;
        }
        thr /= 2;
    }
    let rc = rare.iter().filter(|r| **r).count();
    if rc * 100 > RARE_CAP_PCT * live {
        let mut idx: Vec<usize> = (0..n).filter(|&u| rare[u]).collect();
        idx.sort_by_key(|&u| (cnt(u), u));
        let cap = (RARE_CAP_PCT * live / 100).max(1);
        for &u in &idx[cap..] {
            rare[u] = false;
        }
    }
    for u in 0..force_lit.min(n) {
        rare[u] = !blank[u];
    }
    // per-template statistical signals
    let mut soft = vec![0f32; n];
    for t in &p.tpls {
        let rows = t.units.len();
        if rows < 24 {
            continue;
        }
        for j in 0..t.nslots() {
            let cells: Vec<&str> = t.units.iter().map(|&u| p.cell(u as usize, j)).collect();
            categorical_signal(&cells, &t.units, &mut soft, &mut hard);
            numeric_signal(&cells, &t.units, &mut soft);
        }
    }
    let mut cand: Vec<usize> = (0..n).filter(|&u| soft[u] > 0.0 && !hard[u] && !rare[u]).collect();
    cand.sort_by(|&a, &b| soft[b].partial_cmp(&soft[a]).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b)));
    cand.truncate((SOFT_CAP_PCT * live / 100).max(1));
    Flags { hard, rare, blank, soft_rank: cand }
}

fn categorical_signal(cells: &[&str], units: &[u32], soft: &mut [f32], hard: &mut [bool]) {
    let rows = cells.len();
    let mut cnt: HashMap<&str, u32> = HashMap::new();
    for c in cells {
        *cnt.entry(c).or_insert(0) += 1;
        if cnt.len() > 40 {
            return;
        }
    }
    if cnt.len() < 2 {
        return;
    }
    // HTTP-status-like columns: 4xx/5xx among a 2xx/3xx majority
    let status = cells.iter().all(|c| c.len() == 3 && c.as_bytes().iter().all(|d| d.is_ascii_digit()) && (b'1'..=b'5').contains(&c.as_bytes()[0]));
    if status {
        let ok = cells.iter().filter(|c| c.starts_with('2') || c.starts_with('3')).count();
        if ok * 10 >= rows * 6 {
            for (i, c) in cells.iter().enumerate() {
                if c.starts_with('4') || c.starts_with('5') {
                    hard[units[i] as usize] = true;
                }
            }
            return;
        }
    }
    let lim = (rows / 64).max(2) as u32;
    for (i, c) in cells.iter().enumerate() {
        let k = cnt[c];
        if k <= lim {
            let bits = (rows as f32 / k as f32).log2();
            let s = &mut soft[units[i] as usize];
            if bits > *s {
                *s = bits;
            }
        }
    }
}

fn numeric_signal(cells: &[&str], units: &[u32], soft: &mut [f32]) {
    let mut vals: Vec<f64> = Vec::with_capacity(cells.len());
    for c in cells {
        match parse_f(c) {
            Some(v) => vals.push(v),
            None => return,
        }
    }
    let n = vals.len();
    let up = vals.windows(2).filter(|w| w[1] >= w[0]).count();
    let down = vals.windows(2).filter(|w| w[1] <= w[0]).count();
    if up * 100 >= (n - 1) * 95 || down * 100 >= (n - 1) * 95 {
        return;
    }
    let mut s = vals.clone();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let med = s[n / 2];
    let mut dev: Vec<f64> = s.iter().map(|v| (v - med).abs()).collect();
    dev.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mad = dev[n / 2];
    let all_int = cells.iter().all(|c| !c.contains('.') && !c.contains('e'));
    let scale = (1.4826 * mad).max(0.1 * med.abs()).max(if all_int { 1.0 } else { 1e-6 });
    for (i, v) in vals.iter().enumerate() {
        let z = (v - med).abs() / scale;
        if z > 8.0 {
            let sc = 2.0 * (z as f32).log2();
            let slot = &mut soft[units[i] as usize];
            if sc > *slot {
                *slot = sc;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Summaries
// ---------------------------------------------------------------------------

/// Summarize a column of folded cells. Returns (text, is_constant).
fn summarize(cells: &[&str], trim: bool) -> (String, bool) {
    let trimmed: Vec<&str>;
    let cells = if trim {
        trimmed = cells.iter().map(|c| c.trim_end()).collect();
        &trimmed[..]
    } else {
        cells
    };
    if cells.iter().all(|c| *c == cells[0]) {
        return (cells[0].to_string(), true);
    }
    let mut dist: Vec<&str> = Vec::new();
    for c in cells {
        if !dist.contains(c) {
            dist.push(c);
            if dist.len() > 4 {
                break;
            }
        }
    }
    if dist.len() <= 4 {
        let v: Vec<String> = dist.iter().map(|d| d.chars().take(24).collect()).collect();
        return (v.join("|"), false);
    }
    if let Some(f) = TimeFmt::detect(cells[0]) {
        let mut best: Option<(i64, &str, i64, &str)> = None;
        let mut ok = true;
        for c in cells {
            match f.parse(c) {
                Some(v) => {
                    best = Some(match best {
                        None => (v, c, v, c),
                        Some((lo, lc, hi, hc)) => (if v < lo { v } else { lo }, if v < lo { c } else { lc }, if v > hi { v } else { hi }, if v > hi { c } else { hc }),
                    })
                }
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if let (true, Some((_, lc, _, hc))) = (ok, best) {
            return (format!("{}..{}", lc, hc), false);
        }
    }
    let mut lo: Option<(f64, &str)> = None;
    let mut hi: Option<(f64, &str)> = None;
    let mut numeric = true;
    for c in cells {
        match parse_f(c) {
            Some(v) => {
                if lo.map_or(true, |l| v < l.0) {
                    lo = Some((v, c));
                }
                if hi.map_or(true, |h| v > h.0) {
                    hi = Some((v, c));
                }
            }
            None => {
                numeric = false;
                break;
            }
        }
    }
    if let (true, Some(l), Some(h)) = (numeric, lo, hi) {
        return (format!("{}..{}", l.1, h.1), false);
    }
    ("*".to_string(), false)
}

fn minify_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_str = false;
    let mut esc = false;
    for c in s.chars() {
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
            out.push(c);
        } else if !c.is_whitespace() {
            out.push(c);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

enum Item {
    Keep(usize),
    Fold(usize, Vec<u32>),
    Anomaly(usize, Vec<u32>),
}

struct Ctx<'a, 'b> {
    p: &'b Parsed<'a>,
    doc: bool,
    flags: &'b Flags,
}

impl Ctx<'_, '_> {
    fn label(&self, u: usize) -> String {
        format!("{}{}", if self.doc { "#" } else { "L" }, u + 1)
    }

    fn text(&self, u: usize) -> String {
        let t = self.p.units[u];
        if self.doc {
            minify_json(t)
        } else {
            t.trim_end_matches('\r').to_string()
        }
    }
}

fn render(cx: &Ctx, soft_frac: f32, hard_cap: usize) -> String {
    let p = cx.p;
    let f = cx.flags;
    let n = p.units.len();
    let mut keep = vec![false; n];
    let take = ((f.soft_rank.len() as f32) * soft_frac).ceil() as usize;
    for &u in f.soft_rank.iter().take(take) {
        keep[u] = true;
    }
    let mut suppressed: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut per_key: HashMap<u32, usize> = HashMap::new();
    let mut sup_idx: HashMap<u32, usize> = HashMap::new();
    for u in 0..n {
        if f.blank[u] || !(f.hard[u] || f.rare[u]) {
            continue;
        }
        if hard_cap != usize::MAX && p.tid[u] != NONE {
            let c = per_key.entry(p.tid[u]).or_insert(0);
            *c += 1;
            if *c > hard_cap {
                let si = *sup_idx.entry(p.tid[u]).or_insert_with(|| {
                    suppressed.push((u, Vec::new()));
                    suppressed.len() - 1
                });
                suppressed[si].1.push(u);
                continue;
            }
        }
        keep[u] = true;
    }
    let sup_set: Vec<bool> = {
        let mut v = vec![false; n];
        for (_, us) in &suppressed {
            for &u in us {
                v[u] = true;
            }
        }
        v
    };

    // Anomaly-template folding: when the same anomaly/error template fires >= 4 times,
    // keep first and last occurrences verbatim and fold the middle into @anomaly.
    let mut kept_by_tpl: HashMap<u32, Vec<u32>> = HashMap::new();
    for u in 0..n {
        if keep[u] && f.hard[u] && p.tid[u] != NONE {
            let has_cont = !cx.doc && u + 1 < n && keep[u + 1] && continuation_like(p.units[u + 1]);
            if !has_cont {
                kept_by_tpl.entry(p.tid[u]).or_default().push(u as u32);
            }
        }
    }
    let live = n - f.blank.iter().filter(|b| **b).count();
    let mut an_fold: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut an_drop = vec![false; n];
    for (t, us) in kept_by_tpl {
        if us.len() >= 16 && us.len() * 100 >= live.max(1) * 2 {
            for &u in &us[1..us.len() - 1] {
                an_drop[u as usize] = true;
            }
            an_fold.insert(t, us);
        }
    }

    // Segment into keeps and contiguous fold groups; track un-folded units for global folding.
    let mut items: Vec<(usize, Item)> = Vec::new();
    let mut pend: Vec<u32> = Vec::new();
    let mut leftovers: HashMap<u32, Vec<u32>> = HashMap::new();
    let flush = |pend: &mut Vec<u32>, items: &mut Vec<(usize, Item)>, leftovers: &mut HashMap<u32, Vec<u32>>| {
        let mut order: Vec<u32> = Vec::new();
        let mut groups: HashMap<u32, Vec<u32>> = HashMap::new();
        for &u in pend.iter() {
            let t = p.tid[u as usize];
            groups.entry(t).or_insert_with(|| {
                order.push(t);
                Vec::new()
            });
            groups.get_mut(&t).unwrap().push(u);
        }
        for t in order {
            let g = groups.remove(&t).unwrap();
            if g.len() >= MIN_FOLD && t != NONE {
                items.push((g[0] as usize, Item::Fold(t as usize, g)));
            } else if t != NONE {
                leftovers.entry(t).or_default().extend(g);
            } else {
                for u in g {
                    items.push((u as usize, Item::Keep(u as usize)));
                }
            }
        }
        pend.clear();
    };
    let mut an_emitted: HashMap<u32, bool> = HashMap::new();
    for u in 0..n {
        if f.blank[u] || sup_set[u] {
            continue;
        }
        if keep[u] {
            flush(&mut pend, &mut items, &mut leftovers);
            if an_drop[u] {
                let t = p.tid[u];
                if !an_emitted.contains_key(&t) {
                    an_emitted.insert(t, true);
                    let us = an_fold.remove(&t).unwrap();
                    items.push((u, Item::Anomaly(t as usize, us)));
                }
            } else {
                items.push((u, Item::Keep(u)));
            }
        } else {
            pend.push(u as u32);
        }
    }
    flush(&mut pend, &mut items, &mut leftovers);
    for (t, mut g) in leftovers {
        if g.len() >= MIN_FOLD {
            g.sort_unstable();
            items.push((g[0] as usize, Item::Fold(t as usize, g)));
        } else {
            for u in g {
                items.push((u as usize, Item::Keep(u as usize)));
            }
        }
    }
    items.sort_by_key(|i| i.0);

    // JSON: hoist constants shared by every fold group
    let json = p.kind == Kind::Json;
    let is_table = p.kind == Kind::Table;
    let mut fold_info: HashMap<usize, Vec<(String, String, bool)>> = HashMap::new();
    let mut hoisted: Vec<(String, String)> = Vec::new();
    if json {
        let mut counts: HashMap<(String, String), usize> = HashMap::new();
        let mut nfold = 0;
        for (idx, it) in items.iter().enumerate() {
            if let Item::Fold(t, g) = &it.1 {
                nfold += 1;
                let tpl = &p.tpls[*t];
                let mut names = json::leaf_paths(p.units[g[0] as usize]);
                if names.len() != tpl.nslots() {
                    names = (0..tpl.nslots()).map(|j| format!("c{}", j)).collect();
                }
                let mut v = Vec::new();
                for j in 0..tpl.nslots() {
                    let cells: Vec<&str> = g.iter().map(|&u| p.cell(u as usize, j)).collect();
                    let (s, c) = summarize(&cells, false);
                    if c {
                        *counts.entry((names[j].clone(), s.clone())).or_insert(0) += 1;
                    }
                    v.push((names[j].clone(), s, c));
                }
                fold_info.insert(idx, v);
            }
        }
        let mut hv: Vec<((String, String), usize)> = counts.into_iter().filter(|(_, c)| *c == nfold && nfold > 0).collect();
        hv.sort_by(|a, b| a.0.cmp(&b.0));
        hoisted = hv.into_iter().map(|(k, _)| k).collect();
    }

    let any_folded = items.iter().any(|(_, it)| matches!(it, Item::Fold(..) | Item::Anomaly(..))) || !suppressed.is_empty();
    let mut kept_lines = 0;
    let mut folded_lines = 0;
    let mut groups = 0;
    let mut body = String::new();
    let mut run: Option<(usize, usize, String)> = None;
    let flush_run = |run: &mut Option<(usize, usize, String)>, body: &mut String| {
        if let Some((a, b, text)) = run.take() {
            if a == b {
                if any_folded {
                    body.push_str(&format!("{}: {}\n", cx.label(a), text));
                } else {
                    body.push_str(&text);
                    body.push('\n');
                }
            } else {
                body.push_str(&format!("{}-{} ({}x): {}\n", cx.label(a), b + 1, b - a + 1, text));
            }
        }
    };
    let render_tpl_summary = |body: &mut String, t: usize, g: &[u32]| {
        let tpl = &p.tpls[t];
        for j in 0..tpl.nslots() {
            let piece = if is_table && j > 0 { " " } else { &tpl.pieces[j] };
            body.push_str(piece);
            let cells: Vec<&str> = g.iter().map(|&u| p.cell(u as usize, j)).collect();
            body.push_str(&summarize(&cells, is_table).0);
        }
        body.push_str(&tpl.pieces[tpl.nslots()]);
    };
    for (idx, (_, it)) in items.iter().enumerate() {
        match it {
            Item::Keep(u) => {
                kept_lines += 1;
                let text = cx.text(*u);
                if let Some((_, b, t)) = run.as_mut() {
                    if *b + 1 == *u && *t == text {
                        *b = *u;
                        continue;
                    }
                }
                flush_run(&mut run, &mut body);
                run = Some((*u, *u, text));
            }
            Item::Anomaly(t, g) => {
                flush_run(&mut run, &mut body);
                groups += 1;
                folded_lines += g.len() - 2;
                let first = g[0] as usize;
                let last = g[g.len() - 1] as usize;
                body.push_str(&format!("@anomaly ({}x, {}..{}): ", g.len(), cx.label(first), cx.label(last)));
                if json {
                    let tpl = &p.tpls[*t];
                    let mut names = json::leaf_paths(p.units[first]);
                    if names.len() != tpl.nslots() {
                        names = (0..tpl.nslots()).map(|j| format!("c{}", j)).collect();
                    }
                    let mut parts = Vec::new();
                    for j in 0..tpl.nslots() {
                        let cells: Vec<&str> = g.iter().map(|&u| p.cell(u as usize, j)).collect();
                        let (s, _) = summarize(&cells, false);
                        if s != "*" {
                            parts.push(format!("{}={}", names[j], s));
                        }
                    }
                    body.push_str(&parts.join(" "));
                } else {
                    render_tpl_summary(&mut body, *t, g);
                }
                body.push('\n');
            }
            Item::Fold(t, g) => {
                flush_run(&mut run, &mut body);
                groups += 1;
                folded_lines += g.len();
                let first = g[0] as usize;
                let last = g[g.len() - 1] as usize;
                body.push_str(&format!("@normal {}-{} ({}x): ", cx.label(first), last + 1, g.len()));
                if json {
                    let info = &fold_info[&idx];
                    let mut vary: Vec<&str> = Vec::new();
                    let mut parts: Vec<String> = Vec::new();
                    for (name, s, c) in info {
                        if s == "*" {
                            vary.push(name);
                        } else if *c && hoisted.iter().any(|h| h.0 == *name && h.1 == *s) {
                            continue;
                        } else {
                            parts.push(format!("{}={}", name, s));
                        }
                    }
                    body.push_str(&parts.join(" "));
                    if !vary.is_empty() {
                        if !parts.is_empty() {
                            body.push(' ');
                        }
                        body.push_str(&format!("| vary: {}", vary.join(" ")));
                    }
                } else {
                    render_tpl_summary(&mut body, *t, g);
                }
                body.push('\n');
            }
        }
    }
    flush_run(&mut run, &mut body);
    let mut sup_total = 0;
    for (first, us) in &suppressed {
        sup_total += us.len();
        let labels: Vec<String> = us.iter().take(60).map(|&u| cx.label(u)).collect();
        body.push_str(&format!(
            "@suppressed ({}x) same template as {}: {}{}\n",
            us.len(),
            cx.label(*first),
            labels.join(","),
            if us.len() > 60 { ",..." } else { "" }
        ));
    }
    let live = n - f.blank.iter().filter(|b| **b).count();
    let mut out = format!(
        "@lactok smart | {} {} -> {} verbatim, {} folded in {} groups{}\n",
        live,
        if cx.doc { "records" } else { "lines" },
        kept_lines,
        folded_lines,
        groups,
        if sup_total > 0 { format!(", {} suppressed", sup_total) } else { String::new() }
    );
    if !hoisted.is_empty() {
        let parts: Vec<String> = hoisted.iter().map(|(k, v)| format!("{}={}", k, v)).collect();
        out.push_str(&format!("@const {}\n", parts.join(" ")));
    }
    out.push_str(&body);
    out
}

// ---------------------------------------------------------------------------
// Diff mode
// ---------------------------------------------------------------------------

fn looks_diff(text: &str) -> bool {
    let mut hunks = 0;
    let mut heads = 0;
    for l in text.lines().take(400) {
        if l.starts_with("@@ ") {
            hunks += 1;
        }
        if l.starts_with("diff --git") || l.starts_with("+++ ") {
            heads += 1;
        }
    }
    hunks >= 1 && heads >= 1
}

fn smart_diff(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let n = lines.len();
    let mut in_hunk = false;
    let is_ctx: Vec<bool> = lines
        .iter()
        .map(|l| {
            if l.starts_with("diff ") || l.starts_with("commit ") {
                in_hunk = false;
                false
            } else if l.starts_with("@@") {
                in_hunk = true;
                false
            } else {
                in_hunk && (l.starts_with(' ') || l.is_empty())
            }
        })
        .collect();
    let mut keep = vec![true; n];
    for i in 0..n {
        if is_ctx[i] {
            let near = (i > 0 && !is_ctx[i - 1]) || (i + 1 < n && !is_ctx[i + 1]);
            keep[i] = near;
        }
    }
    let mut out = String::new();
    let mut i = 0;
    let mut dropped = 0;
    while i < n {
        if keep[i] {
            out.push_str(lines[i]);
            out.push('\n');
            i += 1;
        } else {
            let s = i;
            while i < n && !keep[i] {
                i += 1;
            }
            dropped += i - s;
            out.push_str(&format!("@ctx ({} unchanged lines, L{}-{})\n", i - s, s + 1, i));
        }
    }
    format!("@lactok smart diff | {} lines -> {} kept, {} context lines folded\n{}", n, n - dropped, dropped, out)
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn compress(input: &[u8], opts: &Opts) -> Vec<u8> {
    let text = String::from_utf8_lossy(input);
    let text: &str = &text;
    if text.len() < 600 {
        return input.to_vec();
    }
    if looks_diff(text) {
        return smart_diff(text).into_bytes();
    }
    let (units, frame) = split_units(text);
    let doc = matches!(frame, Frame::Doc { .. });
    let kind = detect_kind(&units, doc);
    let force = if matches!(kind, Kind::Csv(_) | Kind::Table) { 1 } else { 0 };
    let p = analyze(&units, kind, force);
    let flags = compute_flags(&p, doc, force);
    let cx = Ctx { p: &p, doc, flags: &flags };
    let mut out = render(&cx, 1.0, usize::MAX);
    if let Frame::Doc { head, tail, .. } = &frame {
        let h: String = head.lines().map(|l| l.trim()).collect();
        let t: String = tail.lines().map(|l| l.trim()).collect();
        out.push_str(&format!("@frame head={} tail={}\n", h, t));
    }
    if let Some(budget) = opts.budget {
        let steps: [(f32, usize); 7] = [(0.5, usize::MAX), (0.25, usize::MAX), (0.0, usize::MAX), (0.0, 20), (0.0, 5), (0.0, 2), (0.0, 1)];
        for (sf, hc) in steps {
            if est_tokens(&out) <= budget {
                break;
            }
            out = render(&cx, sf, hc);
        }
        if est_tokens(&out) > budget {
            out.push_str("@over-budget: hard anomalies exceed budget\n");
        }
    }
    let raw_toks = est_tokens(text);
    let sm_toks = est_tokens(&out);
    if sm_toks * 10 > raw_toks * 9 {
        let ll = crate::lossless::encode(input, true);
        let ll_toks = est_tokens(&String::from_utf8_lossy(&ll));
        if ll_toks < sm_toks && ll_toks < raw_toks {
            return ll;
        }
        if sm_toks >= raw_toks {
            return input.to_vec();
        }
    }
    out.into_bytes()
}
