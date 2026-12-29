#!/usr/bin/env python3

import contextlib
import importlib.util
import io
import os
import re
import subprocess
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path
from unittest import mock
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("retry", ROOT / "scripts/retry-starved-ci.py")
retry = importlib.util.module_from_spec(spec)
spec.loader.exec_module(retry)

REPO = "example/meridian"
STARVED = "The job was not acquired by Runner of type hosted even after multiple attempts"
SUPERSEDED = "Canceling since a higher priority waiting request for ci-macos-package exists"


def job(name, conclusion, steps=(), annotation=""):
    return {"name": name, "conclusion": conclusion, "steps": list(steps), "annotation": annotation}


def ran(name, conclusion):
    return job(name, conclusion, [{"name": "Set up job", "conclusion": "success"}])


def lost(name):
    return job(name, "cancelled", annotation=STARVED)


SUMMARY = job("rust", "failure", [{"name": "Verify required CI results", "conclusion": "failure"}])
LOST_PACKAGE = [ran("workspace", "success"), lost("macos-package"), SUMMARY, job("publish", "skipped")]
LOST_TESTS = [lost("workspace"), job("macos-package", "skipped"), SUMMARY]


class GitHub:
    def __init__(self, runs, open_heads=(), branches=("main",), raced=(), denied=()):
        self.runs = runs
        self.open_heads = open_heads
        self.branches = branches
        self.raced = raced
        self.denied = denied
        self.rerun = []
        self.jobs = {}
        for run in runs:
            self.jobs[run["id"]] = [{**listed, "id": run["id"] * 1000 + index}
                                    for index, listed in enumerate(run["jobs"])]

    def find(self, identifier):
        return next(run for run in self.runs if run["id"] == int(identifier))

    def api(self, path, method="GET"):
        url = urlsplit(path.removeprefix(f"repos/{REPO}/"))
        query = {key: value[0] for key, value in parse_qs(url.query).items()}
        parts = url.path.split("/")
        if method == "POST":
            assert parts[-1] == "rerun-failed-jobs", path
            run = self.find(parts[2])
            if run["id"] in self.denied:
                raise subprocess.CalledProcessError(1, "gh")
            if run["id"] in self.raced:
                run.update(status="queued", run_attempt=run["run_attempt"] + 1)
                raise subprocess.CalledProcessError(1, "gh")
            self.rerun.append(run["id"])
            return None
        if parts[:2] == ["actions", "workflows"]:
            assert query["created"].startswith(">="), path
            listed = [run for run in self.runs if run["workflow"] == parts[2]]
            return {"workflow_runs": self.page(listed, query)}
        if parts[-1] == "jobs":
            assert int(parts[4]) == self.find(parts[2])["run_attempt"], path
            return {"jobs": self.page(self.jobs[int(parts[2])], query)}
        if parts[-1] == "annotations":
            listed = [each for jobs in self.jobs.values() for each in jobs]
            return [{"message": each["annotation"]} for each in listed if each["id"] == int(parts[1])]
        if parts[0] == "pulls":
            owner, branch = query["head"].split(":", 1)
            return [{"head": {"sha": sha}} for named, sha in self.open_heads
                    if named == f"{owner}:{branch}"]
        if "matching-refs" in parts:
            prefix = "/".join(parts[parts.index("heads") + 1:])
            return [{"ref": f"refs/heads/{name}"} for name in self.branches if name.startswith(prefix)]
        if parts[:2] == ["actions", "runs"]:
            return self.find(parts[2])
        raise AssertionError(path)

    @staticmethod
    def page(items, query):
        size, number = int(query["per_page"]), int(query["page"])
        return items[(number - 1) * size:number * size]


def run(identifier, jobs, **changes):
    now = datetime.now(timezone.utc)
    ago = changes.pop("ago", timedelta(minutes=1))
    return {
        "id": identifier, "workflow": "ci.yml", "event": "push", "status": "completed",
        "conclusion": "failure", "run_attempt": 1, "head_branch": "main",
        "head_sha": f"{identifier:040x}", "head_repository": {"full_name": REPO},
        "updated_at": (now - ago).strftime("%Y-%m-%dT%H:%M:%SZ"), "jobs": jobs, **changes,
    }


