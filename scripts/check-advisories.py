#!/usr/bin/env python3

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from collections.abc import Iterable
from datetime import date, datetime, timezone
from pathlib import Path
from typing import NamedTuple

ROOT = Path(__file__).resolve().parent.parent
SHIPPED_MANIFEST = "crates/meridian-cli/Cargo.toml"
UNUSED_IGNORE = "advisory-not-detected"
ADVISORY_ID = re.compile(r"RUSTSEC-\d{4}-\d{4}")
REVIEW_BY = re.compile(r"Review by (\d{4}-\d{2}-\d{2})")


class Finding(NamedTuple):
    kind: str
    subject: str
    crate: str

    def __str__(self) -> str:
        return f"{self.crate}: {self.kind} ({self.subject})"


def read_toml(path: Path) -> dict:
    try:
        return tomllib.loads(path.read_text())
    except (OSError, tomllib.TOMLDecodeError) as error:
        raise ValueError(f"could not read {path.name}: {error}") from error


def shipped_targets(root: Path) -> list[str]:
    targets = read_toml(root / "about.toml").get("targets")
    if not isinstance(targets, list) or not targets or not all(
        isinstance(target, str) and target for target in targets
    ):
        raise ValueError("about.toml lists no shipped targets")
    return targets


def diagnostic_findings(fields: dict) -> set[Finding]:
    kind = fields["code"]
    advisory = (fields.get("advisory") or {}).get("id")
    crates = [graph["Krate"] for graph in fields.get("graphs", [])]
    if not crates:
        raise ValueError(f"cargo-deny named no crate for {advisory or kind}")
    return {
        Finding(kind, advisory or crate["version"], crate["name"]) for crate in crates
    }


def parse_report(report: str) -> set[Finding]:
    findings: set[Finding] = set()
    errors = 0
    reported = None
    for line in report.splitlines():
        try:
            entry = json.loads(line)
            fields = entry["fields"]
            if entry["type"] == "summary":
                reported = fields["advisories"]["errors"]
            elif entry["type"] == "diagnostic" and fields["severity"] == "error":
                errors += 1
                findings |= diagnostic_findings(fields)
        except (json.JSONDecodeError, KeyError, TypeError) as error:
            raise ValueError(f"cargo-deny printed an unreadable line: {line[:400]}") from error
    if reported is None:
        raise ValueError(f"cargo-deny did not finish: {report.strip()[:400]}")
    if reported != errors:
        raise ValueError(f"cargo-deny counted {reported} errors but described {errors}")
    return findings


def scan(cargo_deny: Path, manifest: Path, scope: Iterable[str] = ()) -> set[Finding]:
    command = [
        str(cargo_deny), "--format", "json", "--locked",
        "--config", str(ROOT / "deny.toml"), "--manifest-path", str(manifest), *scope,
        "check", "advisories", "--allow", UNUSED_IGNORE,
    ]
    try:
        result = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
    except OSError as error:
        raise ValueError(f"could not run cargo-deny: {error}") from error
    findings = parse_report(result.stderr)
    if (result.returncode == 0) == bool(findings):
        raise ValueError(f"cargo-deny exited {result.returncode} with {len(findings)} findings")
    return findings


def extract_revision(revision: str, destination: Path) -> None:
    archive = destination / "base.tar"
    result = subprocess.run(
        ["git", "archive", "--format=tar", f"--output={archive}", "--end-of-options",
         f"{revision}^{{commit}}"],
        cwd=ROOT, capture_output=True, text=True,
    )
    if result.returncode != 0:
        raise ValueError(f"no commit to compare with at {revision!r}: {result.stderr.strip()}")
    with tarfile.open(archive) as tar:
        tar.extractall(destination / "tree", filter="data")


def introduced(cargo_deny: Path, base: str) -> tuple[set[Finding], set[Finding]]:
    current = scan(cargo_deny, ROOT / "Cargo.toml")
    if not current:
        return set(), set()
    with tempfile.TemporaryDirectory() as directory:
        extract_revision(base, Path(directory))
        previous = scan(cargo_deny, Path(directory, "tree/Cargo.toml"))
    return current - previous, current & previous


def shipped(cargo_deny: Path) -> set[Finding]:
    scope = ["--exclude-dev"]
    for target in shipped_targets(ROOT):
        scope += ["--target", target]
    return scan(cargo_deny, ROOT / SHIPPED_MANIFEST, scope)


def ignored_advisories(root: Path) -> dict[str, list[date]]:
    ignored: dict[str, list[date]] = {}
    for entry in read_toml(root / "deny.toml")["advisories"].get("ignore", []):
        advisory, reason = (
            (entry, "") if isinstance(entry, str) else (entry.get("id"), entry.get("reason", ""))
        )
        if advisory:
            ignored.setdefault(advisory, []).extend(review_dates(reason))
    for advisory in read_toml(root / ".cargo/audit.toml")["advisories"].get("ignore", []):
        ignored.setdefault(advisory, [])
    for line in (root / "CONTRIBUTING.md").read_text().splitlines():
        if line.startswith("|"):
            for advisory in ADVISORY_ID.findall(line):
                if advisory in ignored:
                    ignored[advisory] += review_dates(line)
    return ignored


def review_dates(text: str) -> list[date]:
    return [date.fromisoformat(found) for found in REVIEW_BY.findall(text)]


def exception_problems(root: Path, today: date) -> list[str]:
    problems = []
    for advisory, dates in sorted(ignored_advisories(root).items()):
        if not dates:
            problems.append(f"{advisory} is ignored without a review date")
        elif min(dates) < today:
            problems.append(f"{advisory} was due for review by {min(dates)}")
    return problems


def report(problems: Iterable[object], passed: str) -> int:
    lines = sorted(str(problem) for problem in problems)
    for line in lines:
        print(f"advisories: {line}", file=sys.stderr)
    if lines:
        return 1
    print(f"advisories: {passed}")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--cargo-deny", type=Path, default=ROOT / ".cargo-tools/bin/cargo-deny")
    modes = parser.add_subparsers(dest="mode", required=True)
    modes.add_parser("introduced").add_argument("--base", required=True)
    modes.add_parser("shipped")
    modes.add_parser("exceptions")
    args = parser.parse_args()

    try:
        if args.mode == "introduced":
            added, known = introduced(args.cargo_deny, args.base)
            for finding in sorted(known):
                print(f"advisories: already present before this change: {finding}")
            return report(added, "this change adds none")
        if args.mode == "shipped":
            return report(shipped(args.cargo_deny), "none in what ships")
        return report(
            exception_problems(ROOT, datetime.now(timezone.utc).date()),
            "every exception is dated and current",
        )
    except (ValueError, KeyError, OSError) as error:
        print(f"advisories: could not check: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
