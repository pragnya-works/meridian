import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile

from publish_macos_r2_fakes import CURL, NPX, SIGNER, FakeSite


PUBLISHER = Path(__file__).resolve().parents[1] / "scripts/publish-macos-r2.sh"
DMG = "Meridian-macOS-universal.dmg"
ACCOUNT = "3400da18a161ac1f5eacb60a50070a31"
TOKEN = "fixture-r2-token"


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


def run_publish(name, objects, build, extra_env=None, expect_success=True, latest_response=None,
                dmg_response=None):
    with tempfile.TemporaryDirectory() as temporary, FakeSite(
        Path(temporary) / "store", latest_response, dmg_response
    ) as site:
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
            CLOUDFLARE_API_TOKEN=TOKEN,
            MERIDIAN_UPDATE_SIGNING_KEY="fixture-key",
            MERIDIAN_UPDATE_SIGNER=str(bin_directory / "update-sign"),
            FAKE_R2_STORE=str(store),
            FAKE_NPX_LOG=str(root / "npx.log"),
            FAKE_CURL_LOG=str(root / "curl.log"),
            FAKE_R2_FAILURE_MARKS=str(root / "failure-marks"),
            MERIDIAN_SITE_URL=site.url,
            REAL_CURL=shutil.which("curl"),
            NO_PROXY="127.0.0.1",
            no_proxy="127.0.0.1",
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
        for method, request_path, headers in site.requests:
            assert "authorization" not in {header.lower() for header in headers}, (name, request_path)
            assert TOKEN not in f"{method} {request_path} {headers}", (name, request_path)
        result.site_requests = [(method, request_path) for method, request_path, _ in site.requests]
        curl_log = root / "curl.log"
        result.curl_log = curl_log.read_text() if curl_log.exists() else ""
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


LATEST_PATH = "/download/macos/latest.json"


def dmg_path(build):
    return f"/download/macos/{tag_for(build)}/{DMG}"


def candidate_size(build):
    return len(f"candidate {build}\n".encode())


def response(body, status=200, headers=None):
    encoded = body.encode()
    return status, {"Content-Length": str(len(encoded)), **(headers or {})}, encoded


def previous_release():
    return {"macos/latest.json": latest_value(41), dmg_key(41): b"old dmg"}


def assert_site_failure(name, result, *messages):
    assert "Check the site's Worker deployment and routes, not R2." in result.stderr, (name, result.stderr)
    assert "No old R2 objects were deleted." in result.stderr, (name, result.stderr)
    assert "serves v0.1.0-preview" not in result.stdout, (name, result.stdout)
    for message in messages:
        assert message in result.stderr, (name, message, result.stderr)


def check_published_release_is_verified_on_the_site():
    state, result = run_publish("verified release", previous_release(), 42)
    assert result.site_requests == [("GET", LATEST_PATH), ("HEAD", dmg_path(42))]
    assert f"serves {tag_for(42)}." in result.stdout
    assert dmg_key(41) not in state
    print("published release is verified on the public site: passed")


def check_site_without_the_pointer_keeps_old_downloads_until_repaired():
    state, result = run_publish(
        "site 404", previous_release(), 42, latest_response=response("Not found", 404), expect_success=False
    )
    assert_site_failure("site 404", result, f"{LATEST_PATH} answered HTTP 404, not 200.")
    assert latest(state)["build"] == 42
    assert state[dmg_key(41)] == b"old dmg"
    assert dmg_key(42) in state

    state, result = run_publish("site repaired", state, 42)
    assert_signed_manifest(state, 42)
    assert dmg_key(41) not in state
    assert state[dmg_key(42)] == b"candidate 42\n"
    print("site 404 keeps old downloads and a re-run finishes cleanup: passed")


def check_other_statuses_fail_without_long_waits():
    for status, headers in ((302, {"Location": "/"}), (503, {"Retry-After": "60"})):
        state, result = run_publish(
            f"site {status}",
            previous_release(),
            42,
            latest_response=response(latest_value(42), status, headers),
            expect_success=False,
        )
        assert_site_failure(f"site {status}", result, f"answered HTTP {status}, not 200.")
        assert dmg_key(41) in state
    print("redirects and outages fail without long waits: passed")


def check_stale_or_wrong_pointer_fails():
    served = (
        (tag_for(41), 41),
        (tag_for(42), 41),
        ("v0.2.0-preview.42", 42),
    )
    for tag, build in served:
        state, result = run_publish(
            "stale pointer",
            previous_release(),
            42,
            latest_response=response(json.dumps({"tag": tag, "build": build})),
            expect_success=False,
        )
        assert_site_failure(
            "stale pointer",
            result,
            f'serves {{"tag":"{tag}","build":{build}}}, not {tag_for(42)} build 42.',
        )
        assert result.site_requests == [("GET", LATEST_PATH)]
        assert dmg_key(41) in state
    print("stale or wrong tag and build fail: passed")


