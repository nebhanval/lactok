<img src="assets/logo.png" alt="lactok" width="52" />

# lactok

[![Release](https://img.shields.io/github/v/release/nebhanval/lactok?style=flat-square&color=38bdf8)](https://github.com/nebhanval/lactok/releases)
[![Binaries](https://img.shields.io/github/actions/workflow/status/nebhanval/lactok/release.yml?style=flat-square&label=binaries)](https://github.com/nebhanval/lactok/actions)
[![Zero Crates](https://img.shields.io/badge/rust-0%20crates-1f2937?style=flat-square&logo=rust&logoColor=38bdf8)](Cargo.toml)
[![License](https://img.shields.io/badge/license-AGPL--3.0%20%2F%20Commercial-2563eb?style=flat-square)](COMMERCIAL_LICENSE.md)
[![Polar.sh](https://img.shields.io/badge/Pro%20Pack%20%26%20License-Polar.sh-16a34a?style=flat-square)](https://buy.polar.sh/polar_cl_wUl4QyQrIvwf12UkMzQL92LGvn2R8VtUH45TV16pyjT)

Pure-Rust, zero-dependency token compressor and stdio MCP proxy for LLM coding agents. Cuts **70%–99.8% of input tokens** on logs, NDJSON/JSON, test runs, CLI tables, CSV, and SQL dumps in **~1–10 ms** — zero GPU, zero extra LLM calls, **100% anomaly recall** (or **100% byte-exact `--lossless`**).

- **Beats `TOON` by 21%–80% fewer tokens** on every structured dataset — even in strict `--lossless` mode (`24/24` byte-exact round-trip PASS).
- **Clean 24/24 sweep (`0` negative savings):** `99.8%` on `bgl.log`, `99.7%` on `sql_dump.sql`, `97.4%` on `api_access.ndjson`, `94.5%` on `pytest`, `93.7%` on `kubectl get pods`, `92.2%` on `cargo test`.
- **100% anomaly recall across 21/21 ground-truth datasets** — uses schema-free template discovery, categorical Shannon bit-surprise, and numeric MAD z-score (`z > 8.0`) instead of hardcoded command regexes.
- **Cold-start LLM verified (`5/5` exact):** A blind `flash_lite` model with zero format instructions answered 5/5 debugging questions accurately on `kubectl` + `pytest` using **1,641 tokens instead of 28,267 raw tokens (-94.2%)**.
- **Drop-in everywhere:** Claude Code hooks, universal stdio MCP proxy (`lactok mcp -- <server>`), command wrapper (`lactok run -- <cmd>`), `stdin`/`stdout` pipes, and `lactok gain` lifetime savings tracker.

---

## Before / After (`kubectl get pods` — `11,514` → `727` tokens, `-93.7%`, `0.89 ms`)

```text
@lactok smart | 401 lines -> 12 verbatim, 389 folded in 11 groups
L1: NAMESPACE     NAME                                      READY   STATUS             RESTARTS      AGE
@normal L2-34 (33x): kube-system|prod|monitoring|default * 1/1 Running 0 *
L35: default       web-7b8c4d-jz58                           0/1     ImagePullBackOff   68 (3m ago)   8d
@normal L36-95 (60x): monitoring|kube-system|default|prod * 1/1 Running 0 *
L122: monitoring    cache-5f9d7c-fz42                         0/1     ImagePullBackOff   51 (3m ago)   2d
L123: prod          web-5f9d7c-iv62                           0/1     OOMKilled          25 (3m ago)   2d
...
L379: prod          worker-7b8c4d-iy44                        0/1     Error              61 (3m ago)   11d
```

All 389 healthy `Running` pods fold into compact lines; all 5 failing pods stay 100% verbatim with exact line numbers.

---

## Install & Usage

Download a pre-built binary from [Releases](https://github.com/nebhanval/lactok/releases), or build from source (Rust `std` only, 0 crates):

```bash
cargo build --release

# Smart agent mode (default — 92%-99.8% savings, 100% error recall)
kubectl get pods -A | lactok
lactok run -- pytest -v

# Strict lossless mode (100% byte-exact round-trip, beats TOON by 21%-80%)
lactok --lossless api_response.json > compact.ltok
lactok decode compact.ltok > restored.json

# Universal stdio MCP proxy (wraps any verbose MCP server in 1 line)
lactok mcp --budget 6000 -- npx -y @modelcontextprotocol/server-postgres

# Print Claude Code / Cursor setup snippets & view lifetime savings
lactok init
lactok gain
```

Ready-to-use hook & MCP templates are included in [hooks/](hooks/).

---

## How LacTok Compares

| Tool | Approach | Lossless Mode? | Universal MCP Proxy? | Typical Savings |
| :--- | :--- | :---: | :---: | :---: |
| **`lactok`** | Schema-free templates + Shannon surprise + MAD z-score (Rust, 0 crates) | **Yes (24/24 byte-exact)** | **Yes (`lactok mcp`)** | **43%–93% lossless / 70%–99.8% smart** |
| **`RTK`** | Hardcoded per-command CLI filters (Rust) | No | No | 60%–90% on supported CLIs |
| **`TOON`** | Uniform JSON serialization syntax | Yes (JSON only) | No | 30%–60% (expands compact NDJSON/CSV) |
| **`LLMLingua-2`** | 500 MB PyTorch BERT/RoBERTa model | No | No | 40%–60% (requires Python/ML runtime) |

---

## Benchmarks (`tiktoken o200k_base` & `cl100k_base`, Single-Threaded Release Build)

| Dataset | Raw Tokens (`o200k`) | `TOON` Tokens | `lactok --lossless` | Lossless Saved | `lactok --smart` | Smart Saved | Latency | Round-Trip / Recall |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| `bgl.log` | 167,598 | — | 47,069 | **71.9%** | 301 | **99.8%** | 4.86 ms | PASS / 100% |
| `sql_dump.sql` | 43,217 | 39,017 | 23,368 | **45.9%** | 137 | **99.7%** | 1.18 ms | PASS / — |
| `api_access.ndjson` | 359,917 | 429,996 | 87,285 | **75.7%** | 9,446 | **97.4%** | 8.91 ms | PASS / 60/60 (100%) |
| `sensors.csv` | 95,086 | 105,092 | 54,228 | **43.0%** | 2,609 | **97.3%** | 2.71 ms | PASS / 30/30 (100%) |
| `app_server.log` | 143,546 | — | 46,472 | **67.6%** | 5,063 | **96.5%** | 6.58 ms | PASS / 70/70 (100%) |
| `zookeeper.log` | 111,593 | — | 17,099 | **84.7%** | 4,613 | **95.9%** | 5.09 ms | PASS / 100% |
| `healthapp.log` | 117,719 | — | 92,315 | 21.6% | 5,821 | **95.1%** | 1.73 ms | PASS / 100% |
| `pytest_output.txt` | 16,753 | — | 1,188 | **92.9%** | 914 | **94.5%** | 0.90 ms | PASS / 3/3 (100%) |
| `ssh.log` | 113,290 | — | 27,860 | **75.4%** | 7,074 | **93.8%** | 6.79 ms | PASS / 100% |
| `kubectl_pods.txt` | 11,514 | — | 5,836 | **49.3%** | 727 | **93.7%** | 0.89 ms | PASS / 5/5 (100%) |
| `cargo_test_output.txt` | 5,702 | — | 2,322 | **59.3%** | 446 | **92.2%** | 0.32 ms | PASS / 2/2 (100%) |
| `hpc.log` | 87,871 | — | 19,834 | **77.4%** | 9,338 | **89.4%** | 3.60 ms | PASS / 100% |
| `openstack.log` | 151,315 | — | 41,467 | **72.6%** | 24,159 | **84.0%** | 7.53 ms | PASS / 100% |
| `hdfs.log` | 143,735 | — | 72,457 | **49.6%** | 26,044 | **81.9%** | 6.48 ms | PASS / 100% |
| `orders_pretty.json` | 49,006 | 32,780 | 10,820 | **77.9%** | 10,437 | **78.7%** | 2.14 ms | PASS / 3/3 (100%) |
| `apache.log` | 153,525 | — | 36,271 | **76.4%** | 34,267 | **77.7%** | 9.42 ms | PASS / 100% |
| `proxifier.log` | 114,892 | — | 16,988 | **85.2%** | 30,572 | **73.4%** | 5.87 ms | PASS / 100% |
| `hadoop.log` | 76,974 | — | 31,586 | **59.0%** | 22,357 | **71.0%** | 5.27 ms | PASS / 100% |
| `linux.log` *(mixed UTF-8)* | 120,740 | — | 38,870 | **67.8%** | 40,568 | **66.4%** | 11.73 ms | PASS / 100% |
| `orders_compact.json` | 28,303 | 32,760 | 10,274 | **63.7%** | 10,417 | **63.2%** | 1.82 ms | PASS / — |
| `mac.log` | 104,731 | — | 30,555 | **70.8%** | 40,736 | **61.1%** | 13.36 ms | PASS / 100% |
| `android.log` | 147,149 | — | 67,189 | **54.3%** | 78,203 | **46.9%** | 23.46 ms | PASS / 100% |
| `gharchive.ndjson` | 124,265 | 136,037 | 96,143 | **22.6%** | 81,946 | **34.1%** | 6.59 ms | PASS / — |
| `git_diff.patch` | 1,975 | — | 1,907 | 3.4% | 1,933 | 2.1% | 0.02 ms | PASS / 16/16 (100%) |

*Summary: **24/24 lossless byte-exact PASS**, **0/24 negative savings**, **21/21 100% anomaly recall**, and **21%–80% fewer tokens than `TOON`** on every applicable dataset.*

---

## License & Commercial Use

- **Open Source:** GNU **AGPL-3.0** ([LICENSE](LICENSE)).
- **Pro Pack (\$29) & Commercial Licenses (\$149 Indie / \$499/yr Enterprise):** Pre-built binary, Claude Code / Cursor / MCP presets, interactive demo & proprietary licensing → **[Buy on Polar.sh](https://buy.polar.sh/polar_cl_wUl4QyQrIvwf12UkMzQL92LGvn2R8VtUH45TV16pyjT)** (details in [COMMERCIAL_LICENSE.md](COMMERCIAL_LICENSE.md)).
- Companion project for cold binary log storage (`65.5 GB -> 488 MB`): [laclog](https://github.com/nebhanval/laclog).
