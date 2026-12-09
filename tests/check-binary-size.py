#!/usr/bin/env python3
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts/check-binary-size.py"
TARGET = "aarch64-apple-darwin"


class BinarySizeTests(unittest.TestCase):
    def run_check(self, size, baseline_size):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / "meridian"
            binary.write_bytes(b"x" * size)
            baseline = root / "baseline.json"
            baseline.write_text(json.dumps({"targets": {TARGET: {"bytes": baseline_size}}}))
            return subprocess.run(
                ["python3", str(SCRIPT), str(binary), TARGET, "--baseline", str(baseline)],
                text=True,
                capture_output=True,
            )

    def test_same_size_passes(self):
        result = self.run_check(1000, 1000)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("ratchet passed", result.stdout)

    def test_five_percent_passes_and_more_fails(self):
        self.assertEqual(self.run_check(1050, 1000).returncode, 0)
        result = self.run_check(1051, 1000)
        self.assertEqual(result.returncode, 1)
        self.assertIn("exceeds 5%", result.stderr)

    def test_write_baseline_records_size(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / "meridian"
            binary.write_bytes(b"x" * 123)
            baseline = root / "baseline.json"
            result = subprocess.run(
                [
                    "python3",
                    str(SCRIPT),
                    str(binary),
                    TARGET,
                    "--baseline",
                    str(baseline),
                    "--write-baseline",
                ],
                text=True,
                capture_output=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(baseline.read_text())["targets"][TARGET]["bytes"], 123)


if __name__ == "__main__":
    unittest.main()
