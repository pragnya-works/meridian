#!/usr/bin/env python3

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MINIMUM_WAIT = 60
WAIT = re.compile(
    r"(?:(?<!shutdown_)timeout\(|Instant::now\(\)\s*\+|const \w*(?:DEADLINE|LIMIT|WAIT|TIMEOUT): Duration =)"
    r"\s*(?:\w+::)*Duration::(?:from_secs\((\d+)\)|from_millis\(([\d_]+)\))"
)


INLINE_TESTS = re.compile(r"#\[cfg\(test\)\]\s*mod \w+ \{")


def seconds(wait: re.Match) -> float:
    return int(wait[1]) if wait[1] else int(wait[2]) / 1000


def expects_timeout(after: str) -> bool:
    return ".is_err()" in "".join(after.splitlines(True)[:3])


def test_code_start(path: Path, text: str) -> int:
    if "tests" in path.parts or path.name == "tests.rs":
        return 0
    module = INLINE_TESTS.search(text)
    return module.start() if module else len(text)


def short_waits(root: Path = ROOT) -> list[str]:
    problems = []
    for path in sorted(root.glob("crates/**/*.rs")):
        text = path.read_text(errors="replace")
        for wait in WAIT.finditer(text, test_code_start(path.relative_to(root), text)):
            if seconds(wait) >= MINIMUM_WAIT or expects_timeout(text[wait.end():]):
                continue
            line = text.count("\n", 0, wait.start()) + 1
            problems.append(f"{path.relative_to(root)}:{line} gives up after {seconds(wait):g}s")
    return problems


def main() -> int:
    problems = short_waits()
    for problem in problems:
        print(f"test waits: {problem}", file=sys.stderr)
    if problems:
        print(
            f"test waits: CI runners are slow; wait at least {MINIMUM_WAIT}s for something "
            "that must happen, or assert .is_err() when it must not",
            file=sys.stderr,
        )
        return 1
    print("test waits passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