def check_malformed_pointer_fails():
    bodies = (
        "<!doctype html><title>Meridian</title>",
        "",
        "{",
        "null",
        "[]",
        json.dumps({"tag": tag_for(42)}),
        json.dumps({"tag": tag_for(42), "build": "42"}),
        latest_value(42) + latest_value(42),
    )
    for body in bodies:
        state, result = run_publish(
            "malformed pointer",
            previous_release(),
            42,
            latest_response=response(body),
            expect_success=False,
        )
        assert_site_failure(body, result, "did not serve a valid latest.json.")
        assert dmg_key(41) in state
    print("malformed latest.json fails: passed")


def check_unreachable_site_fails():
    with socket.socket() as closed:
        closed.bind(("127.0.0.1", 0))
        url = f"http://127.0.0.1:{closed.getsockname()[1]}"
        state, result = run_publish(
            "unreachable site",
            previous_release(),
            42,
            extra_env={"MERIDIAN_SITE_URL": url},
            expect_success=False,
        )
    assert_site_failure("unreachable site", result, f"The public site could not be read at {url}{LATEST_PATH}.")
    assert dmg_key(41) in state
    print("unreachable site fails: passed")


def check_cut_off_response_fails():
    state, result = run_publish(
        "cut off response",
        previous_release(),
        42,
        latest_response=response(latest_value(42), headers={"Content-Length": "4096"}),
        expect_success=False,
    )
    assert_site_failure("cut off response", result, "The public site could not be read at ")
    assert result.site_requests == [("GET", LATEST_PATH)]
    assert dmg_key(41) in state
    print("cut-off response fails: passed")


def check_default_site_is_the_public_https_address():
    state, result = run_publish(
        "default site",
        previous_release(),
        42,
        extra_env={"MERIDIAN_SITE_URL": ""},
        expect_success=False,
    )
    assert f"SITE https://getmeridian-app.com{LATEST_PATH}\n" in result.curl_log
    assert dmg_key(41) in state
    print("default site is the public HTTPS address: passed")


def check_missing_or_wrong_size_dmg_fails():
    size = candidate_size(42)
    cases = (
        ((404, None), "answered HTTP 404, not 200."),
        ((200, size - 1), f"answered Content-Length {size - 1}, not {size}."),
        ((200, size + 1), f"answered Content-Length {size + 1}, not {size}."),
        ((200, None), f"answered Content-Length none, not {size}."),
    )
    already_live = {"macos/latest.json": latest_value(42), dmg_key(42): b"live dmg", dmg_key(41): b"old dmg"}
    for objects in (previous_release(), already_live):
        for dmg_response, message in cases:
            state, result = run_publish(
                "bad dmg", objects, 42, dmg_response=dmg_response, expect_success=False
            )
            assert_site_failure("bad dmg", result, f"{dmg_path(42)} {message}")
            assert dmg_key(41) in state
    print("missing or wrong-size DMG fails: passed")


def check_newer_live_build_is_the_one_verified():
    newer = {"macos/latest.json": latest_value(43), dmg_key(43): b"a newer and much longer dmg"}
    state, result = run_publish("newer build", newer, 42)
    assert result.site_requests == [("GET", LATEST_PATH), ("HEAD", dmg_path(43))]
    assert f"serves {tag_for(43)}." in result.stdout
    assert dmg_key(43) in state
    assert dmg_key(42) not in state

    state, result = run_publish(
        "newer build, site behind",
        newer,
        42,
        latest_response=response(latest_value(42)),
        expect_success=False,
    )
    assert_site_failure("site behind", result, f"not {tag_for(43)} build 43.")
    assert dmg_key(42) in state

    state, result = run_publish(
        "newer build, DMG gone", newer, 42, dmg_response=(404, None), expect_success=False
    )
    assert_site_failure("newer DMG gone", result, f"{dmg_path(43)} answered HTTP 404, not 200.")
    assert dmg_key(42) in state
    print("a newer live build is the one verified: passed")


if __name__ == "__main__":
    check_new_build_deletes_previous_release()
    check_same_build_retries_cleanup()
    check_older_build_never_replaces_latest()
    check_missing_pointer_bootstraps_and_sweeps()
    check_corrupt_pointer_fails_before_upload()
    check_paginated_sweep()
    check_missing_account_fails_before_upload()
    check_published_release_is_verified_on_the_site()
    check_site_without_the_pointer_keeps_old_downloads_until_repaired()
    check_other_statuses_fail_without_long_waits()
    check_stale_or_wrong_pointer_fails()
    check_malformed_pointer_fails()
    check_unreachable_site_fails()
    check_cut_off_response_fails()
    check_default_site_is_the_public_https_address()
    check_missing_or_wrong_size_dmg_fails()
    check_newer_live_build_is_the_one_verified()
