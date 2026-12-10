#!/usr/bin/env python3
"""Ratchet duplicate crate versions recorded in Cargo.lock."""

from __future__ import annotations

import argparse
import json
import sys
import tomllib
from collections import Counter
from datetime import date
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def duplicate_counts(lockfile: Path) -> dict[str, int]:
    try:
        lock = tomllib.loads(lockfile.read_text())
    except (OSError, tomllib.TOMLDecodeError) as error:
        raise ValueError(f"could not read lockfile: {error}") from error
    packages = lock.get("package")
    if not isinstance(packages, list):
        raise ValueError("lockfile has no package list")
    versions = Counter()
    for package in packages:
        if not isinstance(package, dict) or not isinstance(package.get("name"), str):
            raise ValueError("lockfile contains a package without a valid name")
        versions[package["name"]] += 1
    return dict(sorted((name, count) for name, count in versions.items() if count > 1))


def load_baseline(path: Path) -> dict[str, int]:
    try:
        data = json.loads(path.read_text())
        duplicates = data["duplicates"]
        if not isinstance(duplicates, dict):
            raise ValueError("baseline duplicates must be an object")
        result = {str(name): int(count) for name, count in duplicates.items()}
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
        raise ValueError(f"could not read baseline: {error}") from error
    if any(count < 2 for count in result.values()):
        raise ValueError("baseline duplicate counts must be at least 2")
    return result


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("lockfile", type=Path, nargs="?", default=ROOT / "Cargo.lock")
    parser.add_argument(
        "--baseline",
        type=Path,
        default=ROOT / "dependency-duplicates-baseline.json",
    )
    parser.add_argument("--write-baseline", action="store_true")
    args = parser.parse_args()

    try:
        current = duplicate_counts(args.lockfile)
    except ValueError as error:
        print(f"dependency duplicate ratchet: {error}", file=sys.stderr)
        return 2

    if args.write_baseline:
        baseline = {
            "recorded_at": date.today().isoformat(),
            "reason": "Cargo.lock duplicate-version ratchet. Counts may only decrease unless a new duplicate is deliberately reviewed.",
            "duplicates": current,
        }
        args.baseline.write_text(json.dumps(baseline, indent=2) + "\n")
        print(
            "dependency duplicate baseline recorded: "
            f"{len(current)} crates, {sum(count - 1 for count in current.values())} extra versions"
        )
        return 0

    try:
        floor = load_baseline(args.baseline)
    except ValueError as error:
        print(f"dependency duplicate ratchet: {error}", file=sys.stderr)
        return 2

    regressions = []
    improvements = []
    for name, count in sorted(current.items()):
        baseline_count = floor.get(name, 0)
        if count > baseline_count:
            if baseline_count:
                regressions.append(f"{name} versions {count} > {baseline_count}")
            else:
                regressions.append(f"{name} is newly duplicated with {count} versions")
        elif count < baseline_count:
            improvements.append(f"{name} versions {count} < {baseline_count}")
    for name, baseline_count in sorted(floor.items()):
        if name not in current:
            improvements.append(f"{name} duplicate eliminated (was {baseline_count} versions)")

    print(
        "dependency duplicates: "
        f"{len(current)} crates, {sum(count - 1 for count in current.values())} extra versions; "
        f"baseline {len(floor)} crates, {sum(count - 1 for count in floor.values())} extra versions"
    )
    if improvements:
        print("dependency duplicate improvements: " + "; ".join(improvements[:10]))
    if regressions:
        print(
            "dependency duplicate ratchet regressed: " + "; ".join(regressions),
            file=sys.stderr,
        )
        return 1
    print("dependency duplicate ratchet passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
