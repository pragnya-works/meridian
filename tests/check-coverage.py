#!/usr/bin/env python3
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts/check-coverage.py"


def export(percent):
    return {
        "data": [
            {
                "totals": {
                    "lines": {
                        "count": 100,
                        "covered": percent,
                        "percent": float(percent),
                    }
                }
            }
        ]
    }


class CoverageRatchetTests(unittest.TestCase):
    def run_check(self, percent, baseline_percent):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            coverage = root / "coverage.json"
            baseline = root / "baseline.json"
            coverage.write_text(json.dumps(export(percent)))
            baseline.write_text(json.dumps({"minimum_percent": baseline_percent}))
            return subprocess.run(
                ["python3", str(SCRIPT), str(coverage), "--baseline", str(baseline)],
                text=True,
                capture_output=True,
            )

    def test_equal_coverage_passes(self):
        result = self.run_check(72.5, 72.5)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("ratchet passed", result.stdout)

    def test_lower_coverage_fails(self):
        result = self.run_check(72.4, 72.5)
        self.assertEqual(result.returncode, 1)
        self.assertIn("coverage dropped", result.stderr)

    def test_write_baseline_records_measurement(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            coverage = root / "coverage.json"
            baseline = root / "baseline.json"
            coverage.write_text(json.dumps(export(71.234)))
            result = subprocess.run(
                [
                    "python3",
                    str(SCRIPT),
                    str(coverage),
                    "--baseline",
                    str(baseline),
                    "--write-baseline",
                ],
                text=True,
                capture_output=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(baseline.read_text())["minimum_percent"], 71.23)


if __name__ == "__main__":
    unittest.main()
