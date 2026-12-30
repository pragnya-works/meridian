#!/usr/bin/env python3

import importlib.util
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("guard", ROOT / "scripts/check-test-waits.py")
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)

REFUSED = [
    "timeout(Duration::from_secs(5), reply).await.unwrap();",
    "timeout(\n    std::time::Duration::from_secs(59),\n    reply,\n)",
    "timeout(Duration::from_millis(1_500), reply).await.unwrap();",
    "events.recv_timeout(Duration::from_secs(4)).unwrap();",
    "let deadline = tokio::time::Instant::now() + Duration::from_secs(10);",
    "const DEADLINE: Duration = Duration::from_secs(20);",
    "const PROMPT_LIMIT: Duration = Duration::from_secs(20);",
]
ALLOWED = [
    "timeout(Duration::from_secs(60), reply).await.unwrap();",
    "let stale = timeout(Duration::from_secs(2), reply).await;\nassert!(stale.is_err());",
    "assert!(\n    timeout(Duration::from_millis(200), &mut append)\n        .await\n        .is_err()\n);",
    "runtime.shutdown_timeout(Duration::from_secs(5));",
    "const BEFORE_GIVING_UP: Duration = Duration::from_secs(8);",
]


def found(path: str, source: str) -> int:
    with tempfile.TemporaryDirectory() as directory:
        file = Path(directory) / path
        file.parent.mkdir(parents=True)
        file.write_text(source)
        return len(guard.short_waits(Path(directory)))


class ShortWaitTests(unittest.TestCase):
    def test_refuses_a_short_wait_for_something_that_must_happen(self):
        for path in ["crates/a/tests/wait.rs", "crates/a/src/b/tests.rs", "crates/a/src/b/tests/wait.rs"]:
            for source in REFUSED:
                with self.subTest(path=path, source=source):
                    self.assertEqual(found(path, source), 1)

    def test_allows_hang_guards_expected_timeouts_and_shutdowns(self):
        for source in ALLOWED:
            with self.subTest(source=source):
                self.assertEqual(found("crates/a/tests/wait.rs", source), 0)

    def test_leaves_product_code_alone(self):
        self.assertEqual(found("crates/a/src/wait.rs", REFUSED[0]), 0)

    def test_reads_only_the_test_module_of_a_product_file(self):
        source = f"{REFUSED[0]}\n#[cfg(test)]\nmod tests {{\n{REFUSED[0]}\n}}\n"
        self.assertEqual(found("crates/a/src/wait.rs", source), 1)


if __name__ == "__main__":
    unittest.main()
