#!/usr/bin/env python3
"""Compare a rust-doctor report with the committed monthly trend baseline."""

from __future__ import annotations

import argparse
import json
import sys
from datetime import date
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DIMENSIONS = ("security", "reliability", "maintainability", "performance", "dependencies")


def values(report: dict) -> dict:
    score = report["audit"]["score"]
    return {
        "score": int(score["value"]),
        "dimensions": {name: int(score["dimensions"][name]) for name in DIMENSIONS},
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("report", type=Path)
    parser.add_argument("--baseline", type=Path, default=ROOT / "rustdoctor-baseline.json")
    parser.add_argument("--write-baseline", action="store_true")
    args = parser.parse_args()

    try:
        report = json.loads(args.report.read_text())
        current = values(report)
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
        print(f"rust-doctor trend: invalid report: {error}", file=sys.stderr)
        return 2

    if args.write_baseline:
        baseline = {
            "recorded_at": date.today().isoformat(),
            "reason": "Monthly diagnostic trend after reasoned suppressions; update deliberately after review.",
            **current,
        }
        args.baseline.write_text(json.dumps(baseline, indent=2) + "\n")
        print(f"rust-doctor trend baseline recorded at {current['score']}")
        return 0

    try:
        baseline = json.loads(args.baseline.read_text())
        floor = {"score": int(baseline["score"]), "dimensions": baseline["dimensions"]}
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
        print(f"rust-doctor trend: invalid baseline: {error}", file=sys.stderr)
        return 2

    failures = []
    if current["score"] < floor["score"]:
        failures.append(f"score {current['score']} < {floor['score']}")
    for name in DIMENSIONS:
        if current["dimensions"][name] < int(floor["dimensions"][name]):
            failures.append(
                f"{name} {current['dimensions'][name]} < {floor['dimensions'][name]}"
            )
    print(
        f"rust-doctor score: {current['score']} (floor {floor['score']}); "
        + ", ".join(f"{name} {current['dimensions'][name]}" for name in DIMENSIONS)
    )
    if failures:
        print("rust-doctor trend regressed: " + "; ".join(failures), file=sys.stderr)
        return 1
    print("rust-doctor trend passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
