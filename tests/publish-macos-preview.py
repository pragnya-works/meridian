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
mode = os.environ["TEST_MODE"]
sha = os.environ["CM_COMMIT"]
if args[0] == "api":
    route = args[1]
    if "/actions/" in route:
        assert f"event=push&head_sha={sha}" in route
        print("completed:failure" if mode == "ci_failure" else "completed:success")
    elif "/commits/" in route:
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


def check(mode, expected_writes, succeeds):
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        scripts = root / "scripts"
        scripts.mkdir()
        shutil.copyfile(PUBLISHER, scripts / PUBLISHER.name)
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
        git.write_text(f'#!/bin/bash\n[[ "$*" == "rev-parse HEAD" ]] && echo "{COMMIT}"\n')
        git.chmod(0o755)
        env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}", CM_BRANCH="main",
                   CM_TRIGGER_SOURCE="api" if mode == "manual" else "webhook",
                   CM_COMMIT=COMMIT, PROJECT_BUILD_NUMBER="42", MERIDIAN_RELEASE_TOKEN="fixture",
                   TEST_MODE=mode)
        result = subprocess.run(["bash", str(scripts / PUBLISHER.name)], env=env,
                                capture_output=True, text=True, timeout=5)
        calls = artifacts / "calls"
        writes = [line.split()[1] for line in calls.read_text().splitlines()
                  if line.startswith(("release create", "release upload", "release edit"))] if calls.exists() else []
        assert (result.returncode == 0) == succeeds, (mode, result.stdout, result.stderr)
        assert writes == expected_writes, (mode, writes)
        print(f"{mode}: passed")


if __name__ == "__main__":
    check("manual", [], True)
    check("bad_checksum", [], False)
    check("ci_failure", [], False)
    check("bad_digest", ["create", "upload"], False)
    check("existing_draft", ["upload", "edit"], True)
    check("already_published", [], True)
    check("new_release", ["create", "upload", "edit"], True)
