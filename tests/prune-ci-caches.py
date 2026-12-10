"""Drive the cache prune script against a fake GitHub API without network."""

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

SCRIPT = Path(__file__).resolve().parents[1] / "scripts/prune-ci-caches.py"
REPO = "example/meridian"
# Load BUDGET from the script without leaving a __pycache__ next to it.
sys.dont_write_bytecode = True
_spec = importlib.util.spec_from_file_location("prune", SCRIPT)
_prune = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_prune)
BUDGET = _prune.BUDGET

# Serves caches, pull requests and branches from state.json, pages lists the
# way GitHub does, and records every DELETE. A cache id in "vanished" answers
# its DELETE with 404, and a branch in "broken" fails its lookup with a 500.
GITHUB = """\
import json
from pathlib import Path
import re
import sys
from urllib.parse import parse_qs, urlsplit

state_file = Path(__file__).with_name("state.json")
state = json.loads(state_file.read_text())
assert sys.argv[1:3] == ["api", "--method"], sys.argv
method, url = sys.argv[3], urlsplit(sys.argv[4])
query = {name: values[0] for name, values in parse_qs(url.query).items()}
repo = "example/meridian"


def page(items):
    size, number = int(query["per_page"]), int(query["page"])
    return items[(number - 1) * size:number * size]


def reply(value):
    print(json.dumps(value))
    state_file.write_text(json.dumps(state))
    sys.exit(0)


def fail(status):
    print(f"gh: failure (HTTP {status})", file=sys.stderr)
    sys.exit(1)


if method == "DELETE":
    identifier = int(re.fullmatch(rf"repos/{repo}/actions/caches/(\\d+)", url.path)[1])
    state["deleted"].append(identifier)
    if identifier in state["vanished"]:
        state_file.write_text(json.dumps(state))
        fail(404)
    reply(None)
assert method == "GET", method
if url.path == f"repos/{repo}/actions/caches":
    assert query["sort"] == "created_at" and query["direction"] == "desc", query
    reply({"total_count": len(state["caches"]), "actions_caches": page(state["caches"])})
if url.path == f"repos/{repo}":
    reply({"default_branch": "main"})
if url.path == f"repos/{repo}/pulls":
    assert query["state"] == "open", query
    reply(page([{"number": number} for number in state["open_pulls"]]))
if match := re.fullmatch(rf"repos/{repo}/git/ref/heads/(.+)", url.path):
    if match[1] in state["broken"]:
        fail(500)
    if match[1] not in state["branches"]:
        fail(404)
    reply({"object": {"sha": "0" * 40}})
raise AssertionError(sys.argv[4])
"""


def cache(identifier, key, ref="refs/heads/main", day=1, version="v", size=10**8, used=None):
    return {"id": identifier, "key": key, "ref": ref, "version": version,
            "created_at": f"2026-12-{day:02}T00:00:00Z",
            "last_accessed_at": f"2026-12-{used or day:02}T00:00:00Z", "size_in_bytes": size}


def run(caches, *args, open_pulls=(), branches=(), broken=(), vanished=()):
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        state = {"caches": caches, "open_pulls": list(open_pulls), "branches": list(branches),
                 "broken": list(broken), "vanished": list(vanished), "deleted": []}
        (root / "state.json").write_text(json.dumps(state))
        stub = root / "gh"
        stub.write_text(f"#!{sys.executable}\n" + GITHUB)
        stub.chmod(0o755)
        env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}", GH_REPO=REPO)
        result = subprocess.run([sys.executable, str(SCRIPT), *args], env=env,
                                capture_output=True, text=True, timeout=10)
        deleted = json.loads((root / "state.json").read_text())["deleted"]
        return result, sorted(deleted)


def check(name, caches, expected, *args, **kwargs):
    result, deleted = run(caches, *args, **kwargs)
    assert result.returncode == 0, (name, result.stdout, result.stderr)
    assert deleted == sorted(expected), (name, deleted, result.stdout)
    print(f"{name}: passed")
    return result


