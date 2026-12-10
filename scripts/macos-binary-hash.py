#!/usr/bin/env python3
import hashlib
import subprocess
import sys
from pathlib import Path

INPUTS = [
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    ".cargo/**",
    "crates/*/Cargo.toml",
    "crates/*/build.rs",
    "crates/*/src/**",
    "crates/meridian-ui/assets/**",
    "scripts/build-macos-binary.sh",
    "scripts/release-tools.env",
    "scripts/macos-binary-hash.py",
]


def git(root, *args):
    return subprocess.check_output(["git", *args], cwd=root)


def main():
    root = Path(git(".", "rev-parse", "--show-toplevel").decode().strip())
    raw = git(root, "ls-files", "-z", "--", *INPUTS)
    paths = sorted(set(filter(None, raw.decode().split("\0"))))
    if not paths:
        raise SystemExit("the macOS binary input set is empty")

    digest = hashlib.sha256()
    for name in paths:
        path = root / name
        digest.update(name.encode())
        digest.update(b"\0")
        if path.is_symlink():
            digest.update(b"link\0")
            digest.update(str(path.readlink()).encode())
        else:
            digest.update(b"file\0")
            with path.open("rb") as file:
                for chunk in iter(lambda: file.read(1024 * 1024), b""):
                    digest.update(chunk)
        digest.update(b"\0")
    print(digest.hexdigest())


if __name__ == "__main__":
    sys.exit(main())
