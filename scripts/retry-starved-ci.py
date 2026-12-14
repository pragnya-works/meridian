#!/usr/bin/env python3
"""Re-runs ci jobs that GitHub never gave a runner.

GitHub sometimes assigns a macOS arm64 job a machine that never comes online.
It requeues the job twice and, 15 minutes after queueing it, cancels it with no
step run and the STARVED annotation. That outcome says nothing about the
commit, so this re-runs the run's failed jobs and their dependents, waits for
the new attempt and repeats up to MAX_ATTEMPTS. A job that ran and failed, a
cancel for any other reason, a deleted branch or a newer ci run on the branch
stops it. A push without a desktop release cannot replace a pending release.
"""

import json
import os
import subprocess
import sys
import time
from urllib.parse import quote

STARVED = "The job was not acquired by Runner of type hosted"
MAX_ATTEMPTS = 4
PASSED = {"success", "skipped", "neutral"}


def api(path, method="GET"):
    out = subprocess.run(
        ["gh", "api", "--method", method, path], check=True, stdout=subprocess.PIPE, text=True
    ).stdout
    return json.loads(out) if out.strip() else None


def starved(repo, job):
    if job["conclusion"] not in ("cancelled", "failure") or job["steps"]:
        return False
    annotations = api(f"repos/{repo}/check-runs/{job['id']}/annotations")
    return any(STARVED in annotation["message"] for annotation in annotations)


def branch_exists(run):
    head = run["head_repository"]["full_name"]
    branch = quote(run["head_branch"], safe="/")
    try:
        api(f"repos/{head}/git/ref/heads/{branch}")
        return True
    except subprocess.CalledProcessError:
        return False


def newer_run(repo, run):
    branch = quote(run["head_branch"], safe="")
    query = (f"repos/{repo}/actions/workflows/{run['workflow_id']}/runs"
             f"?branch={branch}&event={run['event']}&per_page=100")
    page = 1
    while True:
        runs = api(f"{query}&page={page}")["workflow_runs"]
        for candidate in runs:
            if candidate["run_number"] <= run["run_number"]:
                return False
            if run["event"] != "push":
                return True
            jobs = api(f"repos/{repo}/actions/runs/{candidate['id']}/jobs?per_page=100")["jobs"]
            if any(job["name"].startswith("macos-binary (") and job["conclusion"] != "skipped"
                   for job in jobs):
                return True
        if len(runs) < 100:
            return False
        page += 1


def reports_dependency_failure(job):
    return (job["name"] == "rust" and job["conclusion"] == "failure"
            and any(step["name"] == "Verify required CI results" and step["conclusion"] == "failure"
                    for step in job["steps"]))



def blocker(repo, run):
    """Returns why the run must not be re-run, or None to re-run it."""
    if run["conclusion"] == "success":
        return "the run passed"
    jobs = api(f"repos/{repo}/actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs?per_page=100")
    failed = [job for job in jobs["jobs"] if job["conclusion"] not in PASSED
              and not reports_dependency_failure(job)]
    if not failed:
        return "no job failed"
    real = [job["name"] for job in failed if not starved(repo, job)]
    if real:
        return "only runner starvation is retried, and these jobs ended otherwise: " + ", ".join(real)
    if run["run_attempt"] >= MAX_ATTEMPTS:
        return f"GitHub had no runner for {MAX_ATTEMPTS} attempts"
    if not branch_exists(run):
        return f"{run['head_branch']} no longer exists"
    if newer_run(repo, run):
        return f"a newer ci run on {run['head_branch']} supersedes {run['head_sha'][:7]}"
    return None


def main():
    repo = os.environ["GH_REPO"]
    run_id = int(sys.argv[1])
    poll = float(os.environ.get("CI_RETRY_POLL_SECONDS", "30"))
    run = api(f"repos/{repo}/actions/runs/{run_id}")
    while (reason := blocker(repo, run)) is None:
        attempt = run["run_attempt"]
        print(f"Attempt {attempt} lost jobs to runner starvation; re-running them.", flush=True)
        api(f"repos/{repo}/actions/runs/{run_id}/rerun-failed-jobs", method="POST")
        # The run reports the finished attempt until GitHub registers the new
        # one, so wait for a later attempt to complete; the job timeout bounds it.
        while run["run_attempt"] == attempt or run["status"] != "completed":
            time.sleep(poll)
            run = api(f"repos/{repo}/actions/runs/{run_id}")
    print(f"Not re-running run {run_id}: {reason}.")


if __name__ == "__main__":
    main()
