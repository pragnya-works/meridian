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


def diagnostic_counts(report: dict) -> dict[str, int]:
    diagnostics = report.get("diagnostics")
    if not isinstance(diagnostics, list):
        raise ValueError("report has no diagnostics list")
    counts: dict[str, int] = {}
    for diagnostic in diagnostics:
        if not isinstance(diagnostic, dict):
            raise ValueError("report contains a non-object diagnostic")
        code = diagnostic.get("code")
        if not isinstance(code, str) or not code:
            raise ValueError("report contains a diagnostic without a rule code")
        occurrences = diagnostic.get("occurrences", 1)
        if not isinstance(occurrences, int) or occurrences < 1:
            raise ValueError(f"diagnostic {code} has invalid occurrences {occurrences!r}")
        counts[code] = counts.get(code, 0) + occurrences
    return dict(sorted(counts.items()))


def values(report: dict) -> dict:
    if report.get("status") != "complete" or report.get("complete") is not True:
        raise ValueError("report is not a completed scan")
    score = report["audit"]["score"]
    if score.get("authoritative") is not True:
        raise ValueError("report score is not authoritative")
    return {
        "score": int(score["value"]),
        "dimensions": {name: int(score["dimensions"][name]) for name in DIMENSIONS},
        "diagnostics": diagnostic_counts(report),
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
            "reason": "Monthly diagnostic trend after reasoned suppressions; per-rule counts ratchet existing debt. Update deliberately after review.",
            **current,
        }
        args.baseline.write_text(json.dumps(baseline, indent=2) + "\n")
        print(f"rust-doctor trend baseline recorded at {current['score']}")
        return 0

    try:
        baseline = json.loads(args.baseline.read_text())
        floor = {
            "score": int(baseline["score"]),
            "dimensions": baseline["dimensions"],
            "diagnostics": baseline["diagnostics"],
        }
        if not isinstance(floor["diagnostics"], dict):
            raise ValueError("baseline diagnostics must be an object")
        floor["diagnostics"] = {
            str(code): int(count) for code, count in floor["diagnostics"].items()
        }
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

    current_diagnostics = current["diagnostics"]
    baseline_diagnostics = floor["diagnostics"]
    regressions = []
    improvements = []
    for code, count in sorted(current_diagnostics.items()):
        baseline_count = baseline_diagnostics.get(code, 0)
        if count > baseline_count:
            regressions.append(f"{code} occurrences {count} > {baseline_count}")
        elif count < baseline_count:
            improvements.append(f"{code} occurrences {count} < {baseline_count}")
    for code, baseline_count in sorted(baseline_diagnostics.items()):
        if code not in current_diagnostics and baseline_count:
            improvements.append(f"{code} eliminated (was {baseline_count})")
    failures.extend(regressions)

    print(
        f"rust-doctor score: {current['score']} (floor {floor['score']}); "
        + ", ".join(f"{name} {current['dimensions'][name]}" for name in DIMENSIONS)
    )
    print(
        "rust-doctor diagnostics: "
        f"{sum(current_diagnostics.values())} occurrences across {len(current_diagnostics)} rules "
        f"(baseline {sum(baseline_diagnostics.values())} across {len(baseline_diagnostics)})"
    )
    if improvements:
        print("rust-doctor improvements: " + "; ".join(improvements[:10]))
    if failures:
        print("rust-doctor trend regressed: " + "; ".join(failures), file=sys.stderr)
        return 1
    print("rust-doctor trend passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
