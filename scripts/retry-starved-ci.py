#!/usr/bin/env python3

import json
import os
import subprocess
import sys
from datetime import datetime, timedelta, timezone
from urllib.parse import quote

STARVED = "The job was not acquired by Runner of type hosted"
WORKFLOWS = ("ci.yml", "rustdoctor.yml")
QUICK_ATTEMPTS = 4
PAUSE = timedelta(hours=1)
GITHUB_ATTEMPT_LIMIT = 50
WINDOW = timedelta(days=7)
PASSED = {"success", "skipped", "neutral"}


def api(path, method="GET"):
    out = subprocess.run(
        ["gh", "api", "--method", method, path], check=True, stdout=subprocess.PIPE, text=True
    ).stdout
    return json.loads(out) if out.strip() else None


def pages(path, key):
    page = 1
    while True:
        items = api(f"{path}&per_page=100&page={page}")[key]
        yield from items
        if len(items) < 100:
            return
        page += 1


def jobs_of(repo, run):
    attempt = f"repos/{repo}/actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs"
    return list(pages(f"{attempt}?filter=latest", "jobs"))


def lane(run):
    return run["head_repository"]["full_name"], run["head_branch"], run["event"]


def supersedes_older(repo, run):
    if run["event"] != "push" or run["status"] != "completed":
        return True
    return any(job["name"] == "macos-package" and job["conclusion"] != "skipped"
               for job in jobs_of(repo, run))


def current_runs(repo, workflow, now):
    since = quote(f">={(now - WINDOW).strftime('%Y-%m-%dT%H:%M:%SZ')}", safe="")
    settled = set()
    for run in pages(f"repos/{repo}/actions/workflows/{workflow}/runs?created={since}", "workflow_runs"):
        if run["head_repository"] is None or lane(run) in settled:
            continue
        if supersedes_older(repo, run):
            settled.add(lane(run))
        if run["status"] == "completed":
            yield run


def starved(repo, job):
    if job["conclusion"] not in ("cancelled", "failure") or job["steps"]:
        return False
    annotations = api(f"repos/{repo}/check-runs/{job['id']}/annotations")
    return any(STARVED in annotation["message"] for annotation in annotations)


def reports_dependency_failure(job):
    return (job["name"] == "rust" and job["conclusion"] == "failure"
            and any(step["name"] == "Verify required CI results" and step["conclusion"] == "failure"
                    for step in job["steps"]))


def is_wanted(repo, run):
    head, branch, event = lane(run)
    if event != "pull_request":
        refs = api(f"repos/{head}/git/matching-refs/heads/{quote(branch, safe='/')}")
        return any(ref["ref"] == f"refs/heads/{branch}" for ref in refs)
    source = quote(f"{head.split('/')[0]}:{branch}", safe="")
    pulls = api(f"repos/{repo}/pulls?state=open&head={source}")
    return any(pull["head"]["sha"] == run["head_sha"] for pull in pulls)


def blocker(repo, run, now):
    if run["conclusion"] not in ("failure", "cancelled"):
        return f"it ended as {run['conclusion']}"
    failed = [job for job in jobs_of(repo, run) if job["conclusion"] not in PASSED
              and not reports_dependency_failure(job)]
    if not failed:
        return "no job failed"
    real = [job["name"] for job in failed if not starved(repo, job)]
    if real:
        return "only runner starvation is retried, and these jobs ended otherwise: " + ", ".join(real)
    if run["run_attempt"] >= GITHUB_ATTEMPT_LIMIT:
        return f"GitHub allows no more than {GITHUB_ATTEMPT_LIMIT} attempts"
    if not is_wanted(repo, run):
        return f"nothing open needs {run['head_sha'][:7]} any more"
    due = datetime.fromisoformat(run["updated_at"].replace("Z", "+00:00")) + PAUSE
    if run["run_attempt"] >= QUICK_ATTEMPTS and now < due:
        return f"the next attempt is due at {due:%H:%M} UTC"
    return None


def rerun(repo, run):
    try:
        api(f"repos/{repo}/actions/runs/{run['id']}/rerun-failed-jobs", method="POST")
    except subprocess.CalledProcessError:
        latest = api(f"repos/{repo}/actions/runs/{run['id']}")
        if latest["status"] == "completed" and latest["run_attempt"] == run["run_attempt"]:
            raise
        return "was already re-run"
    return f"lost jobs to runner starvation; started attempt {run['run_attempt'] + 1}"


def main():
    repo = os.environ["GH_REPO"]
    now = datetime.now(timezone.utc)
    broken = False
    for workflow in WORKFLOWS:
        for run in current_runs(repo, workflow, now):
            name = f"{workflow} run {run['id']} on {run['head_branch']}"
            try:
                reason = blocker(repo, run, now)
                outcome = f"left alone: {reason}" if reason else rerun(repo, run)
                print(f"{name} {outcome}.", flush=True)
            except subprocess.CalledProcessError as error:
                print(f"::error::{name} could not be checked: {error}", flush=True)
                broken = True
    sys.exit(broken)


if __name__ == "__main__":
    main()
