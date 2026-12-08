//! Minimal JSON scanner: leaf extraction with structure signature, value
//! skipping, and large-array discovery for whole-document inputs.

use crate::util::{fnv, FNV0};

pub struct Leaf {
    pub s: usize,
    pub e: usize,
}

struct Sc<'a> {
    b: &'a [u8],
    p: usize,
    out: &'a mut Vec<Leaf>,
    sig: u64,
    mute: u32,
    max: usize,
}

impl Sc<'_> {
    fn ws(&mut self) {
        while self.p < self.b.len() && matches!(self.b[self.p], b' ' | b'\t' | b'\r' | b'\n') {
            self.p += 1;
        }
    }

    fn string(&mut self) -> Option<(usize, usize)> {
        if self.b.get(self.p) != Some(&b'"') {
            return None;
        }
        self.p += 1;
        let s = self.p;
        loop {
            match *self.b.get(self.p)? {
                b'"' => {
                    let e = self.p;
                    self.p += 1;
                    return Some((s, e));
                }
                b'\\' => self.p += 2,
                c if c < 0x20 => return None,
                _ => self.p += 1,
            }
        }
    }

    fn mix(&mut self, tag: &[u8]) {
        if self.mute == 0 {
            self.sig = fnv(self.sig, tag);
        }
    }

    fn leaf(&mut self, s: usize, e: usize) -> Option<()> {
        if self.out.len() >= self.max {
            return None;
        }
        self.out.push(Leaf { s, e });
        Some(())
    }

    fn value(&mut self, depth: u32) -> Option<()> {
        if depth > 48 {
            return None;
        }
        self.ws();
        match *self.b.get(self.p)? {
            b'{' => {
                self.p += 1;
                self.mix(b"{");
                self.ws();
                if self.b.get(self.p) == Some(&b'}') {
                    self.p += 1;
                    return Some(());
                }
                loop {
                    self.ws();
                    let (ks, ke) = self.string()?;
                    if self.mute == 0 {
                        self.sig = fnv(self.sig, &self.b[ks..ke]);
                        self.sig = fnv(self.sig, &[0xff]);
                    }
                    self.ws();
                    if self.b.get(self.p) != Some(&b':') {
                        return None;
                    }
                    self.p += 1;
                    self.value(depth + 1)?;
                    self.ws();
                    match *self.b.get(self.p)? {
                        b',' => self.p += 1,
                        b'}' => {
                            self.p += 1;
                            return Some(());
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.p += 1;
                self.mix(b"[");
                self.ws();
                if self.b.get(self.p) == Some(&b']') {
                    self.p += 1;
                    return Some(());
                }
                let mut idx = 0;
                let mut muted = false;
                let r = loop {
                    if idx >= 1 && !muted {
                        self.mute += 1;
                        muted = true;
                    }
                    if self.value(depth + 1).is_none() {
                        break None;
                    }
                    idx += 1;
                    self.ws();
                    match self.b.get(self.p) {
                        Some(b',') => self.p += 1,
                        Some(b']') => {
                            self.p += 1;
                            break Some(());
                        }
                        _ => break None,
                    }
                };
                if muted {
                    self.mute -= 1;
                }
                r
            }
            b'"' => {
                let (s, e) = self.string()?;
                self.leaf(s, e)
            }
            b't' => self.lit(b"true"),
            b'f' => self.lit(b"false"),
            b'n' => self.lit(b"null"),
            b'-' | b'0'..=b'9' => {
                let s = self.p;
                while self.p < self.b.len()
                    && matches!(self.b[self.p], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
                {
                    self.p += 1;
                }
                self.leaf(s, self.p)
            }
            _ => None,
        }
    }

    fn lit(&mut self, w: &[u8]) -> Option<()> {
        if self.b[self.p..].starts_with(w) {
            let s = self.p;
            self.p += w.len();
            self.leaf(s, self.p)
        } else {
            None
        }
    }
}

/// Scan `text` as a single JSON object/array. Pushes value spans (string
/// contents exclude quotes) and returns a key-structure signature in which
/// array elements after the first do not contribute.
pub fn leaves(text: &str, out: &mut Vec<Leaf>, max: usize) -> Option<u64> {
    let b = text.as_bytes();
    let mut sc = Sc { b, p: 0, out, sig: FNV0, mute: 0, max };
    sc.ws();
    if !matches!(b.get(sc.p), Some(b'{') | Some(b'[')) {
        return None;
    }
    sc.value(0)?;
    sc.ws();
    if sc.p != b.len() {
        return None;
    }
    Some(sc.sig)
}

/// End offset of the JSON value starting at `p` (after skipping whitespace).
pub fn value_end(b: &[u8], p: usize) -> Option<usize> {
    let mut tmp = Vec::new();
    let mut sc = Sc { b, p, out: &mut tmp, sig: 0, mute: 0, max: usize::MAX };
    sc.value(0)?;
    Some(sc.p)
}

fn skip_ws(b: &[u8], mut p: usize) -> usize {
    while p < b.len() && matches!(b[p], b' ' | b'\t' | b'\r' | b'\n') {
        p += 1;
    }
    p
}

fn array_elems(b: &[u8], p: usize) -> Option<Vec<(usize, usize)>> {
    let mut p = skip_ws(b, p + 1);
    let mut v = Vec::new();
    loop {
        if *b.get(p)? != b'{' {
            return None;
        }
        let e = value_end(b, p)?;
        v.push((p, e));
        p = skip_ws(b, e);
        match *b.get(p)? {
            b',' => p = skip_ws(b, p + 1),
            b']' => break,
            _ => return None,
        }
    }
    if v.len() >= 4 {
        Some(v)
    } else {
        None
    }
}

fn in_object(b: &[u8], p: usize, depth: u32) -> Option<Vec<(usize, usize)>> {
    let mut p = skip_ws(b, p + 1);
    loop {
        if *b.get(p)? != b'"' {
            return None;
        }
        p = value_end(b, p)?;
        p = skip_ws(b, p);
        if *b.get(p)? != b':' {
            return None;
        }
        p = skip_ws(b, p + 1);
        match *b.get(p)? {
            b'[' => {
                if let Some(v) = array_elems(b, p) {
                    return Some(v);
                }
            }
            b'{' if depth < 3 => {
                if let Some(v) = in_object(b, p, depth + 1) {
                    return Some(v);
                }
            }
            _ => {}
        }
        p = value_end(b, p)?;
        p = skip_ws(b, p);
        match *b.get(p)? {
            b',' => p = skip_ws(b, p + 1),
            _ => return None,
        }
    }
}

/// For a whole-document JSON input, locate a large array of objects and
/// return the byte spans of its elements.
pub fn find_records(text: &str) -> Option<Vec<(usize, usize)>> {
    let b = text.as_bytes();
    let p0 = skip_ws(b, 0);
    let end = value_end(b, p0)?;
    if skip_ws(b, end) != b.len() {
        return None;
    }
    match b[p0] {
        b'[' => array_elems(b, p0),
        b'{' => in_object(b, p0, 0),
        _ => None,
    }
}

/// Dotted key path of every leaf, in scan order. Input must be valid JSON.
pub fn leaf_paths(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut path = String::new();
    let mut p = 0;
    walk(b, &mut p, &mut path, &mut out);
    out
}

fn walk(b: &[u8], p: &mut usize, path: &mut String, out: &mut Vec<String>) {
    *p = skip_ws(b, *p);
    match b.get(*p) {
        Some(b'{') => {
            *p = skip_ws(b, *p + 1);
            if b.get(*p) == Some(&b'}') {
                *p += 1;
                return;
            }
            loop {
                *p = skip_ws(b, *p);
                let ks = *p + 1;
                let mut q = ks;
                while q < b.len() && b[q] != b'"' {
                    q += if b[q] == b'\\' { 2 } else { 1 };
                }
                let key = String::from_utf8_lossy(&b[ks..q.min(b.len())]).into_owned();
                *p = skip_ws(b, q + 1);
                *p += 1;
                let l = path.len();
                if !path.is_empty() {
                    path.push('.');
                }
                path.push_str(&key);
                walk(b, p, path, out);
                path.truncate(l);
                *p = skip_ws(b, *p);
                if b.get(*p) == Some(&b',') {
                    *p += 1;
                } else {
                    *p += 1;
                    return;
                }
            }
        }
        Some(b'[') => {
            *p = skip_ws(b, *p + 1);
            if b.get(*p) == Some(&b']') {
                *p += 1;
                return;
            }
            let mut i = 0;
            loop {
                let l = path.len();
                path.push_str(&format!("[{}]", i));
                walk(b, p, path, out);
                path.truncate(l);
                i += 1;
                *p = skip_ws(b, *p);
                if b.get(*p) == Some(&b',') {
                    *p += 1;
                } else {
                    *p += 1;
                    return;
                }
            }
        }
        Some(b'"') => {
            let mut q = *p + 1;
            while q < b.len() && b[q] != b'"' {
                q += if b[q] == b'\\' { 2 } else { 1 };
            }
            *p = q + 1;
            out.push(path.clone());
        }
        _ => {
            while *p < b.len() && !matches!(b[*p], b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t') {
                *p += 1;
            }
            out.push(path.clone());
        }
    }
}
