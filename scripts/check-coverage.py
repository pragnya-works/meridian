#!/usr/bin/env python3
"""Compare llvm-cov line coverage with the committed ratchet baseline."""

from __future__ import annotations

import argparse
import json
import sys
from datetime import date
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def line_percent(path: Path) -> float:
    data = json.loads(path.read_text())
    entries = data.get("data")
    if not entries:
        raise ValueError("coverage export has no data entries")
    totals = entries[0].get("totals", {}).get("lines")
    if not totals:
        raise ValueError("coverage export has no line totals")
    return float(totals["percent"])


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("coverage", type=Path, help="llvm-cov JSON export")
    parser.add_argument(
        "--baseline",
        type=Path,
        default=ROOT / "coverage-baseline.json",
        help="committed coverage ratchet baseline",
    )
    parser.add_argument(
        "--write-baseline",
        action="store_true",
        help="deliberately lower/raise the ratchet to this measurement",
    )
    args = parser.parse_args()

    try:
        current = line_percent(args.coverage)
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
        print(f"coverage ratchet: could not read coverage export: {error}", file=sys.stderr)
        return 2

    if args.write_baseline:
        baseline = {
            "metric": "lines.percent",
            "minimum_percent": round(current, 2),
            "recorded_at": date.today().isoformat(),
            "reason": "Initial cargo-llvm-cov/nextest workspace measurement; raise only after deliberate review.",
        }
        args.baseline.write_text(json.dumps(baseline, indent=2) + "\n")
        print(f"coverage ratchet baseline recorded at {current:.2f}%")
        return 0

    try:
        baseline = json.loads(args.baseline.read_text())
        minimum = float(baseline["minimum_percent"])
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
        print(f"coverage ratchet: could not read baseline: {error}", file=sys.stderr)
        return 2

    print(f"coverage: {current:.2f}% lines; ratchet floor: {minimum:.2f}%")
    if current + 0.005 < minimum:
        print(
            "coverage ratchet: line coverage dropped; cover the new code or deliberately update the baseline",
            file=sys.stderr,
        )
        return 1
    print("coverage ratchet passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
