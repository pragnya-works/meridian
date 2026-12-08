"""Exercise the R2 publisher without Cloudflare, network access, or a real DMG."""

import json
import os
from pathlib import Path
import subprocess
import tempfile


PUBLISHER = Path(__file__).resolve().parents[1] / "scripts/publish-macos-r2.sh"
DMG = "Meridian-macOS-universal.dmg"
ACCOUNT = "3400da18a161ac1f5eacb60a50070a31"

NPX = """\
import os
from pathlib import Path
import shutil
import sys

args = sys.argv[1:]
with open(os.environ["FAKE_NPX_LOG"], "a") as log:
    print(" ".join(args), file=log)
assert args[:2] == ["--yes", "wrangler@4.171.0"]
assert args[2:4] == ["r2", "object"]
action = args[4]
bucket, key = args[5].split("/", 1)
assert bucket == "meridian-downloads"
path = Path(os.environ["FAKE_R2_STORE"]) / key
if action == "put":
    source = Path(args[args.index("--file") + 1])
    path.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, path)
elif action == "get":
    target = Path(args[args.index("--file") + 1])
    if not path.is_file():
        print("The specified object does not exist.", file=sys.stderr)
        sys.exit(1)
    shutil.copyfile(path, target)
else:
    raise AssertionError(args)
"""

CURL = """\
import json
import os
from pathlib import Path
import sys
from urllib.parse import unquote, urlsplit

args = sys.argv[1:]
method = "GET"
output = None
data = []
body_file = None
url = None
value_options = {"--request", "--header", "--output", "--write-out", "--data-urlencode", "--data-binary", "--retry", "--connect-timeout", "--max-time"}
index = 0
while index < len(args):
    arg = args[index]
    if arg in value_options:
        value = args[index + 1]
        if arg == "--request":
            method = value
        elif arg == "--output":
            output = Path(value)
        elif arg == "--data-urlencode":
            data.append(value)
        elif arg == "--data-binary":
            body_file = Path(value[1:]) if value.startswith("@") else None
        index += 2
    elif arg.startswith("-"):
        index += 1
    else:
        url = arg
        index += 1

assert output is not None and url is not None
root = Path(os.environ["FAKE_R2_STORE"])
with open(os.environ["FAKE_CURL_LOG"], "a") as log:
    print(f"{method} {url}", file=log)


def respond(status, payload):
    output.write_text(json.dumps(payload))
    print(str(status), end="")
    sys.exit(0)


def failure(status, message):
    respond(status, {"success": False, "errors": [{"code": status, "message": message}], "messages": [], "result": None})

parts = urlsplit(url)
expected_prefix = f"/client/v4/accounts/{os.environ['CLOUDFLARE_ACCOUNT_ID']}/r2/buckets/meridian-downloads/objects"
if not parts.path.startswith(expected_prefix):
    failure(404, "unknown R2 objects route")

suffix = parts.path[len(expected_prefix):]
if method == "GET" and suffix == "":
    params = {}
    for entry in data:
        name, value = entry.split("=", 1)
        params[name] = value
    prefix = params.get("prefix", "")
    per_page = int(params.get("per_page", "1000"))
    per_page = int(os.environ.get("FAKE_R2_PAGE_SIZE", per_page))
    start = int(params.get("cursor", "0") or 0)
    object_keys = sorted(
        path.relative_to(root).as_posix()
        for path in root.rglob("*")
        if path.is_file() and path.relative_to(root).as_posix().startswith(prefix)
    )
    page = object_keys[start:start + per_page]
    end = start + len(page)
    truncated = end < len(object_keys)
    respond(200, {
        "success": True,
        "errors": [],
        "messages": [],
        "result": [{"key": key} for key in page],
        "result_info": {"cursor": str(end) if truncated else "", "is_truncated": truncated, "per_page": per_page},
    })

if method == "GET" and suffix.startswith("/"):
    key = unquote(suffix[1:])
    path = root / key
    if not path.is_file():
        failure(404, "The specified object key does not exist.")
    output.write_bytes(path.read_bytes())
    print("200", end="")
    sys.exit(0)

if method == "PUT" and suffix.startswith("/"):
    key = unquote(suffix[1:])
    assert body_file is not None
    path = root / key
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(body_file.read_bytes())
    respond(200, {"success": True, "errors": [], "messages": [], "result": {"key": key}})

if method == "DELETE" and suffix.startswith("/"):
    key = unquote(suffix[1:])
    once = os.environ.get("FAKE_R2_DELETE_FAIL_ONCE")
    marker = Path(os.environ["FAKE_R2_FAILURE_MARKS"]) / "delete-failed"
    if once == key and not marker.exists():
        marker.parent.mkdir(parents=True, exist_ok=True)
        marker.touch()
        failure(500, "injected delete failure")
    path = root / key
    if not path.is_file():
        failure(404, "The specified object key does not exist.")
    path.unlink()
    respond(200, {"success": True, "errors": [], "messages": [], "result": {"key": key}})

failure(400, "unsupported fake curl request")
"""