def pull(identifier, jobs, **changes):
    return run(identifier, jobs, **{"event": "pull_request", "head_branch": "feat/x", **changes})


class RetryTests(unittest.TestCase):
    def sweep(self, runs, expected, said="", code=0, **github):
        fake = GitHub(runs, **github)
        printed = io.StringIO()
        with (mock.patch.object(retry, "api", fake.api),
              mock.patch.dict(os.environ, {"GH_REPO": REPO}),
              contextlib.redirect_stdout(printed), self.assertRaises(SystemExit) as ended):
            retry.main()
        self.assertEqual(fake.rerun, expected, printed.getvalue())
        self.assertIn(said, printed.getvalue())
        self.assertEqual(int(ended.exception.code), code)

    def test_every_starved_job_is_retried(self):
        self.sweep([run(1, LOST_PACKAGE)], [1], "started attempt 2")
        self.sweep([run(1, LOST_TESTS)], [1])
        self.sweep([run(1, LOST_PACKAGE, conclusion="cancelled")], [1])
        self.sweep([run(1, [lost("trend")], workflow="rustdoctor.yml", event="schedule")], [1])

    def test_a_job_that_ran_and_failed_is_never_retried(self):
        failed = [ran("workspace", "failure"), lost("macos-package"), SUMMARY]
        self.sweep([run(1, failed)], [], "ended otherwise: workspace")
        self.sweep([run(1, [ran("rust", "failure"), lost("macos-package")])], [], "ended otherwise: rust")
        requeued = {**ran("workspace", "failure"), "annotation": STARVED}
        self.sweep([run(1, [requeued, SUMMARY])], [], "ended otherwise: workspace")
        replaced = job("macos-package", "cancelled", annotation=SUPERSEDED)
        self.sweep([run(1, [replaced, SUMMARY])], [], "ended otherwise: macos-package")

    def test_other_endings_are_left_alone(self):
        self.sweep([run(1, [ran("rust", "success")], conclusion="success")], [], "ended as success")
        self.sweep([run(1, [], conclusion="startup_failure")], [], "ended as startup_failure")
        self.sweep([run(1, [ran("rust", "success")])], [], "no job failed")

    def test_retries_slow_down_but_do_not_stop(self):
        minutes = lambda count: timedelta(minutes=count)
        self.sweep([run(1, LOST_PACKAGE, run_attempt=3)], [1])
        self.sweep([run(1, LOST_PACKAGE, run_attempt=4, ago=minutes(59))], [], "next attempt is due")
        self.sweep([run(1, LOST_PACKAGE, run_attempt=4, ago=minutes(61))], [1], "started attempt 5")
        self.sweep([run(1, LOST_PACKAGE, run_attempt=49, ago=minutes(61))], [1])
        self.sweep([run(1, LOST_PACKAGE, run_attempt=50, ago=minutes(61))], [], "no more than 50")

    def test_only_the_newest_build_of_main_is_recovered(self):
        passed = run(3, [ran("macos-package", "success")], conclusion="success")
        self.sweep([passed, run(2, LOST_PACKAGE)], [])
        self.sweep([run(3, LOST_PACKAGE), run(2, LOST_PACKAGE)], [3])
        without_build = run(3, [job("macos-package", "skipped")], conclusion="success")
        self.sweep([without_build, run(2, LOST_PACKAGE), run(1, LOST_PACKAGE)], [2])

    def test_an_older_run_never_competes_with_one_still_going(self):
        for status in ("queued", "in_progress"):
            going = run(3, [], status=status, conclusion=None)
            self.sweep([going, run(2, LOST_PACKAGE)], [])
        going = pull(3, [], status="in_progress", conclusion=None)
        self.sweep([going, pull(2, LOST_TESTS)], [], open_heads=[("example:feat/x", f"{2:040x}")])

    def test_a_pull_request_is_retried_only_while_it_is_open_at_that_commit(self):
        starved = pull(5, LOST_TESTS)
        kept = {"branches": ("main", "feat/x")}
        self.sweep([starved], [5], open_heads=[("example:feat/x", f"{5:040x}")])
        self.sweep([starved], [], "nothing open needs", **kept)
        self.sweep([starved], [], open_heads=[("example:feat/x", "f" * 40)], **kept)
        self.sweep([starved], [], open_heads=[("fork:feat/x", f"{5:040x}")], **kept)
        self.sweep([pull(6, LOST_TESTS), starved], [6], open_heads=[("example:feat/x", f"{6:040x}")])

    def test_forks_and_equal_branch_names_are_kept_apart(self):
        fork = pull(6, LOST_TESTS, head_repository={"full_name": "fork/meridian"})
        heads = [("fork:feat/x", f"{6:040x}"), ("example:feat/x", f"{5:040x}")]
        self.sweep([fork, pull(5, LOST_TESTS)], [6, 5], open_heads=heads)
        gone = pull(6, LOST_TESTS, head_repository=None)
        self.sweep([gone, pull(5, LOST_TESTS)], [5], open_heads=heads)

    def test_a_deleted_branch_is_not_mistaken_for_a_longer_name(self):
        manual = run(1, LOST_PACKAGE, event="workflow_dispatch", head_branch="fix")
        self.sweep([manual], [], "nothing open needs", branches=("fix-more",))
        self.sweep([manual], [1], branches=("fix", "fix-more"))

    def test_a_retry_someone_else_started_is_fine_but_a_refusal_is_not(self):
        self.sweep([run(1, LOST_PACKAGE)], [], "was already re-run", raced=[1])
        other = pull(2, LOST_TESTS)
        self.sweep([run(3, LOST_PACKAGE), other], [2], "could not be checked", code=1,
                   denied=[3], open_heads=[("example:feat/x", f"{2:040x}")])

    def test_long_histories_are_read_to_the_end(self):
        busy = [pull(1000 + n, LOST_TESTS, head_branch=f"b{n}") for n in range(100)]
        many = [ran(f"job {n}", "success") for n in range(100)]
        self.sweep([*busy, run(1, [*many, *LOST_PACKAGE])], [1])


