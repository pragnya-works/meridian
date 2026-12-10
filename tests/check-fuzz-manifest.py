"""Keep the update-manifest fuzz target runnable by cargo-fuzz."""

from pathlib import Path
import tomllib

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "fuzz/Cargo.toml"

manifest = tomllib.loads(MANIFEST.read_text())
assert manifest["package"]["metadata"]["cargo-fuzz"] is True
bins = manifest.get("bin", [])
assert bins, "the fuzz manifest has no targets"
for target in bins:
    path = ROOT / "fuzz" / target["path"]
    assert path.is_file(), f"missing fuzz target {path}"
print(f"fuzz manifest: {len(bins)} target(s) runnable")