SIGNER = """import sys

# Constant well-formed output: the shell publisher must only check shape,
# never re-verify. Real signing is covered by the meridian-update tests.
print("A" * 86 + "==")
"""


def write_object(store, key, value):
    path = store / key
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(value, bytes):
        path.write_bytes(value)
    else:
        path.write_text(value)


def object_keys(store):
    if not store.exists():
        return []
    return sorted(path.relative_to(store).as_posix() for path in store.rglob("*") if path.is_file())


def snapshot(store):
    return {key: (store / key).read_bytes() for key in object_keys(store)}


def tag_for(build):
    return f"v0.1.0-preview.{build}"


def dmg_key(build):
    return f"macos/{tag_for(build)}/{DMG}"


def latest_value(build):
    return json.dumps({"tag": tag_for(build), "build": build})


def latest(state):
    return json.loads(state["macos/latest.json"].decode())


def assert_signed_manifest(state, build):
    import hashlib

    manifest = latest(state)
    candidate = f"candidate {build}\n".encode()
    assert manifest["tag"] == tag_for(build)
    assert manifest["build"] == build
    assert manifest["sha256"] == hashlib.sha256(candidate).hexdigest()
    assert manifest["bytes"] == len(candidate)
    assert isinstance(manifest["signature"], str) and manifest["signature"].endswith("==")
    assert len(manifest["signature"]) == 88


def run_publish(name, objects, build, extra_env=None, expect_success=True):
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        store = root / "store"
        store.mkdir()
        for key, value in objects.items():
            write_object(store, key, value)
        bin_directory = root / "bin"
        bin_directory.mkdir()
        npx = bin_directory / "npx"
        npx.write_text("#!/usr/bin/env python3\n" + NPX)
        npx.chmod(0o755)
        curl = bin_directory / "curl"
        curl.write_text("#!/usr/bin/env python3\n" + CURL)
        curl.chmod(0o755)
        signer = bin_directory / "update-sign"
        signer.write_text("#!/usr/bin/env python3\n" + SIGNER)
        signer.chmod(0o755)
        candidate = root / "candidate.dmg"
        candidate.write_bytes(f"candidate {build}\n".encode())
        env = dict(
            os.environ,
            PATH=f"{bin_directory}:{os.environ['PATH']}",
            CLOUDFLARE_ACCOUNT_ID=ACCOUNT,
            CLOUDFLARE_API_TOKEN="fixture",
            MERIDIAN_UPDATE_SIGNING_KEY="fixture-key",
            MERIDIAN_UPDATE_SIGNER=str(bin_directory / "update-sign"),
            FAKE_R2_STORE=str(store),
            FAKE_NPX_LOG=str(root / "npx.log"),
            FAKE_CURL_LOG=str(root / "curl.log"),
            FAKE_R2_FAILURE_MARKS=str(root / "failure-marks"),
        )
        if extra_env:
            env.update(extra_env)
        result = subprocess.run(
            ["bash", str(PUBLISHER), str(candidate), tag_for(build), str(build)],
            env=env,
            capture_output=True,
            text=True,
            timeout=15,
        )
        assert (result.returncode == 0) == expect_success, (name, result.stdout, result.stderr)
        return snapshot(store), result


