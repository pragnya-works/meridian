import json
import os
import re
import subprocess
from pathlib import Path


def package_inputs():
    script = Path(__file__).with_name("package-macos.sh")
    raw = subprocess.check_output(["bash", script, "--list-inputs"])
    if not raw.endswith(b"\0") or b"" in raw[:-1].split(b"\0"):
        raise ValueError("missing macOS package inputs")
    return {os.fsdecode(path) for path in raw[:-1].split(b"\0")}


PACKAGE = package_inputs() | {
    "Cargo.toml", "Cargo.lock",
    "scripts/build-macos-binary.sh", "scripts/macos-binary-hash.py",
    "scripts/package-macos.sh", "scripts/release-tools.env",
    "scripts/publish-macos-preview.sh", "scripts/publish-macos-r2.sh",
}
ROUTING = {".github/workflows/ci.yml", "scripts/ci-plan.py"}
MAIN = "refs/heads/main"
RELEASE_TAGS = "v*-preview.*"


def changes_packaging(paths):
    return bool(paths & PACKAGE) or any(
        p.startswith(("scripts/macos-dmg/", "rust-toolchain", ".cargo/"))
        or (p.startswith("crates/") and p.endswith(("/Cargo.toml", "/build.rs")))
        for p in paths
    )


def changes_app(paths):
    return changes_packaging(paths) or any(
        p.startswith("crates/") and not re.match(r"crates/[^/]+/(tests|benches)/", p)
        for p in paths
    )


def plan(paths, event, ref, unreleased=frozenset()):
    manual = event == "workflow_dispatch"
    pr = event == "pull_request"
    full = manual or bool(paths & ROUTING)
    web = full or any(p.startswith("web/") for p in paths)
    core = any(p.startswith("crates/meridian-core/src/") for p in paths)
    release = changes_app(paths)
    package = (pr and (full or changes_packaging(paths) or "tests/macos-dmg.sh" in paths))
    if ref == MAIN and not pr:
        package = manual or release or changes_app(unreleased)
    rust = full or release or package or any(
        not p.startswith(("web/", "docs/", "design/", ".github/readme/"))
        and not p.endswith(".md") for p in paths
    )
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
        if event != "push":
            raise ValueError("invalid PR base commit")
        base = subprocess.check_output(["git", "hash-object", "-t", "tree", "--stdin"],
                                       input=b"").decode().strip()
    return paths_since(base)


def paths_since(base):
    raw = subprocess.check_output(["git", "diff", "--no-renames", "--name-only", "-z",
                                   base, "HEAD", "--"])
    return {os.fsdecode(path) for path in raw.split(b"\0") if path}


def unreleased_paths(event, ref):
    if event != "push" or ref != MAIN:
        return set()
    tags = subprocess.check_output(["git", "tag", "--list", RELEASE_TAGS, "--merged", "HEAD",
                                    "--sort=-version:refname"], text=True).split()
    return paths_since(tags[0]) if tags else set()


if __name__ == "__main__":
    event = os.environ["GITHUB_EVENT_NAME"]
    ref = os.environ["GITHUB_REF"]
    paths = changed_paths(event, json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text()))
    for key, enabled in plan(paths, event, ref, unreleased_paths(event, ref)).items():
        print(f"{key}={json.dumps(enabled)}")