class WorkflowTests(unittest.TestCase):
    def text(self, name):
        return (ROOT / ".github/workflows" / name).read_text()

    def test_every_workflow_that_needs_a_mac_is_recovered(self):
        folder = ROOT / ".github/workflows"
        needing = {path.name for path in folder.glob("*.yml") if "macos-15" in path.read_text()}
        self.assertEqual(needing, set(retry.WORKFLOWS))
        followup = self.text("ci-followup.yml")
        watched = re.search(r"workflows: \[(.+)\]", followup)[1].split(", ")
        names = {self.text(name).split("\n", 1)[0].removeprefix("name: ") for name in needing}
        self.assertEqual(set(watched), names)
        self.assertRegex(followup, r"- cron: ")

    def test_retries_change_machines_except_where_apple_silicon_is_the_point(self):
        section = lambda text, name: text.split(f"\n  {name}:\n", 1)[1].split("\n\n", 1)[0]
        ci = self.text("ci.yml")
        for text, name in [(ci, "workspace"), (self.text("rustdoctor.yml"), "trend")]:
            chosen = re.search(r"runs-on: >-\n((?: {6}.+\n)+)", section(text, name))[1]
            digits = set(re.findall(r"endsWith\(github\.run_attempt, '(\d)'\)", chosen))
            self.assertEqual(digits, set("02468"), name)
            self.assertIn("&& 'macos-15-intel' || 'macos-15'", chosen)
        self.assertIn("runs-on: macos-15\n", section(ci, "macos-package"))


if __name__ == "__main__":
    unittest.main()
