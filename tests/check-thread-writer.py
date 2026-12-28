#!/usr/bin/env python3

import importlib.util
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("guard", ROOT / "scripts/check-architecture.py")
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)

SAVE = "store\n    .append_command_with_files(command, decision, files)\n    .await\n"


class ThreadWriterTests(unittest.TestCase):
    def errors_for(self, name, source):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "crates/meridian-server/src" / name
            path.parent.mkdir(parents=True)
            path.write_text(source)
            errors = []
            with mock.patch.object(guard, "ROOT", Path(directory)):
                guard.check_single_thread_writer(errors)
            return errors

    def test_the_actor_and_tests_may_save_commands(self):
        for name in ("actor.rs", "tests.rs", "outbox/tests.rs", "live_threads/tests/order.rs"):
            with self.subTest(name=name):
                self.assertEqual(self.errors_for(name, SAVE), [])

    def test_nothing_else_may(self):
        for name in ("outbox.rs", "outbox/actor.rs", "contests.rs"):
            for source in (SAVE, "self.store.append_command(command, decision)"):
                with self.subTest(name=name, source=source):
                    errors = self.errors_for(name, source)
                    self.assertEqual(len(errors), 1)
                    self.assertIn(f"{name} saves commands itself", errors[0])

    def test_reading_and_similar_names_are_fine(self):
        source = "store.load_thread(id); append_commands(); store.append_command_log();"
        self.assertEqual(self.errors_for("outbox.rs", source), [])

    def test_the_repository_follows_the_rule(self):
        errors = []
        guard.check_single_thread_writer(errors)
        self.assertEqual(errors, [])


if __name__ == "__main__":
    unittest.main()