def check_new_build_deletes_previous_release():
    state, result = run_publish(
        "new build",
        {
            "macos/latest.json": latest_value(41),
            dmg_key(41): b"old dmg",
            f"macos/{tag_for(41)}/checksum file.txt": b"future metadata",
            "changelog/public.json": "{}",
            "macos/not-a-preview/object": b"leave me",
        },
        42,
    )
    assert_signed_manifest(state, 42)
    assert state[dmg_key(42)] == b"candidate 42\n"
    assert dmg_key(41) not in state
    assert f"macos/{tag_for(41)}/checksum file.txt" not in state
    assert "changelog/public.json" in state
    assert "macos/not-a-preview/object" in state
    print("new build deletes previous release: passed")


def check_same_build_retries_cleanup():
    extra_env = {"FAKE_R2_DELETE_FAIL_ONCE": dmg_key(41)}
    state, first = run_publish(
        "first cleanup attempt",
        {
            "macos/latest.json": latest_value(41),
            dmg_key(41): b"older live dmg",
        },
        42,
        extra_env=extra_env,
        expect_success=False,
    )
    assert dmg_key(41) in state
    assert dmg_key(42) in state

    state, second = run_publish(
        "cleanup retry",
        {
            "macos/latest.json": latest_value(42),
            dmg_key(42): b"live dmg",
            dmg_key(41): b"leaked dmg",
        },
        42,
    )
    assert dmg_key(41) not in state
    assert state[dmg_key(42)] == b"candidate 42\n"
    assert latest(state)["build"] == 42
    print("same-build retry cleans leaked DMGs: passed")


def check_older_build_never_replaces_latest():
    state, result = run_publish(
        "older build",
        {
            "macos/latest.json": latest_value(42),
            dmg_key(42): b"live dmg",
        },
        41,
    )
    # The pointer never moved, so the pre-existing manifest is byte-identical
    # rather than rewritten.
    assert latest(state) == {"tag": tag_for(42), "build": 42}
    assert state[dmg_key(42)] == b"live dmg"
    assert dmg_key(41) not in state
    print("older build leaves latest alone and cleans itself: passed")


def check_missing_pointer_bootstraps_and_sweeps():
    state, result = run_publish(
        "missing pointer",
        {
            dmg_key(40): b"orphaned dmg",
        },
        42,
    )
    assert_signed_manifest(state, 42)
    assert dmg_key(42) in state
    assert dmg_key(40) not in state
    print("missing pointer bootstraps and sweeps orphans: passed")


def check_corrupt_pointer_fails_before_upload():
    state, result = run_publish(
        "corrupt pointer",
        {
            "macos/latest.json": json.dumps({"tag": "../../bad", "build": 41}),
            dmg_key(41): b"old dmg",
        },
        42,
        expect_success=False,
    )
    assert dmg_key(42) not in state
    assert dmg_key(41) in state
    print("corrupt pointer fails before upload: passed")


def check_paginated_sweep():
    objects = {"macos/latest.json": latest_value(40), dmg_key(40): b"live"}
    for build in (31, 32, 33, 34):
        objects[dmg_key(build)] = f"old {build}".encode()
    state, result = run_publish("paginated sweep", objects, 40, extra_env={"FAKE_R2_PAGE_SIZE": "1"})
    assert dmg_key(40) in state
    for build in (31, 32, 33, 34):
        assert dmg_key(build) not in state
    print("paginated sweep removes every obsolete DMG: passed")


def check_missing_account_fails_before_upload():
    state, result = run_publish(
        "missing account",
        {"macos/latest.json": latest_value(41), dmg_key(41): b"old dmg"},
        42,
        extra_env={"CLOUDFLARE_ACCOUNT_ID": ""},
        expect_success=False,
    )
    assert dmg_key(42) not in state
    assert dmg_key(41) in state
    print("missing account fails before upload: passed")


if __name__ == "__main__":
    check_new_build_deletes_previous_release()
    check_same_build_retries_cleanup()
    check_older_build_never_replaces_latest()
    check_missing_pointer_bootstraps_and_sweeps()
    check_corrupt_pointer_fails_before_upload()
    check_paginated_sweep()
    check_missing_account_fails_before_upload()
