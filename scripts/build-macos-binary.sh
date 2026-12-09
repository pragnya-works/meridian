#!/bin/bash
set -euo pipefail

if (( $# != 1 )); then
    echo "Usage: $0 <rust-target>" >&2
    exit 2
fi
target=$1
case "$target" in
    aarch64-apple-darwin|x86_64-apple-darwin) ;;
    *) echo "Unsupported macOS target $target." >&2; exit 1 ;;
esac

export MACOSX_DEPLOYMENT_TARGET=13.0
cargo auditable build --release --locked -p meridian-cli --bin meridian --target-dir target --target "$target"
