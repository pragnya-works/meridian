#!/usr/bin/env python3
"""Pack the o200k_base vocabulary for the app.

The published file is base64 text, 3.6 MB for 1.4 MB of tokens. This writes
each token's length, one byte per rank, then the tokens themselves, deflated.

    python3 scripts/pack-tokenizer.py <o200k_base.tiktoken>

The file is in the tiktoken-rs crate's assets. `tokenizer.rs` reads the result
and its tests compare it with that crate.
"""

from __future__ import annotations

import base64
import hashlib
import sys
import zlib
from pathlib import Path

SHA256 = "446a9538cb6c348e3516120d7c08b09f57c36495e2acfffe59a5bf8b0cfb1a2d"
OUTPUT = Path(__file__).resolve().parent.parent / "crates/meridian-ui/assets/tokenizer/o200k_base.bin"


def main() -> int:
    if len(sys.argv) != 2:
        print(f"Usage: {sys.argv[0]} <o200k_base.tiktoken>", file=sys.stderr)
        return 2
    published = Path(sys.argv[1]).read_bytes()
    if hashlib.sha256(published).hexdigest() != SHA256:
        print("pack-tokenizer: not the published o200k_base vocabulary", file=sys.stderr)
        return 1
    tokens = []
    for rank, line in enumerate(published.splitlines()):
        token, listed = line.split()
        if int(listed) != rank:
            print(f"pack-tokenizer: rank {listed.decode()} is out of order", file=sys.stderr)
            return 1
        tokens.append(base64.b64decode(token, validate=True))
    # `bytes` refuses a length over 255.
    packed = zlib.compress(bytes(map(len, tokens)) + b"".join(tokens), 9)
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_bytes(packed)
    print(f"{len(tokens)} tokens, {len(packed)} bytes")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
