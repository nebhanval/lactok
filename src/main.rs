mod core;
mod gain;
mod json;
mod lossless;
mod mcp;
mod smart;
mod util;

use std::io::{IsTerminal, Read, Write};
use std::process::{Command, Stdio};
use std::time::Instant;

const USAGE: &str = "lactok v1.0.0 - token compression for LLM context

USAGE:
  lactok [--smart | --lossless] [--budget N] [--no-verify] [--stats] [--track] [FILE]
  lactok decode [FILE]
  lactok mcp [--lossless] [--budget N] [--min-bytes N] -- <server-cmd> [args...]
  lactok run [--lossless] [--budget N] -- <cmd> [args...]
  lactok gain [--reset]
  lactok init [claude | mcp]

With no FILE, input is read from stdin. Default mode is --smart.
  --smart       fold repetitive rows, keep every anomaly verbatim with line numbers
  --lossless    exact round-trip notation (verified before output unless --no-verify)
  --budget N    shrink smart output toward ~N tokens (hard anomalies are never dropped silently)
  --stats       print sizes and timing to stderr
  --track       record token savings to ~/.lactok/stats.log (shown by `lactok gain`)
  --repeat N    with --stats, time N runs and report the median";

struct Args {
    lossless: bool,
    budget: Option<usize>,
    verify: bool,
    stats: bool,
    track: bool,
    repeat: usize,
    min_bytes: usize,
    file: Option<String>,
    rest: Vec<String>,
}

fn parse_args(a: &[String]) -> Result<Args, String> {
    let mut r = Args { lossless: false, budget: None, verify: true, stats: false, track: false, repeat: 1, min_bytes: 1500, file: None, rest: Vec::new() };
    let mut i = 0;
    let num = |i: &mut usize| -> Result<usize, String> {
        *i += 1;
        a.get(*i).and_then(|s| s.parse().ok()).ok_or_else(|| format!("{} needs a number", a[*i - 1]))
    };
    while i < a.len() {
        match a[i].as_str() {
            "--lossless" => r.lossless = true,
            "--smart" => r.lossless = false,
            "--no-verify" => r.verify = false,
            "--verify" => r.verify = true,
            "--stats" => r.stats = true,
            "--track" => r.track = true,
            "--budget" => r.budget = Some(num(&mut i)?),
            "--repeat" => r.repeat = num(&mut i)?.max(1),
            "--min-bytes" => r.min_bytes = num(&mut i)?,
            "--" => {
                r.rest = a[i + 1..].to_vec();
                break;
            }
            s if s.starts_with("--") => return Err(format!("unknown option {}", s)),
            s => r.file = Some(s.to_string()),
        }
        i += 1;
    }
    Ok(r)
}

fn read_input(file: &Option<String>) -> Result<Vec<u8>, String> {
    match file {
        Some(f) => std::fs::read(f).map_err(|e| format!("{}: {}", f, e)),
        None => {
            if std::io::stdin().is_terminal() {
                return Err(USAGE.to_string());
            }
            let mut v = Vec::new();
            std::io::stdin().read_to_end(&mut v).map_err(|e| e.to_string())?;
            Ok(v)
        }
    }
}

