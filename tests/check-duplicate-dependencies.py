#!/usr/bin/env python3
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts/check-duplicate-dependencies.py"


def lockfile(packages):
    entries = []
    for name, version in packages:
        entries.append(f'[[package]]\nname = "{name}"\nversion = "{version}"\n')
    return "\n".join(entries)


def baseline(duplicates):
    return {"duplicates": duplicates}


class DuplicateDependencyRatchetTests(unittest.TestCase):
    def run_check(self, lock_text, floor):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            lock_path = root / "Cargo.lock"
            baseline_path = root / "baseline.json"
            lock_path.write_text(lock_text)
            baseline_path.write_text(json.dumps(floor))
            return subprocess.run(
                ["python3", str(SCRIPT), str(lock_path), "--baseline", str(baseline_path)],
                text=True,
                capture_output=True,
            )

    def test_equal_duplicates_pass(self):
        result = self.run_check(
            lockfile([("a", "1"), ("a", "2"), ("b", "1")]),
            baseline({"a": 2}),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("ratchet passed", result.stdout)

    def test_new_duplicate_fails(self):
        result = self.run_check(
            lockfile([("a", "1"), ("a", "2"), ("b", "1"), ("b", "2")]),
            baseline({"a": 2}),
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("b is newly duplicated", result.stderr)

    def test_increased_version_count_fails(self):
        result = self.run_check(
            lockfile([("a", "1"), ("a", "2"), ("a", "3")]),
            baseline({"a": 2}),
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("a versions 3 > 2", result.stderr)

    def test_decreased_version_count_passes(self):
        result = self.run_check(
            lockfile([("a", "1"), ("a", "2")]),
            baseline({"a": 3}),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("a versions 2 < 3", result.stdout)

    def test_eliminated_duplicate_passes(self):
        result = self.run_check(lockfile([("a", "1")]), baseline({"a": 2}))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("a duplicate eliminated", result.stdout)

    def test_missing_baseline_duplicates_fail_closed(self):
        result = self.run_check(lockfile([("a", "1")]), {})
        self.assertEqual(result.returncode, 2)
        self.assertIn("could not read baseline", result.stderr)

    def test_write_baseline_records_counts(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            lock_path = root / "Cargo.lock"
            baseline_path = root / "baseline.json"
            lock_path.write_text(lockfile([("a", "1"), ("a", "2"), ("b", "1")]))
            result = subprocess.run(
                [
                    "python3",
                    str(SCRIPT),
                    str(lock_path),
                    "--baseline",
                    str(baseline_path),
                    "--write-baseline",
                ],
                text=True,
                capture_output=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            written = json.loads(baseline_path.read_text())
            self.assertEqual(written["duplicates"], {"a": 2})


if __name__ == "__main__":
    unittest.main()
