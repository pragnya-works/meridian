#!/usr/bin/env python3

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FILE_LIMIT = 500
EMPTY_TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
ZERO_SHA = "0" * 40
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
THREAD_WRITER = "actor.rs"
THREAD_WRITE = re.compile(r"\.\s*append_command(_with_files)?\s*\(")


def run_bytes(*args: str) -> bytes:
    return subprocess.check_output(args, cwd=ROOT)


def resolve_treeish(candidate: str) -> str | None:
    result = subprocess.run(
        [
            "git",
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            f"{candidate}^{{tree}}",
        ],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
    )
    if result.returncode != 0:
        return None
    return result.stdout.strip()


def fetch_revision(revision: str) -> None:
    subprocess.run(["git", "fetch", "--quiet", "--no-tags", "origin", revision], cwd=ROOT)


def github_event_base() -> str | None:
    event = os.environ.get("GITHUB_EVENT_NAME")
    if event not in ("push", "pull_request"):
        return None
    event_path = os.environ.get("GITHUB_EVENT_PATH")
    if not event_path:
        raise ValueError(f"GitHub {event} event did not provide GITHUB_EVENT_PATH")
    try:
        payload = json.loads(Path(event_path).read_text())
    except (OSError, json.JSONDecodeError) as error:
        raise ValueError(f"GitHub {event} event payload is unreadable: {error}") from error
    if not isinstance(payload, dict):
        raise ValueError(f"GitHub {event} event payload is not an object")
    if event == "push":
        revision = payload.get("before")
        if revision == ZERO_SHA:
            return EMPTY_TREE
        field = "before"
    else:
        try:
            revision = payload["pull_request"]["base"]["sha"]
        except (KeyError, TypeError) as error:
            raise ValueError("GitHub pull_request event lacks a base SHA") from error
        field = "base"
    if (
        not isinstance(revision, str)
        or revision == ZERO_SHA
        or len(revision) != 40
        or any(character not in "0123456789abcdef" for character in revision)
    ):
        raise ValueError(f"GitHub {event} event payload has no valid {field} revision")
    if event == "push" and resolve_treeish(revision) is None:
        fetch_revision(revision)
    return revision


def base_ref(explicit: str | None = None) -> str | None:
    if explicit:
        resolved = resolve_treeish(explicit)
        if resolved is None:
            raise ValueError(f"--base `{explicit}` does not resolve to a readable git tree")
        return resolved

    event_base = github_event_base()
    if event_base is None:
        return resolve_treeish("origin/main") or resolve_treeish("main")
    resolved = resolve_treeish(event_base)
    if resolved is None:
        raise ValueError(f"GitHub event base `{event_base}` is not available; fetch the preceding revision")
    return resolved


def line_count(data: bytes) -> int:
    if not data:
        return 0
    return data.count(b"\n") + int(not data.endswith(b"\n"))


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


def is_test_source(path: Path) -> bool:
    return path.name == "tests.rs" or "tests" in path.parts


def check_single_thread_writer(errors: list[str]) -> None:
    source = ROOT / "crates/meridian-server/src"
    for path in sorted(source.rglob("*.rs")):
        relative = path.relative_to(source)
        if str(relative) == THREAD_WRITER or is_test_source(relative):
            continue
        if THREAD_WRITE.search(path.read_text()):
            errors.append(
                f"crates/meridian-server/src/{relative} saves commands itself; "
                f"only {THREAD_WRITER} may, because it keeps working threads in memory"
            )


def check_file_ratchet(errors: list[str], explicit_base: str | None = None) -> None:
    try:
        base = base_ref(explicit_base)
    except ValueError as error:
        errors.append(str(error))
        return
    if base is None:
        errors.append("cannot find a git base ref for the file-size ratchet")
        return
    files = [
        os.fsdecode(part)
        for part in run_bytes(
            "git", "ls-files", "-z", "--",
            "*.rs", "*.ts", "*.tsx", "*.js", "*.mjs", "*.css", "*.py", "*.sh",
        ).split(b"\0")
        if part
    ]
    for relative in files:
        path = ROOT / relative
        if not path.exists():
            continue
        try:
            current = line_count(path.read_bytes())
        except OSError as error:
            errors.append(f"{relative} cannot be read for the file-size ratchet: {error}")
            continue
        if current <= FILE_LIMIT:
            continue
        try:
            previous_data = run_bytes("git", "show", f"{base}:{relative}")
        except subprocess.CalledProcessError:
            previous_data = b""
        previous = line_count(previous_data)
        if current > previous:
            errors.append(
                f"{relative} is already over {FILE_LIMIT} lines and grew "
                f"from {previous} to {current}; split it instead of adding more"
            )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--base",
        help="git commit or tree used as the file-size ratchet baseline",
    )
    args = parser.parse_args()
    errors: list[str] = []
    check_core_purity(errors)
    check_transport_handlers(errors)
    check_single_thread_writer(errors)
    check_file_ratchet(errors, args.base)
    if errors:
        for error in errors:
            print(f"architecture guard: {error}", file=sys.stderr)
        return 1
    print("architecture guards passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
