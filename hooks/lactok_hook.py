"""Claude Code PostToolUse hook wrapper for LacTok.
Reads hook JSON on stdin, compresses large tool outputs with `lactok --smart`,
and emits updated tool_response JSON only when compression saves >= 15% bytes.
"""
import json
import os
import shutil
import subprocess
import sys

MIN_BYTES = 4096
BUDGET = "6000"


def find_lactok() -> str:
    here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    for rel in ("target/release/lactok.exe", "target/release/lactok"):
        cand = os.path.join(here, rel)
        if os.path.isfile(cand):
            return cand
    return shutil.which("lactok") or "lactok"


def main() -> int:
    raw = sys.stdin.read()
    if not raw.strip():
        return 0
    try:
        payload = json.loads(raw)
    except json.JSONDecodeError:
        return 0

    resp = payload.get("tool_response")
    text = resp if isinstance(resp, str) else (resp.get("stdout") if isinstance(resp, dict) else None)
    if not isinstance(text, str) or len(text.encode("utf-8")) < MIN_BYTES:
        return 0

    exe = find_lactok()
    proc = subprocess.run(
        [exe, "--smart", "--track", "--budget", BUDGET],
        input=text.encode("utf-8"),
        capture_output=True,
        timeout=5,
    )
    if proc.returncode != 0 or not proc.stdout:
        return 0
    if len(proc.stdout) * 100 >= len(text.encode("utf-8")) * 85:
        return 0

    compressed = proc.stdout.decode("utf-8", "replace")
    out = {"hookSpecificOutput": {"hookEventName": "PostToolUse", "additionalContext": compressed}}
    sys.stdout.write(json.dumps(out))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
