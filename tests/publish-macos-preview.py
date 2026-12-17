"""Exercise the release script without GitHub writes, credentials, or a Rust build."""

import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


PUBLISHER = Path(__file__).resolve().parents[1] / "scripts/publish-macos-preview.sh"
DMG = "Meridian-macOS-universal.dmg"
COMMIT = "753cb1c916dc397dcf4c66d97d60afdfc44130e4"
TAG = "v0.1.0-preview.42"
REPOSITORY = "example-org/meridian"

GITHUB = """\
import hashlib
import json
import os
from pathlib import Path
import sys

args = sys.argv[1:]
with open("calls", "a") as log:
    print(" ".join(args), file=log)
assert os.environ["GH_TOKEN"] == "fixture"
assert os.environ["GH_REPO"] == "example-org/meridian"
mode = os.environ["TEST_MODE"]
sha = os.environ["GITHUB_SHA"]
if args[0] == "api":
    route = args[1]
    assert route.startswith("repos/example-org/meridian/"), route
    if "/commits/" in route:
        sys.exit(1)
    elif "--jq" in args:
        assert Path("published").is_file()
        print("https://github.com/example/release")
    else:
        assets = [
            {"name": f.name, "state": "uploaded",
             "digest": "sha256:" + hashlib.sha256(f.read_bytes()).hexdigest()}
            for f in Path().glob("Meridian-macOS-universal.dmg*")
        ]
        if mode == "bad_digest":
            assets[0]["digest"] = "sha256:incorrect"
        print(json.dumps({"prerelease": True, "assets": assets}))
else:
    assert args[0] == "release" and args[2] == "v0.1.0-preview.42"
    action = args[1]
    if action == "view":
        if mode not in ("already_published", "existing_draft") and not Path("draft").exists():
            sys.exit(1)
        print(json.dumps({"databaseId": 123, "isDraft": mode != "already_published",
                          "targetCommitish": sha}))
    elif action == "create":
        assert "--draft" in args and "--prerelease" in args and sha in args
        Path("draft").touch()
    elif action == "upload":
        assert args[3:5] == ["Meridian-macOS-universal.dmg", "Meridian-macOS-universal.dmg.sha256"]
    elif action == "edit":
        assert args[3:] == ["--draft=false"]
        Path("published").touch()
    else:
        raise AssertionError(args)
"""

GIT = f"""\
#!/bin/bash
case "$*" in
    "rev-parse HEAD") echo "{COMMIT}" ;;
    "rev-list --count {COMMIT}") echo 42 ;;
esac
"""

R2 = """\
#!/bin/bash
printf '%s\\n' "$@" > r2-calls
"""


def check(mode, expected_writes, publishes, succeeds):
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        scripts = root / "scripts"
        scripts.mkdir()
        shutil.copyfile(PUBLISHER, scripts / PUBLISHER.name)
        r2 = scripts / "publish-macos-r2.sh"
        r2.write_text(R2)
        r2.chmod(0o755)
        cargo = root / "crates/meridian-cli"
        cargo.mkdir(parents=True)
        (cargo / "Cargo.toml").write_text('[package]\nversion = "0.1.0"\n')
        artifacts = root / "artifacts/macos"
        artifacts.mkdir(parents=True)
        data = b"DMG fixture"
        (artifacts / DMG).write_bytes(data)
        checksum = hashlib.sha256(data).hexdigest() if mode != "bad_checksum" else "0" * 64
        (artifacts / (DMG + ".sha256")).write_text(f"{checksum}  {DMG}\n")
        stub = root / "gh"
        stub.write_text("#!/usr/bin/env python3\n" + GITHUB)
        stub.chmod(0o755)
        git = root / "git"
        git.write_text(GIT)
        git.chmod(0o755)
        env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}",
                   GITHUB_EVENT_NAME="workflow_dispatch" if mode == "manual" else "push",
                   GITHUB_REF="refs/heads/main",
                   GITHUB_SHA=COMMIT, GH_TOKEN="fixture", TEST_MODE=mode)
        if mode == "malformed_repository":
            env["GITHUB_REPOSITORY"] = "example-org/meridian/extra"
        elif mode != "missing_repository":
            env["GITHUB_REPOSITORY"] = REPOSITORY
        else:
            env.pop("GITHUB_REPOSITORY", None)
        if mode != "missing_r2_account":
            env["CLOUDFLARE_ACCOUNT_ID"] = "fixture"
        if mode != "missing_r2_token":
            env["CLOUDFLARE_API_TOKEN"] = "fixture"
        if mode != "missing_signing_key":
            env["MERIDIAN_UPDATE_SIGNING_KEY"] = "fixture"
        result = subprocess.run(["bash", str(scripts / PUBLISHER.name)], env=env,
                                capture_output=True, text=True, timeout=5)
        calls = artifacts / "calls"
        writes = [line.split()[1] for line in calls.read_text().splitlines()
                  if line.startswith(("release create", "release upload", "release edit"))] if calls.exists() else []
        r2_calls = artifacts / "r2-calls"
        handoff = r2_calls.read_text().splitlines() if r2_calls.exists() else []
        assert (result.returncode == 0) == succeeds, (mode, result.stdout, result.stderr)
        assert writes == expected_writes, (mode, writes)
        assert handoff == ([DMG, TAG, "42"] if publishes else []), (mode, handoff)
        print(f"{mode}: passed")


if __name__ == "__main__":
    check("manual", [], False, True)
    check("missing_repository", [], False, False)
    check("malformed_repository", [], False, False)
    check("missing_r2_account", [], False, False)
    check("missing_r2_token", [], False, False)
    check("missing_signing_key", [], False, False)
    check("bad_checksum", [], False, False)
    check("bad_digest", ["create", "upload"], False, False)
    check("existing_draft", ["upload", "edit"], True, True)
    check("already_published", [], True, True)
    check("new_release", ["create", "upload", "edit"], True, True)
