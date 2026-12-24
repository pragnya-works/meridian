#!/usr/bin/env python3

import importlib.util
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from contextlib import contextmanager
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts/check-architecture.py"
spec = importlib.util.spec_from_file_location("guard", SCRIPT)
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)

ZERO_SHA = "0" * 40


def git(repo, *args):
    return subprocess.run(
        ["git", *args],
        cwd=repo,
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )


def commit_all(repo, message):
    git(repo, "add", ".")
    git(
        repo,
        "-c",
        "user.name=test",
        "-c",
        "user.email=test@example.com",
        "commit",
        "-qm",
        message,
    )
    return git(repo, "rev-parse", "HEAD").stdout.strip()


def write_lines(path, count):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("// line\n" * count)


def prepare_guard_repo(repo):
    (repo / "scripts").mkdir(parents=True)
    shutil.copy(SCRIPT, repo / "scripts/check-architecture.py")
    (repo / "crates/meridian-core").mkdir(parents=True)
    (repo / "crates/meridian-server/src").mkdir(parents=True)
    (repo / "crates/meridian-core/Cargo.toml").write_text("[dependencies]\n")
    (repo / "crates/meridian-server/src/transport.rs").write_text("")
    subprocess.run(["git", "init", "-q", "-b", "topic"], cwd=repo, check=True)


@contextmanager
def guard_repo():
    with tempfile.TemporaryDirectory() as directory:
        repo = Path(directory)
        prepare_guard_repo(repo)
        yield repo


def run_guard(repo, event=None, env=None, args=()):
    environment = os.environ.copy()
    for key in ("GITHUB_EVENT_NAME", "GITHUB_EVENT_PATH"):
        environment.pop(key, None)
    if event is not None:
        event_path = repo / "github-event.json"
        event_path.write_text(json.dumps(event))
        environment["GITHUB_EVENT_NAME"] = "push"
        environment["GITHUB_EVENT_PATH"] = str(event_path)
    if env:
        environment.update(env)
    return subprocess.run(
        ["python3", "scripts/check-architecture.py", *args],
        cwd=repo,
        env=environment,
        text=True,
        capture_output=True,
    )


def lookup(repo, revision):
    result = subprocess.run(
        ["git", "cat-file", "-t", revision], cwd=repo, capture_output=True, text=True
    )
    return result.stdout.strip() or None


def mark_origin_main(repo, revision):
    git(repo, "update-ref", "refs/remotes/origin/main", revision)


@contextmanager
def force_pushed_clone(replacement_lines):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        remote = root / "remote.git"
        work = root / "work"
        clone = root / "clone"
        subprocess.run(["git", "init", "--bare", "-q", str(remote)], check=True)
        git(remote, "config", "uploadpack.allowAnySHA1InWant", "true")
        prepare_guard_repo(work)
        git(work, "remote", "add", "origin", str(remote))
        base = commit_all(work, "base")
        git(work, "push", "-q", "origin", "HEAD:refs/heads/main")
        write_lines(work / "large.rs", 501)
        replaced = commit_all(work, "replaced")
        git(work, "push", "-q", "origin", "HEAD:refs/heads/main")
        git(work, "reset", "-q", "--hard", base)
        write_lines(work / "large.rs", replacement_lines)
        commit_all(work, "replacement")
        git(work, "push", "-q", "--force", "origin", "HEAD:refs/heads/main")
        git(root, "clone", "-q", "-b", "main", remote.as_uri(), str(clone))
        yield clone, replaced


