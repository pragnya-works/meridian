#!/usr/bin/env python3
"""Executable architecture and file-size guardrails for the Rust workspace."""

from __future__ import annotations

import os
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FILE_LIMIT = 2000
CORE_FORBIDDEN = {
    "tokio",
    "reqwest",
    "rusqlite",
    "axum",
    "hyper",
    "portable-pty",
    "image",
}
HANDLER_LIMIT = 80


def run(*args: str) -> str:
    return subprocess.check_output(args, cwd=ROOT, text=True)


def base_ref() -> str | None:
    explicit = os.environ.get("MERIDIAN_ARCHITECTURE_BASE")
    candidates = [explicit] if explicit else []
    candidates += ["origin/main", "main"]
    for candidate in candidates:
        if candidate and subprocess.run(
            ["git", "rev-parse", "--verify", candidate],
            cwd=ROOT,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        ).returncode == 0:
            return candidate
    return None


def line_count(text: str) -> int:
    return len(text.splitlines())


def check_core_purity(errors: list[str]) -> None:
    manifest = ROOT / "crates/meridian-core/Cargo.toml"
    data = tomllib.loads(manifest.read_text())
    names = set()
    for section in ("dependencies", "dev-dependencies", "build-dependencies"):
        names.update(data.get(section, {}))
    found = sorted(names & CORE_FORBIDDEN)
    if found:
        errors.append(
            "meridian-core must stay pure; forbidden dependency/dependencies: "
            + ", ".join(found)
        )


def check_transport_handlers(errors: list[str]) -> None:
    path = ROOT / "crates/meridian-server/src/transport.rs"
    lines = path.read_text().splitlines()
    starts: list[tuple[str, int]] = []
    for index, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith(("fn ", "pub fn ", "async fn ", "pub async fn ")):
            starts.append((stripped, index))
    for position, (signature, start) in enumerate(starts):
        end = starts[position + 1][1] if position + 1 < len(starts) else len(lines)
        length = end - start
        name = signature.split("fn ", 1)[1].split("(", 1)[0]
        if name in {"read_attachment", "issue_ticket", "handle_request"} and length > HANDLER_LIMIT:
            errors.append(
                f"transport handler/helper `{name}` is {length} lines; "
                f"keep handlers thin (limit {HANDLER_LIMIT})"
            )


def check_file_ratchet(errors: list[str]) -> None:
    base = base_ref()
    if base is None:
        errors.append("cannot find a git base ref for the file-size ratchet")
        return
    files = run("git", "ls-files", "*.rs", "*.ts", "*.tsx", "*.js", "*.py", "*.sh").splitlines()
    for relative in files:
        path = ROOT / relative
        if not path.exists():
            continue
        current = line_count(path.read_text(errors="ignore"))
        if current <= FILE_LIMIT:
            continue
        try:
            previous_text = run("git", "show", f"{base}:{relative}")
        except subprocess.CalledProcessError:
            previous_text = ""
        previous = line_count(previous_text) if previous_text else 0
        if current > previous:
            errors.append(
                f"{relative} is already over {FILE_LIMIT} lines and grew "
                f"from {previous} to {current}; split it instead of adding more"
            )


def main() -> int:
    errors: list[str] = []
    check_core_purity(errors)
    check_transport_handlers(errors)
    check_file_ratchet(errors)
    if errors:
        for error in errors:
            print(f"architecture guard: {error}", file=sys.stderr)
        return 1
    print("architecture guards passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
