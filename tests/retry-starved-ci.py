"""Drive the ci retry script against a fake GitHub API without network or sleeps."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

SCRIPT = Path(__file__).resolve().parents[1] / "scripts/retry-starved-ci.py"
REPO = "example/meridian"
SHA = "c914fd5a8b0c1d2e3f405162738495a6b7c8d9e0"
STARVED = "The job was not acquired by Runner of type hosted even after multiple attempts"
SUPERSEDED = "Canceling since a higher priority waiting request for ci-dmg exists"

# Serves one workflow run whose attempts come from state.json. After a re-run
# request the run first still reports the finished attempt, then the new one in
# progress, as GitHub does, before the new attempt completes.
GITHUB = """\
import json
from pathlib import Path
import re
import sys

state_file = Path(__file__).with_name("state.json")
state = json.loads(state_file.read_text())
assert sys.argv[1:3] == ["api", "--method"], sys.argv
method, path = sys.argv[3], sys.argv[4]
repo = "example/meridian"


def attempt(number):
    return state["attempts"][number - 1]


def run(number, status):
    return {"id": 7, "run_number": 40, "workflow_id": 3, "event": "push",
            "run_attempt": number, "status": status,
            "conclusion": attempt(number)["conclusion"] if status == "completed" else None,
            "head_sha": state["sha"], "head_branch": "main",
            "head_repository": {"full_name": repo}}


def reply(value):
    print(json.dumps(value))
    state_file.write_text(json.dumps(state))
    sys.exit(0)


current = state["current"]
if method == "POST":
    assert path == f"repos/{repo}/actions/runs/7/rerun-failed-jobs", path
    assert run(current, "completed")["status"] == "completed"
    assert current < len(state["attempts"]), "re-ran past the last fixture attempt"
    state["current"] = current + 1
    state["lag"] = 2
    state["reruns"] += 1
    reply({})
if path == f"repos/{repo}/actions/runs/7":
    lag = state["lag"]
    state["lag"] = max(lag - 1, 0)
    reply(run(current - 1, "completed") if lag == 2 else run(current, "in_progress" if lag else "completed"))
if match := re.fullmatch(rf"repos/{repo}/actions/runs/7/attempts/(\\d+)/jobs\\?per_page=100", path):
    reply({"jobs": attempt(int(match[1]))["jobs"]})
if match := re.fullmatch(rf"repos/{repo}/check-runs/(\\d+)/annotations", path):
    job = next(job for a in state["attempts"] for job in a["jobs"] if job["id"] == int(match[1]))
    reply([{"annotation_level": "failure", "message": job["annotation"]}])
if path == f"repos/{repo}/actions/workflows/3/runs?branch=main&event=push&per_page=100&page=1":
    newest = state["newest"]
    reply({"workflow_runs": [{"id": newest, "run_number": 40 + (newest != 7)}]})
if path == f"repos/{repo}/actions/runs/8/jobs?per_page=100":
    reply({"jobs": [{"name": "macos-binary (arm64)", "conclusion": state["binary"]}]})
if path == f"repos/{repo}/git/ref/heads/main":
    if state["tip"] is None:
        print("gh: Not Found (HTTP 404)", file=sys.stderr)
        sys.exit(1)
    reply({"object": {"sha": state["tip"]}})
raise AssertionError(path)
"""


def job(identifier, name, conclusion, ran=True, annotation=""):
    steps = [{"name": "Set up job", "conclusion": conclusion}] if ran else []
    return {"id": identifier, "name": name, "conclusion": conclusion, "steps": steps, "annotation": annotation}


def starved_attempt(base):
    return {"conclusion": "failure", "jobs": [
        job(base + 1, "rust", "success"),
        job(base + 2, "macos-binary (aarch64-apple-darwin, arm64)", "success"),
        job(base + 3, "macos-binary (x86_64-apple-darwin, x86_64)", "cancelled", False, STARVED),
        job(base + 4, "dmg", "skipped", False),
        job(base + 5, "publish", "skipped", False),
    ]}


PASSED = {"conclusion": "success", "jobs": [job(900, "rust", "success")]}


def check(name, attempts, expected_reruns, reason, tip=SHA, newest=7, binary="success"):
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        state = {"binary": binary, "attempts": attempts, "current": 1, "lag": 0, "reruns": 0, "sha": SHA, "tip": tip, "newest": newest}
        (root / "state.json").write_text(json.dumps(state))
        stub = root / "gh"
        stub.write_text(f"#!{sys.executable}\n" + GITHUB)
        stub.chmod(0o755)
        env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}", GH_REPO=REPO, CI_RETRY_POLL_SECONDS="0")
        result = subprocess.run([sys.executable, str(SCRIPT), "7"], env=env,
                                capture_output=True, text=True, timeout=10)
        assert result.returncode == 0, (name, result.stdout, result.stderr)
        reruns = json.loads((root / "state.json").read_text())["reruns"]
        assert reruns == expected_reruns, (name, reruns, result.stdout)
        assert reason in result.stdout, (name, result.stdout)
        print(f"{name}: passed")


if __name__ == "__main__":
    check("passed run", [PASSED], 0, "the run passed")
    check("starved slice recovers", [starved_attempt(0), PASSED], 1, "the run passed")
    check("starved twice then recovers", [starved_attempt(0), starved_attempt(10), PASSED], 2, "the run passed")
    check("starvation persists", [starved_attempt(10 * n) for n in range(4)], 3, "no runner for 4 attempts")
    reported = starved_attempt(0)
    reported["jobs"][0] = job(1, "rust", "failure")
    reported["jobs"][0]["steps"].append({"name": "Verify required CI results", "conclusion": "failure"})
    check("summary reports runner starvation", [reported, PASSED], 1, "the run passed")
    check("newer web push leaves release eligible", [reported, PASSED], 1, "the run passed",
          newest=8, binary="skipped")
    reported["jobs"][1] = job(2, "workspace", "failure")
    check("summary cannot hide a test failure", [reported, PASSED], 0, "ended otherwise: workspace")
    real = starved_attempt(0)
    real["jobs"][0] = job(1, "rust", "failure")
    check("real failure stays red", [real, PASSED], 0, "ended otherwise: rust")
    late = starved_attempt(0)
    late["jobs"][0] = job(1, "rust", "failure", annotation=STARVED)
    check("requeued job that ran stays red", [late, PASSED], 0, "ended otherwise: rust")
    superseded = starved_attempt(0)
    superseded["jobs"][3] = job(4, "dmg", "cancelled", False, SUPERSEDED)
    check("other cancel stays red", [superseded, PASSED], 0, "ended otherwise: dmg")
    check("newer ci run supersedes", [starved_attempt(0), PASSED], 0, "a newer ci run on main supersedes c914fd5",
          tip="f" * 40, newest=8)
    check("newer commit without a ci run still retries", [starved_attempt(0), PASSED], 1, "the run passed", tip="f" * 40)
    check("deleted branch", [starved_attempt(0), PASSED], 0, "main no longer exists", tip=None)
    check("starved then real failure", [starved_attempt(0), real], 1, "ended otherwise: rust")