class ArchitectureGuardTests(unittest.TestCase):
    def test_real_repository_has_a_pure_core_manifest(self):
        errors = []
        guard.check_core_purity(errors)
        self.assertEqual(errors, [])

    def test_pr_uses_event_base_even_if_main_shrank_or_grew(self):
        for current, later, expected in [(501, 400, 0), (502, 502, 1)]:
            with self.subTest(current=current), guard_repo() as repo:
                write_lines(repo / "large.rs", 501)
                base = commit_all(repo, "PR base")
                write_lines(repo / "large.rs", later)
                mark_origin_main(repo, commit_all(repo, "main moved"))
                git(repo, "checkout", "-q", "--detach", base)
                write_lines(repo / "large.rs", current)
                (repo / "README.md").write_text("docs")
                commit_all(repo, "PR")
                result = run_guard(repo, {"pull_request": {"base": {"sha": base}}},
                                   env={"GITHUB_EVENT_NAME": "pull_request"})
                self.assertEqual(result.returncode, expected, result.stderr)
                if expected:
                    self.assertIn("grew from 501 to 502", result.stderr)

    def test_invalid_pr_base_never_falls_back_to_main(self):
        with guard_repo() as repo:
            mark_origin_main(repo, commit_all(repo, "current"))
            for base in [None, {}, {"sha": "main"}, {"sha": ZERO_SHA}, {"sha": "a" * 40}]:
                with self.subTest(base=base):
                    result = run_guard(repo, {"pull_request": {"base": base}},
                                       env={"GITHUB_EVENT_NAME": "pull_request"})
                    self.assertEqual(result.returncode, 1)
                    self.assertIn("architecture guard:", result.stderr)

    def test_push_compares_against_event_before_when_origin_main_is_head(self):
        with guard_repo() as repo:
            write_lines(repo / "large.rs", 501)
            before = commit_all(repo, "base")
            write_lines(repo / "large.rs", 502)
            head = commit_all(repo, "growth")
            mark_origin_main(repo, head)

            result = run_guard(repo, {"before": before})

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("grew from 501 to 502", result.stderr)

    def test_real_git_push_leaves_origin_main_at_head_and_still_uses_before(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            remote = root / "remote.git"
            repo = root / "work"
            subprocess.run(["git", "init", "--bare", "-q", str(remote)], check=True)
            prepare_guard_repo(repo)
            git(repo, "remote", "add", "origin", str(remote))
            write_lines(repo / "large.rs", 501)
            before = commit_all(repo, "base")
            git(repo, "push", "-q", "origin", "HEAD:refs/heads/main")
            write_lines(repo / "large.rs", 502)
            head = commit_all(repo, "growth")
            git(repo, "push", "-q", "origin", "HEAD:refs/heads/main")
            self.assertEqual(
                git(repo, "rev-parse", "refs/remotes/origin/main").stdout.strip(),
                head,
            )

            result = run_guard(repo, {"before": before})

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("grew from 501 to 502", result.stderr)

    def test_multi_commit_push_uses_event_before_not_head_parent(self):
        with guard_repo() as repo:
            write_lines(repo / "large.rs", 500)
            before = commit_all(repo, "push start")
            write_lines(repo / "large.rs", 501)
            commit_all(repo, "first pushed commit crosses the limit")
            (repo / "small.rs").write_text("// small\n")
            head = commit_all(repo, "second pushed commit keeps the size")
            mark_origin_main(repo, head)

            result = run_guard(repo, {"before": before})

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("grew from 500 to 501", result.stderr)

    def test_branch_creation_zero_before_uses_the_empty_tree(self):
        with guard_repo() as repo:
            write_lines(repo / "large.rs", 501)
            head = commit_all(repo, "initial branch content")
            mark_origin_main(repo, head)

            result = run_guard(repo, {"before": ZERO_SHA})

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("grew from 0 to 501", result.stderr)

    def test_growth_to_exactly_the_limit_passes(self):
        with guard_repo() as repo:
            write_lines(repo / "large.rs", 499)
            before = commit_all(repo, "base")
            write_lines(repo / "large.rs", 500)
            head = commit_all(repo, "at the limit")
            mark_origin_main(repo, head)

            result = run_guard(repo, {"before": before})

            self.assertEqual(result.returncode, 0, result.stderr)

    def test_new_oversized_file_fails_when_it_did_not_exist_in_the_base(self):
        with guard_repo() as repo:
            before = commit_all(repo, "base without the file")
            write_lines(repo / "new-large.rs", 501)
            head = commit_all(repo, "add oversized file")
            mark_origin_main(repo, head)

            result = run_guard(repo, {"before": before})

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("new-large.rs", result.stderr)
            self.assertIn("grew from 0 to 501", result.stderr)

    def test_shrinking_an_oversized_file_passes(self):
        with guard_repo() as repo:
            write_lines(repo / "large.rs", 502)
            before = commit_all(repo, "oversized base")
            write_lines(repo / "large.rs", 501)
            head = commit_all(repo, "smaller but still oversized")
            mark_origin_main(repo, head)

            result = run_guard(repo, {"before": before})

            self.assertEqual(result.returncode, 0, result.stderr)

    def test_force_pushed_before_is_fetched_from_origin(self):
        with force_pushed_clone(501) as (clone, replaced):
            self.assertIsNone(lookup(clone, replaced))

            result = run_guard(clone, {"before": replaced})

            self.assertEqual(result.returncode, 0, result.stderr)

    def test_force_push_is_still_ratcheted_against_the_fetched_before(self):
        with force_pushed_clone(502) as (clone, replaced):
            result = run_guard(clone, {"before": replaced})

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("grew from 501 to 502", result.stderr)

    def test_before_that_origin_does_not_have_fails_closed(self):
        with force_pushed_clone(501) as (clone, _):
            result = run_guard(clone, {"before": "a" * 40})

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("is not available", result.stderr)

    def test_missing_push_before_object_fails_closed(self):
        with guard_repo() as repo:
            head = commit_all(repo, "current")
            mark_origin_main(repo, head)

            result = run_guard(repo, {"before": "a" * 40})

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("is not available", result.stderr)

    def test_malformed_push_before_fails_closed(self):
        with guard_repo() as repo:
            head = commit_all(repo, "current")
            mark_origin_main(repo, head)

            result = run_guard(repo, {"before": "not-a-sha"})

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("no valid before revision", result.stderr)

    def test_missing_push_before_fails_closed(self):
        with guard_repo() as repo:
            head = commit_all(repo, "current")
            mark_origin_main(repo, head)

            result = run_guard(repo, {"after": head})

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("no valid before revision", result.stderr)

    def test_non_object_push_event_fails_closed(self):
        with guard_repo() as repo:
            head = commit_all(repo, "current")
            mark_origin_main(repo, head)
            event_path = repo / "github-event.json"
            event_path.write_text("[]")
            result = subprocess.run(
                ["python3", "scripts/check-architecture.py"],
                cwd=repo,
                env={
                    **os.environ,
                    "GITHUB_EVENT_NAME": "push",
                    "GITHUB_EVENT_PATH": str(event_path),
                },
                text=True,
                capture_output=True,
            )

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("not an object", result.stderr)

    def test_unreadable_push_event_fails_closed(self):
        with guard_repo() as repo:
            head = commit_all(repo, "current")
            mark_origin_main(repo, head)
            event_path = repo / "github-event.json"
            event_path.write_text("{")
            result = subprocess.run(
                ["python3", "scripts/check-architecture.py"],
                cwd=repo,
                env={
                    **os.environ,
                    "GITHUB_EVENT_NAME": "push",
                    "GITHUB_EVENT_PATH": str(event_path),
                },
                text=True,
                capture_output=True,
            )

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("payload is unreadable", result.stderr)

    def test_push_without_an_event_path_fails_closed(self):
        with guard_repo() as repo:
            head = commit_all(repo, "current")
            mark_origin_main(repo, head)

            result = run_guard(repo, env={"GITHUB_EVENT_NAME": "push"})

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("GITHUB_EVENT_PATH", result.stderr)

    def test_invalid_explicit_base_fails_closed(self):
        with guard_repo() as repo:
            commit_all(repo, "current")

            result = run_guard(repo, args=("--base", "definitely-not-a-ref"))

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("does not resolve", result.stderr)

    def test_explicit_base_overrides_a_head_aligned_origin_main(self):
        with guard_repo() as repo:
            write_lines(repo / "large.rs", 500)
            before = commit_all(repo, "base")
            write_lines(repo / "large.rs", 501)
            head = commit_all(repo, "growth")
            mark_origin_main(repo, head)

            result = run_guard(repo, args=("--base", before))

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("grew from 500 to 501", result.stderr)

    def test_pull_request_fallback_still_compares_origin_main(self):
        with guard_repo() as repo:
            write_lines(repo / "large.rs", 500)
            before = commit_all(repo, "base")
            mark_origin_main(repo, before)
            write_lines(repo / "large.rs", 501)
            commit_all(repo, "pull request growth")

            result = run_guard(repo)

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("grew from 500 to 501", result.stderr)

    def test_uncommitted_growth_is_checked_when_origin_main_is_head(self):
        with guard_repo() as repo:
            write_lines(repo / "large.rs", 500)
            head = commit_all(repo, "base")
            mark_origin_main(repo, head)
            write_lines(repo / "large.rs", 501)

            result = run_guard(repo)

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("grew from 500 to 501", result.stderr)

    def test_unicode_and_space_paths_are_not_skipped(self):
        with guard_repo() as repo:
            before = commit_all(repo, "base")
            mark_origin_main(repo, before)
            write_lines(repo / "large file-ü.rs", 501)
            commit_all(repo, "unicode oversized file")

            result = run_guard(repo)

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("large file-ü.rs", result.stderr)

    def test_newline_paths_are_not_skipped(self):
        with guard_repo() as repo:
            before = commit_all(repo, "base")
            mark_origin_main(repo, before)
            write_lines(repo / "newline\nfile.rs", 501)
            commit_all(repo, "newline oversized file")

            result = run_guard(repo)

            self.assertEqual(result.returncode, 1, result.stderr)

    def test_invalid_utf8_source_still_counts_lines(self):
        with guard_repo() as repo:
            before = commit_all(repo, "base")
            mark_origin_main(repo, before)
            (repo / "binaryish.rs").write_bytes(b"\xff\xfe\n" * 501)
            commit_all(repo, "invalid utf8 oversized file")

            result = run_guard(repo)

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("binaryish.rs", result.stderr)

    def test_every_kind_of_source_is_limited(self):
        with guard_repo() as repo:
            mark_origin_main(repo, commit_all(repo, "base"))
            names = [f"large.{kind}" for kind in ("rs", "ts", "tsx", "js", "mjs", "css", "py", "sh")]
            for name in names:
                write_lines(repo / name, 501)
            commit_all(repo, "one oversized file of each kind")

            result = run_guard(repo)

            self.assertEqual(result.returncode, 1, result.stderr)
            for name in names:
                self.assertIn(f"{name} is already over 500 lines", result.stderr)

    def test_no_trailing_newline_still_counts_the_final_line(self):
        with guard_repo() as repo:
            before = commit_all(repo, "base")
            mark_origin_main(repo, before)
            (repo / "unterminated.rs").write_text("// line\n" * 500 + "// last")
            commit_all(repo, "unterminated oversized file")

            result = run_guard(repo)

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("grew from 0 to 501", result.stderr)

    def test_nested_oversized_paths_are_read_from_the_base_tree(self):
        with guard_repo() as repo:
            write_lines(repo / "crates/example/nested.rs", 500)
            before = commit_all(repo, "nested base")
            mark_origin_main(repo, before)
            write_lines(repo / "crates/example/nested.rs", 501)
            commit_all(repo, "nested growth")

            result = run_guard(repo)

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("crates/example/nested.rs", result.stderr)
            self.assertIn("grew from 500 to 501", result.stderr)

    def test_missing_base_fails_closed(self):
        with guard_repo() as repo:
            commit_all(repo, "current")

            result = run_guard(repo)

            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("cannot find a git base ref", result.stderr)


if __name__ == "__main__":
    unittest.main()
