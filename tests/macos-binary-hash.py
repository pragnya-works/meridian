import subprocess
import tempfile
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "scripts/macos-binary-hash.py"


def run(root, *args):
    subprocess.run(args, cwd=root, check=True, stdout=subprocess.DEVNULL)


def write(root, name, text):
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


def digest(root):
    return subprocess.check_output(["python3", str(SCRIPT)], cwd=root, text=True).strip()


def check():
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        run(root, "git", "init", "-q")
        write(root, "Cargo.toml", "[workspace]\n")
        write(root, "Cargo.lock", "version = 4\n")
        write(root, "rust-toolchain.toml", 'channel = "1.95.0"\n')
        write(root, "crates/core/Cargo.toml", '[package]\nname = "core"\n')
        write(root, "crates/core/src/lib.rs", "pub fn value() -> u8 { 1 }\n")
        write(root, "crates/core/tests/core.rs", "// a test does not enter the binary\n")
        write(root, "crates/meridian-ui/assets/icon.svg", "<svg />\n")
        write(root, ".github/workflows/ci.yml", "name: ci\n")
        write(root, "scripts/build-macos-binary.sh", "cargo build\n")
        write(root, "scripts/macos-binary-hash.py", "print('hash')\n")
        run(root, "git", "add", ".")

        first = digest(root)
        assert len(first) == 64

        write(root, "crates/core/tests/core.rs", "// another test-only change\n")
        assert digest(root) == first, "test files must not invalidate the binary hash"

        write(root, "crates/core/src/lib.rs", "pub fn value() -> u8 { 2 }\n")
        source = digest(root)
        assert source != first, "source files must invalidate the binary hash"

        write(root, "crates/meridian-ui/assets/icon.svg", "<svg>new</svg>\n")
        assert digest(root) != source, "embedded assets must invalidate the binary hash"

        before_readme = digest(root)
        write(root, "README.md", "documentation\n")
        run(root, "git", "add", "README.md")
        assert digest(root) == before_readme, "unrelated files must not invalidate the binary hash"
        print("macos binary input hash: passed")


if __name__ == "__main__":
    check()
