//! Shared helpers: hashing, token-cost estimation, text escaping, numeric and
//! time codecs.

pub const FNV0: u64 = 0xcbf2_9ce4_8422_2325;
pub const PH: char = '§';

pub fn fnv(mut h: u64, b: &[u8]) -> u64 {
    for &c in b {
        h ^= c as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Cheap BPE-token cost model used for encoding decisions (not for reporting).
pub fn est_tokens(s: &str) -> usize {
    let b = s.as_bytes();
    let n = b.len();
    let mut i = 0;
    let mut t = 0;
    while i < n {
        let c = b[i];
        if c.is_ascii_alphabetic() {
            let mut j = i;
            while j < n && b[j].is_ascii_alphabetic() {
                j += 1;
            }
            t += (j - i + 4) / 5;
            i = j;
        } else if c.is_ascii_digit() {
            let mut j = i;
            while j < n && b[j].is_ascii_digit() {
                j += 1;
            }
            t += (j - i + 2) / 3;
            i = j;
        } else if c == b' ' {
            if !(i + 1 < n && b[i + 1].is_ascii_alphanumeric()) {
                t += 1;
            }
            i += 1;
        } else if c >= 0x80 {
            t += 1;
            i += 1;
            while i < n && (b[i] & 0xC0) == 0x80 {
                i += 1;
            }
        } else {
            let mut j = i;
            while j < n && !b[j].is_ascii_alphanumeric() && b[j] != b' ' && b[j] < 0x80 {
                j += 1;
            }
            t += (j - i + 1) / 2;
            i = j;
        }
    }
    t
}

/// Escape text for a single output line. With `skel`, the placeholder char is escaped too.
pub fn esc(s: &str, skel: bool, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            PH if skel => out.push_str("\\p"),
            c => out.push(c),
        }
    }
}

pub fn unesc(s: &str) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('p') => out.push(PH),
            _ => return Err("bad escape".into()),
        }
    }
    Ok(out)
}

/// Parse an integer cell. Returns (value, zero_padded). Rejects non-canonical forms.
pub fn int_cell(s: &str) -> Option<(i64, bool)> {
    let b = s.as_bytes();
    if b.is_empty() {
        return None;
    }
    let (neg, d) = if b[0] == b'-' { (true, &b[1..]) } else { (false, b) };
    if d.is_empty() || d.len() > 17 || !d.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let padded = d.len() > 1 && d[0] == b'0';
    if neg && (padded || (d.len() == 1 && d[0] == b'0')) {
        return None;
    }
    let mut v: i64 = 0;
    for &c in d {
        v = v * 10 + (c - b'0') as i64;
    }
    Some((if neg { -v } else { v }, padded))
}

/// Check that every cell is an integer with a shared zero-padding width.
/// Returns the values and the width (0 = canonical).
pub fn int_column(cells: &[&str]) -> Option<(Vec<i64>, usize)> {
    let mut vals = Vec::with_capacity(cells.len());
    let mut padded = false;
    for c in cells {
        let (v, p) = int_cell(c)?;
        padded |= p;
        vals.push(v);
    }
    if !padded {
        return Some((vals, 0));
    }
    let w = cells[0].len();
    if cells.iter().all(|c| c.len() == w && !c.starts_with('-')) {
        Some((vals, w))
    } else {
        None
    }
}

pub fn fmt_int(v: i64, w: usize) -> String {
    if w == 0 {
        v.to_string()
    } else {
        format!("{:0>w$}", v, w = w)
    }
}

pub fn fmt_delta(d: i64) -> String {
    format!("{:+}", d)
}

pub fn parse_delta(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 2 || (b[0] != b'+' && b[0] != b'-') {
        return None;
    }
    s[1..].parse::<i64>().ok().map(|v| if b[0] == b'-' { -v } else { v })
}

// ---------------------------------------------------------------------------
// Time codec
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TimeFmt {
    pub date: bool,
    pub dsep: u8,
    pub fsep: u8,
    pub fw: u8,
    pub z: bool,
}

