"""Select CI work from the exact trees being compared by Actions."""
import json
import os
import re
import subprocess
from pathlib import Path

PACKAGE = {
    "Cargo.toml", "Cargo.lock", "LICENSE", "about.toml", "about.hbs",
    "scripts/build-macos-binary.sh", "scripts/macos-binary-hash.py",
    "scripts/package-macos.sh", "scripts/release-tools.env",
    "scripts/publish-macos-preview.sh", "scripts/publish-macos-r2.sh",
}
ROUTING = {".github/workflows/ci.yml", "scripts/ci-plan.py"}


def plan(paths, event, ref):
    manual = event == "workflow_dispatch"
    pr = event == "pull_request"
    full = manual or bool(paths & ROUTING)
    web = full or any(p.startswith("web/") for p in paths)
    core = any(p.startswith("crates/meridian-core/src/") for p in paths)
    packaging = bool(paths & PACKAGE) or any(
        p.startswith(("scripts/macos-dmg/", "rust-toolchain", ".cargo/"))
        or (p.startswith("crates/") and p.endswith(("/Cargo.toml", "/build.rs")))
        for p in paths
    )
    release = packaging or any(
        p.startswith("crates/") and not re.match(r"crates/[^/]+/(tests|benches)/", p)
        for p in paths
    )
    package = (pr and (full or packaging or "tests/macos-dmg.sh" in paths))
    if ref == "refs/heads/main" and not pr:
        package = manual or release
    rust = full or release or any(
        not p.startswith(("web/", "docs/", "design/", ".github/readme/"))
        and not p.endswith(".md") for p in paths
    )
    # Populate the read-only PR cache from trusted pushes when its inputs change.
    warm = event == "push" and (full or core or bool(paths & {"scripts/test-tools.env", "rust-toolchain.toml"}))
    return dict(workspace=rust, web=web, mutants=(pr and core) or warm, package=package,
                publish=event == "push" and package)


def changed_paths(event, payload):
    if event == "workflow_dispatch":
        return set()
    if event == "pull_request":
        base = payload["pull_request"]["base"]["sha"]
    elif event == "push":
        base = payload["before"]
    else:
        raise ValueError("unexpected CI event")
    if not re.fullmatch("[0-9a-f]{40}", base):
        raise ValueError("invalid base commit")
    if base == "0" * 40:
        base = subprocess.check_output(["git", "hash-object", "-t", "tree", "--stdin"],
                                       input=b"").decode().strip()
    # Report both sides of moves. GitHub's path filters can truncate large diffs.
    raw = subprocess.check_output(["git", "diff", "--no-renames", "--name-only", "-z",
                                   base, "HEAD", "--"])
    return {os.fsdecode(path) for path in raw.split(b"\0") if path}


if __name__ == "__main__":
    event = os.environ["GITHUB_EVENT_NAME"]
    paths = changed_paths(event, json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text()))
    for key, enabled in plan(paths, event, os.environ["GITHUB_REF"]).items():
        print(f"{key}={json.dumps(enabled)}")
