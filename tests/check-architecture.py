#!/usr/bin/env python3
"""Regression checks for the executable architecture guard."""

import importlib.util
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("guard", ROOT / "scripts/check-architecture.py")
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)


class ArchitectureGuardTests(unittest.TestCase):
    def test_real_repository_has_a_pure_core_manifest(self):
        errors = []
        guard.check_core_purity(errors)
        self.assertEqual(errors, [])

    def test_oversized_growth_is_detected(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = Path(directory)
            (repo / "large.rs").write_text("\n".join(["// line"] * 2001) + "\n")
            original_root = guard.ROOT
            guard.ROOT = repo
            try:
                subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
                subprocess.run(["git", "add", "large.rs"], cwd=repo, check=True)
                subprocess.run(
                    ["git", "-c", "user.name=test", "-c", "user.email=test@example.com", "commit", "-qm", "base"],
                    cwd=repo,
                    check=True,
                )
                (repo / "large.rs").write_text("\n".join(["// line"] * 2002) + "\n")
                original_run = guard.run
                original_base = guard.base_ref
                guard.run = lambda *args: subprocess.check_output(args, cwd=repo, text=True)
                guard.base_ref = lambda: "HEAD"
                errors = []
                guard.check_file_ratchet(errors)
                self.assertEqual(len(errors), 1)
                self.assertIn("grew from 2001 to 2002", errors[0])
            finally:
                guard.ROOT = original_root
                guard.run = original_run
                guard.base_ref = original_base


if __name__ == "__main__":
    unittest.main()
