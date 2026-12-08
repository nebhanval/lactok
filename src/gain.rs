//! Lightweight lifetime token-savings tracker stored in ~/.lactok/stats.log.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

fn stats_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".lactok").join("stats.log"))
}

pub fn record(mode: &str, raw_bytes: usize, out_bytes: usize, raw_tok: usize, out_tok: usize) {
    let Some(path) = stats_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{}\t{}\t{}\t{}\t{}", mode, raw_bytes, out_bytes, raw_tok, out_tok);
    }
}

fn fmt_num(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

pub fn show(reset: bool) -> Result<(), String> {
    let path = stats_path().ok_or_else(|| "cannot resolve home directory".to_string())?;
    if reset {
        if path.exists() {
            fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
        println!("lactok gain: stats reset.");
        return Ok(());
    }
    let content = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(_) => {
            println!("lactok gain: no tracked runs yet.");
            println!("Use `lactok run -- <cmd>`, `lactok mcp -- <server>`, or `--track` to record savings.");
            return Ok(());
        }
    };
    let (mut calls, mut in_b, mut out_b, mut in_t, mut out_t) = (0u64, 0u64, 0u64, 0u64, 0u64);
    for line in content.lines() {
        let mut p = line.split('\t');
        let _mode = p.next();
        let (Some(rb), Some(ob), Some(rt), Some(ot)) = (p.next(), p.next(), p.next(), p.next()) else { continue };
        let (Ok(rb), Ok(ob), Ok(rt), Ok(ot)) = (rb.parse::<u64>(), ob.parse::<u64>(), rt.parse::<u64>(), ot.parse::<u64>()) else { continue };
        calls += 1;
        in_b += rb;
        out_b += ob;
        in_t += rt;
        out_t += ot;
    }
    if calls == 0 {
        println!("lactok gain: no tracked runs yet.");
        return Ok(());
    }
    let saved_t = in_t.saturating_sub(out_t);
    let pct = if in_t > 0 { (saved_t as f64 / in_t as f64) * 100.0 } else { 0.0 };
    let mult = if out_t > 0 { in_t as f64 / out_t as f64 } else { 1.0 };
    let est_usd_3 = (saved_t as f64 / 1_000_000.0) * 3.0;
    println!("LacTok Lifetime Savings ({} tracked calls)", fmt_num(calls));
    println!("  Raw input:      {} est. tokens ({:.2} MB)", fmt_num(in_t), in_b as f64 / 1_048_576.0);
    println!("  LacTok output:  {} est. tokens ({:.2} MB)", fmt_num(out_t), out_b as f64 / 1_048_576.0);
    println!("  Tokens saved:   {} (-{:.1}%, {:.1}x longer quota)", fmt_num(saved_t), pct, mult);
    println!("  Est. API value: ~${:.2} saved (at $3/MTok input)", est_usd_3);
    Ok(())
}
