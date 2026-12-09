#!/usr/bin/env python3
"""Compare a release binary slice with the committed size baseline."""

from __future__ import annotations

import argparse
import json
import sys
from datetime import date
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ALLOWED_INCREASE = 1.05


def load(path: Path) -> dict:
    return json.loads(path.read_text())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("target", choices=["aarch64-apple-darwin", "x86_64-apple-darwin"])
    parser.add_argument("--baseline", type=Path, default=ROOT / "binary-size-baseline.json")
    parser.add_argument("--write-baseline", action="store_true")
    args = parser.parse_args()

    try:
        size = args.binary.stat().st_size
    except OSError as error:
        print(f"binary size: cannot stat {args.binary}: {error}", file=sys.stderr)
        return 2

    if args.write_baseline:
        try:
            baseline = load(args.baseline) if args.baseline.exists() else {"targets": {}}
        except json.JSONDecodeError:
            baseline = {"targets": {}}
        baseline.setdefault("targets", {})[args.target] = {
            "bytes": size,
            "recorded_at": date.today().isoformat(),
        }
        baseline["reason"] = (
            "Release size ratchet. Update deliberately after reviewing the cause; "
            "CI fails increases over five percent."
        )
        args.baseline.write_text(json.dumps(baseline, indent=2) + "\n")
        print(f"binary size baseline for {args.target}: {size} bytes")
        return 0

    try:
        baseline = load(args.baseline)["targets"][args.target]
        reference = int(baseline["bytes"])
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
        print(f"binary size: cannot read baseline for {args.target}: {error}", file=sys.stderr)
        return 2

    ratio = size / reference if reference else 0.0
    print(
        f"binary size {args.target}: {size} bytes; baseline {reference} bytes; "
        f"change {(ratio - 1.0) * 100:.2f}%"
    )
    if ratio > ALLOWED_INCREASE:
        print(
            "binary size: increase exceeds 5%; review with cargo-bloat or deliberately update the baseline",
            file=sys.stderr,
        )
        return 1
    print("binary size ratchet passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