if __name__ == "__main__":
    generations = [
        # rust-cache: an older toolchain hash and two older manifest hashes.
        cache(1, "v0-rust-rust-Darwin-arm64-5711143c-b6f49e34", day=1),
        cache(2, "v0-rust-rust-Darwin-arm64-5653ffb7-0c2d48c4", day=2),
        cache(3, "v0-rust-rust-Darwin-arm64-5653ffb7-a57ce929", day=3),
        cache(4, "v0-rust-rust-Darwin-arm64-5653ffb7-eb0c8db0", day=4),
        # Per-target families stay apart even though they share a prefix.
        cache(5, "macos-binary-v1-aarch64-apple-darwin-" + "a" * 64, day=2),
        cache(6, "macos-binary-v1-aarch64-apple-darwin-" + "b" * 64, day=3),
        cache(7, "macos-binary-v1-x86_64-apple-darwin-" + "a" * 64, day=2),
        # Commit-keyed DMGs keep only the latest commit's.
        cache(8, "macos-dmg-v2-" + "1" * 40, day=2),
        cache(9, "macos-dmg-v2-" + "2" * 40, day=4),
        # The same family saved with other paths is a different cache version.
        cache(10, "macos-dmg-v2-" + "3" * 40, day=1, version="other-paths"),
    ]
    check("superseded generations", generations, [1, 2, 3, 5, 8])

    pulls = [
        cache(20, "v0-rust-rust-Darwin-arm64-5653ffb7-11111111", "refs/pull/8/merge", day=4),
        cache(21, "v0-rust-rust-Darwin-arm64-5653ffb7-22222222", "refs/pull/9/merge", day=2),
        cache(22, "v0-rust-rust-Darwin-arm64-5653ffb7-33333333", "refs/pull/9/merge", day=3),
    ]
    check("closed pull request and open pull request", pulls, [20, 21], open_pulls=[9])

    branches = [
        cache(30, "v0-rust-rust-Darwin-arm64-5653ffb7-44444444", "refs/heads/gone", day=4),
        cache(31, "v0-rust-rust-Darwin-arm64-5653ffb7-55555555", "refs/heads/feat/kept", day=4),
    ]
    check("deleted branch", branches, [30], branches=["feat/kept"])

    # Every fake gh call starts a Python process, so this keeps the deletions
    # to two: 250 caches in their own families, newest first, except that the
    # entries at positions 150 and 249 are older saves of the first two
    # families. Only reading pages two and three finds them.
    many = [cache(1000 - n, f"macos-dmg-v2-{n:040x}", version=f"v{n}", size=10**6) for n in range(250)]
    many[150]["version"], many[249]["version"] = "v0", "v1"
    check("pages past the first hundred", many, [1000 - 150, 1000 - 249])

    third = BUDGET // 3
    budget = [
        cache(40, "v0-rust-rust-Darwin-arm64-5653ffb7-66666666", day=1, size=third),
        cache(41, "v0-rust-rust-Darwin-arm64-5653ffb7-77777777", "refs/pull/1/merge", day=2, used=5, size=third),
        cache(42, "v0-rust-rust-Darwin-arm64-5653ffb7-88888888", "refs/pull/2/merge", day=3, used=3, size=third),
        cache(43, "v0-rust-rust-Darwin-arm64-5653ffb7-99999999", "refs/pull/3/merge", day=4, used=4, size=third),
    ]
    light = check("over budget evicts the least recently used pull request", budget, [42], open_pulls=[1, 2, 3])
    assert "::warning::" not in light.stdout, light.stdout
    main = [
        cache(50, "v0-rust-rust-Darwin-arm64-5653ffb7-aaaaaaaa", day=4, size=2 * third),
        cache(51, "v0-rust-dmg-Darwin-arm64-5653ffb7-bbbbbbbb", day=1, size=2 * third),
        cache(52, "v0-rust-rust-Darwin-arm64-5653ffb7-cccccccc", "refs/pull/4/merge", day=4, size=third),
    ]
    heavy = check("main over budget evicts its least recently used family last", main, [51, 52], open_pulls=[4])
    assert "::warning::Evicting v0-rust-dmg-Darwin-arm64-5653ffb7-bbbbbbbb from main" in heavy.stdout, heavy.stdout

    check("cache already gone", generations[:2], [1], vanished=[1])

    dry = check("dry run", generations, [], "--dry-run")
    assert "Would delete v0-rust-rust-Darwin-arm64-5711143c-b6f49e34" in dry.stdout, dry.stdout

    result, deleted = run(generations + branches, broken=["gone"])
    assert result.returncode != 0 and deleted == [], (result.stdout, result.stderr, deleted)
    print("failed lookup deletes nothing: passed")