fn dig(b: &[u8]) -> Option<i64> {
    let mut v = 0i64;
    for &c in b {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as i64;
    }
    Some(v)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

impl TimeFmt {
    pub fn spec(&self) -> String {
        let mut s = String::from("t");
        s.push(if self.date { 'D' } else { 'H' });
        if self.date {
            s.push(if self.dsep == b'T' { 'T' } else { '_' });
        }
        if self.fw == 0 {
            s.push('n');
        } else {
            s.push(self.fsep as char);
            s.push((b'0' + self.fw) as char);
        }
        if self.z {
            s.push('Z');
        }
        s
    }

    pub fn from_spec(s: &str) -> Option<TimeFmt> {
        let b = s.as_bytes();
        if b.len() < 3 || b[0] != b't' {
            return None;
        }
        let mut i = 1;
        let date = match b[i] {
            b'D' => true,
            b'H' => false,
            _ => return None,
        };
        i += 1;
        let mut dsep = b' ';
        if date {
            dsep = match b.get(i)? {
                b'T' => b'T',
                b'_' => b' ',
                _ => return None,
            };
            i += 1;
        }
        let (fsep, fw) = match *b.get(i)? {
            b'n' => {
                i += 1;
                (0, 0)
            }
            c @ (b'.' | b',') => {
                let w = *b.get(i + 1)?;
                if !(b'1'..=b'9').contains(&w) {
                    return None;
                }
                i += 2;
                (c, w - b'0')
            }
            _ => return None,
        };
        let mut z = false;
        if b.get(i) == Some(&b'Z') {
            z = true;
            i += 1;
        }
        if i != b.len() {
            return None;
        }
        Some(TimeFmt { date, dsep, fsep, fw, z })
    }

    /// Detect a timestamp at the start of `b`; returns the format and its length.
    pub fn prefix(b: &[u8]) -> Option<(TimeFmt, usize)> {
        let mut i = 0;
        let mut date = false;
        let mut dsep = b' ';
        if b.len() >= 19
            && b[4] == b'-'
            && b[7] == b'-'
            && dig(&b[0..4]).is_some()
            && dig(&b[5..7]).is_some()
            && dig(&b[8..10]).is_some()
            && (b[10] == b'T' || b[10] == b' ')
        {
            date = true;
            dsep = b[10];
            i = 11;
        }
        if b.len() < i + 8
            || b[i + 2] != b':'
            || b[i + 5] != b':'
            || dig(&b[i..i + 2]).is_none()
            || dig(&b[i + 3..i + 5]).is_none()
            || dig(&b[i + 6..i + 8]).is_none()
        {
            return None;
        }
        i += 8;
        let mut fsep = 0;
        let mut fw = 0u8;
        if i < b.len() && (b[i] == b'.' || b[i] == b',') {
            let mut j = i + 1;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let w = j - i - 1;
            if (1..=9).contains(&w) {
                fsep = b[i];
                fw = w as u8;
                i = j;
            }
        }
        let mut z = false;
        if i < b.len() && b[i] == b'Z' {
            z = true;
            i += 1;
        }
        Some((TimeFmt { date, dsep, fsep, fw, z }, i))
    }

    pub fn detect(s: &str) -> Option<TimeFmt> {
        match TimeFmt::prefix(s.as_bytes()) {
            Some((f, l)) if l == s.len() => Some(f),
            _ => None,
        }
    }

    pub fn parse(&self, s: &str) -> Option<i64> {
        if TimeFmt::detect(s)? != *self {
            return None;
        }
        let b = s.as_bytes();
        let mut i = 0;
        let mut days = 0;
        if self.date {
            let y = dig(&b[0..4])?;
            let m = dig(&b[5..7])?;
            let d = dig(&b[8..10])?;
            if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
                return None;
            }
            days = days_from_civil(y, m, d);
            i = 11;
        }
        let h = dig(&b[i..i + 2])?;
        let mi = dig(&b[i + 3..i + 5])?;
        let se = dig(&b[i + 6..i + 8])?;
        if h > 23 || mi > 59 || se > 59 {
            return None;
        }
        let mut frac = 0;
        if self.fw > 0 {
            frac = dig(&b[i + 9..i + 9 + self.fw as usize])?;
        }
        let secs = days * 86400 + h * 3600 + mi * 60 + se;
        Some(secs * 10i64.pow(self.fw as u32) + frac)
    }

    pub fn format(&self, v: i64) -> String {
        let mut s = String::with_capacity(32);
        self.format_into(v, &mut s);
        s
    }

    pub fn format_into(&self, v: i64, s: &mut String) {
        let scale = 10i64.pow(self.fw as u32);
        let secs = v.div_euclid(scale);
        let frac = v.rem_euclid(scale);
        let sod = if self.date {
            let (y, m, d) = civil_from_days(secs.div_euclid(86400));
            push_n(s, y, 4);
            s.push('-');
            push_n(s, m, 2);
            s.push('-');
            push_n(s, d, 2);
            s.push(self.dsep as char);
            secs.rem_euclid(86400)
        } else {
            secs
        };
        push_n(s, sod / 3600, 2);
        s.push(':');
        push_n(s, (sod / 60) % 60, 2);
        s.push(':');
        push_n(s, sod % 60, 2);
        if self.fw > 0 {
            s.push(self.fsep as char);
            push_n(s, frac, self.fw as usize);
        }
        if self.z {
            s.push('Z');
        }
    }
}

/// Append a non-negative number zero-padded to at least `w` digits.
fn push_n(s: &mut String, v: i64, w: usize) {
    let mut buf = [0u8; 20];
    let mut i = 20;
    let mut x = v.unsigned_abs();
    loop {
        i -= 1;
        buf[i] = b'0' + (x % 10) as u8;
        x /= 10;
        if x == 0 {
            break;
        }
    }
    for _ in (20 - i)..w {
        s.push('0');
    }
    s.push_str(std::str::from_utf8(&buf[i..]).unwrap_or("0"));
}

/// Append a signed delta such as `+5` or `-12`.
pub fn push_delta(s: &mut String, d: i64) {
    s.push(if d < 0 { '-' } else { '+' });
    push_n(s, d, 1);
}