fn median_ms(n: usize, mut f: impl FnMut()) -> f64 {
    f();
    let mut t: Vec<f64> = (0..n)
        .map(|_| {
            let s = Instant::now();
            f();
            s.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    t.sort_by(|a, b| a.partial_cmp(b).unwrap());
    t[t.len() / 2]
}

fn compress(input: &[u8], a: &Args) -> Vec<u8> {
    if a.lossless {
        lossless::encode(input, a.verify)
    } else {
        smart::compress(input, &smart::Opts { budget: a.budget })
    }
}

fn emit(out: &[u8]) -> Result<(), String> {
    let mut so = std::io::stdout().lock();
    so.write_all(out).and_then(|_| so.flush()).map_err(|e| e.to_string())
}

fn real_main() -> Result<i32, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match argv.first().map(|s| s.as_str()) {
        Some("-h") | Some("--help") => {
            println!("{}", USAGE);
            Ok(0)
        }
        Some("-V") | Some("--version") => {
            println!("lactok 1.0.0");
            Ok(0)
        }
        Some("gain") => {
            let reset = argv.get(1).map(|s| s.as_str()) == Some("--reset");
            gain::show(reset)?;
            Ok(0)
        }
        Some("init") => {
            let exe = std::env::current_exe()
                .ok()
                .and_then(|p| p.to_str().map(|s| s.replace('\\', "/")))
                .unwrap_or_else(|| "lactok".to_string());
            let target = argv.get(1).map(|s| s.as_str()).unwrap_or("all");
            if target == "claude" || target == "all" {
                println!("# Claude Code (.claude/settings.json PostToolUse hook):");
                println!("{{");
                println!("  \"hooks\": {{");
                println!("    \"PostToolUse\": [{{");
                println!("      \"matcher\": \"Bash|Read|Grep\",");
                println!("      \"hooks\": [{{\"type\": \"command\", \"command\": \"python hooks/lactok_hook.py\", \"timeout\": 5}}]");
                println!("    }}]");
                println!("  }}");
                println!("}}\n");
            }
            if target == "mcp" || target == "all" {
                println!("# Cursor / Claude Desktop / Antigravity (mcp.json):");
                println!("{{");
                println!("  \"mcpServers\": {{");
                println!("    \"my-server\": {{");
                println!("      \"command\": \"{}\",", exe);
                println!("      \"args\": [\"mcp\", \"--budget\", \"6000\", \"--\", \"npx\", \"-y\", \"@modelcontextprotocol/server-postgres\"]");
                println!("    }}");
                println!("  }}");
                println!("}}");
            }
            Ok(0)
        }
        Some("decode") => {
            let a = parse_args(&argv[1..])?;
            let input = read_input(&a.file)?;
            emit(&lossless::decode(&input)?)?;
            Ok(0)
        }
        Some("mcp") => {
            let a = parse_args(&argv[1..])?;
            if a.rest.is_empty() {
                return Err("usage: lactok mcp [options] -- <server-cmd> [args...]".into());
            }
            Ok(mcp::run(&a.rest, mcp::Conf { lossless: a.lossless, budget: a.budget, min_bytes: a.min_bytes }))
        }
        Some("run") => {
            let a = parse_args(&argv[1..])?;
            if a.rest.is_empty() {
                return Err("usage: lactok run [options] -- <cmd> [args...]".into());
            }
            let o = Command::new(&a.rest[0]).args(&a.rest[1..]).stdin(Stdio::inherit()).output().map_err(|e| format!("{}: {}", a.rest[0], e))?;
            let mut all = o.stdout;
            all.extend_from_slice(&o.stderr);
            let out = compress(&all, &a);
            gain::record(
                if a.lossless { "run:lossless" } else { "run:smart" },
                all.len(),
                out.len(),
                util::est_tokens(&String::from_utf8_lossy(&all)),
                util::est_tokens(&String::from_utf8_lossy(&out)),
            );
            emit(&out)?;
            Ok(o.status.code().unwrap_or(1))
        }
        _ => {
            let a = parse_args(&argv)?;
            let input = read_input(&a.file)?;
            let out = compress(&input, &a);
            if a.track {
                gain::record(
                    if a.lossless { "lossless" } else { "smart" },
                    input.len(),
                    out.len(),
                    util::est_tokens(&String::from_utf8_lossy(&input)),
                    util::est_tokens(&String::from_utf8_lossy(&out)),
                );
            }
            emit(&out)?;
            if a.stats {
                let enc = median_ms(a.repeat, || {
                    let _ = compress(&input, &Args { verify: false, rest: Vec::new(), file: None, ..a });
                });
                let total = if a.lossless { median_ms(a.repeat, || drop(compress(&input, &a))) } else { enc };
                eprintln!(
                    "lactok: mode={} in_bytes={} out_bytes={} in_est_tokens={} out_est_tokens={} encode_ms={:.3} encode_verify_ms={:.3}",
                    if a.lossless { "lossless" } else { "smart" },
                    input.len(),
                    out.len(),
                    util::est_tokens(&String::from_utf8_lossy(&input)),
                    util::est_tokens(&String::from_utf8_lossy(&out)),
                    enc,
                    total
                );
            }
            Ok(0)
        }
    }
}

fn main() {
    match real_main() {
        Ok(c) => std::process::exit(c),
        Err(e) => {
            eprintln!("{}", e);
            std::process::exit(2);
        }
    }
}
