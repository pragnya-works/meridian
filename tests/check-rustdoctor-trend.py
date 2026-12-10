#!/usr/bin/env python3
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts/check-rustdoctor-trend.py"
DIMENSIONS = {
    "security": 100,
    "reliability": 75,
    "maintainability": 74,
    "performance": 100,
    "dependencies": 1,
}


def diagnostic(code, occurrences=1):
    return {"code": code, "occurrences": occurrences}


def report(score=75, dimensions=None, diagnostics=None):
    return {
        "status": "complete",
        "complete": True,
        "audit": {
            "score": {
                "value": score,
                "authoritative": True,
                "dimensions": dimensions or dict(DIMENSIONS),
            }
        },
        "diagnostics": diagnostics if diagnostics is not None else [diagnostic("rule::a", 2)],
    }


def baseline(score=75, dimensions=None, diagnostics=None):
    return {
        "score": score,
        "dimensions": dimensions or dict(DIMENSIONS),
        "diagnostics": diagnostics if diagnostics is not None else {"rule::a": 2},
    }


class RustDoctorTrendTests(unittest.TestCase):
    def run_check(self, current, floor):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            report_path = root / "report.json"
            baseline_path = root / "baseline.json"
            report_path.write_text(json.dumps(current))
            baseline_path.write_text(json.dumps(floor))
            return subprocess.run(
                ["python3", str(SCRIPT), str(report_path), "--baseline", str(baseline_path)],
                text=True,
                capture_output=True,
            )

    def test_equal_measurement_passes(self):
        result = self.run_check(report(), baseline())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("trend passed", result.stdout)

    def test_lower_score_fails(self):
        result = self.run_check(report(score=74), baseline())
        self.assertEqual(result.returncode, 1)
        self.assertIn("score 74 < 75", result.stderr)

    def test_lower_dimension_fails(self):
        dimensions = dict(DIMENSIONS, reliability=70)
        result = self.run_check(report(dimensions=dimensions), baseline())
        self.assertEqual(result.returncode, 1)
        self.assertIn("reliability 70 < 75", result.stderr)

    def test_new_diagnostic_rule_fails(self):
        current = report(diagnostics=[diagnostic("rule::a", 2), diagnostic("rule::new")])
        result = self.run_check(current, baseline())
        self.assertEqual(result.returncode, 1)
        self.assertIn("rule::new occurrences 1 > 0", result.stderr)

    def test_increased_occurrences_fail(self):
        current = report(diagnostics=[diagnostic("rule::a", 3)])
        result = self.run_check(current, baseline())
        self.assertEqual(result.returncode, 1)
        self.assertIn("rule::a occurrences 3 > 2", result.stderr)

    def test_decreased_occurrences_pass(self):
        current = report(diagnostics=[diagnostic("rule::a")])
        result = self.run_check(current, baseline())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("rule::a occurrences 1 < 2", result.stdout)

    def test_eliminated_rule_passes(self):
        current = report(diagnostics=[])
        result = self.run_check(current, baseline())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("rule::a eliminated", result.stdout)

    def test_incomplete_scan_fails_closed(self):
        current = report(diagnostics=[])
        current["status"] = "partial"
        current["complete"] = False
        result = self.run_check(current, baseline())
        self.assertEqual(result.returncode, 2)
        self.assertIn("not a completed scan", result.stderr)

    def test_nonauthoritative_score_fails_closed(self):
        current = report(diagnostics=[])
        current["audit"]["score"]["authoritative"] = False
        result = self.run_check(current, baseline())
        self.assertEqual(result.returncode, 2)
        self.assertIn("not authoritative", result.stderr)

    def test_missing_baseline_diagnostics_fail_closed(self):
        floor = baseline()
        del floor["diagnostics"]
        result = self.run_check(report(), floor)
        self.assertEqual(result.returncode, 2)
        self.assertIn("invalid baseline", result.stderr)

    def test_write_baseline_records_diagnostic_counts(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            report_path = root / "report.json"
            baseline_path = root / "baseline.json"
            report_path.write_text(json.dumps(report(diagnostics=[diagnostic("rule::b", 4)])))
            result = subprocess.run(
                [
                    "python3",
                    str(SCRIPT),
                    str(report_path),
                    "--baseline",
                    str(baseline_path),
                    "--write-baseline",
                ],
                text=True,
                capture_output=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            written = json.loads(baseline_path.read_text())
            self.assertEqual(written["diagnostics"], {"rule::b": 4})


if __name__ == "__main__":
    unittest.main()
