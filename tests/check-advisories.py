from datetime import date, timedelta
import json
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/check-advisories.py"
MODULE = runpy.run_path(str(SCRIPT))
MAC = ["aarch64-apple-darwin", "x86_64-apple-darwin"]
LINUX = ["x86_64-unknown-linux-gnu"]

CARGO_DENY = """\
#!/usr/bin/env python3
import json
from pathlib import Path
import sys

args = sys.argv[1:]
manifest = Path(args[args.index("--manifest-path") + 1])
root = next(p for p in manifest.resolve().parents if (p / "Cargo.lock").exists())
assert Path(args[args.index("--config") + 1]).is_file()
assert "--locked" in args and args[-2:] == ["--allow", "advisory-not-detected"], args
targets = {args[i + 1] for i, arg in enumerate(args) if arg == "--target"}
state = json.loads((root / "Cargo.lock").read_text())


def emit(kind, fields):
    print(json.dumps({"type": kind, "fields": fields}), file=sys.stderr)


if state.get("outage"):
    emit("log", {"level": "ERROR", "message": "failed to fetch advisory database"})
    sys.exit(1)
found = [f for f in state["findings"]
         if (not targets or targets & set(f["targets"]))
         and not (f.get("dev") and "--exclude-dev" in args)]
for f in found:
    fields = {"severity": "error", "code": f.get("code", "vulnerability"), "message": "found",
              "graphs": [{"Krate": {"name": f["crate"], "version": f["version"]}}]}
    if "id" in f:
        fields["advisory"] = {"id": f["id"]}
    emit("diagnostic", fields)
emit("diagnostic", {"severity": "warning", "code": "vulnerability", "message": "only a warning"})
emit("summary", {"advisories": {"errors": len(found) + state.get("hidden", 0)}})
sys.exit(1 if found else state.get("exit", 0))
"""


def finding(crate, version="1.0.0", advisory="RUSTSEC-2026-0001", targets=LINUX, **extra):
    return {"crate": crate, "version": version, "id": advisory, "targets": targets, **extra}


def yanked(crate, version):
    return {"crate": crate, "version": version, "targets": LINUX, "code": "yanked"}


class Repository(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name, "repo")
        self.write("scripts/check-advisories.py", SCRIPT.read_text())
        self.write("crates/meridian-cli/Cargo.toml", "")
        self.write("Cargo.toml", "")
        self.write("about.toml", f"targets = {json.dumps(MAC)}\n")
        self.write("deny.toml", "[advisories]\nignore = []\n")
        self.write(".cargo/audit.toml", "[advisories]\nignore = []\n")
        self.write("CONTRIBUTING.md", "")
        self.deny = Path(directory.name, "cargo-deny")
        self.deny.write_text(CARGO_DENY)
        self.deny.chmod(0o755)
        self.git("init", "-q")
        self.git("config", "user.name", "CI")
        self.git("config", "user.email", "ci@example.invalid")

    def write(self, path, text):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, text=True).strip()

    def commit(self, *findings, **state):
        self.write("Cargo.lock", json.dumps({"findings": findings, **state}))
        self.git("add", "-A")
        self.git("commit", "-qm", "state", "--allow-empty")
        return self.git("rev-parse", "HEAD")

    def check(self, *args, deny=None):
        return subprocess.run(
            [sys.executable, self.root / "scripts/check-advisories.py",
             "--cargo-deny", deny or self.deny, *args],
            cwd="/", capture_output=True, text=True,
        )

    def assertExit(self, code, result):
        self.assertEqual(result.returncode, code, result.stdout + result.stderr)


class Introduced(Repository):
    def after(self, before, *now):
        base = self.commit(*before)
        self.commit(*now)
        return self.check("introduced", "--base", base)

    def test_an_advisory_published_against_existing_dependencies_does_not_block(self):
        result = self.after([finding("zbus")], finding("zbus"))
        self.assertExit(0, result)
        self.assertIn("already present before this change: zbus", result.stdout)

    def test_a_partial_upgrade_that_leaves_the_same_advisory_does_not_block(self):
        self.assertExit(0, self.after([finding("zbus", "5.19.0")], finding("zbus", "5.19.1")))

    def test_an_added_advisory_blocks_on_every_platform_and_for_test_tools(self):
        for added in [finding("a"), finding("a", targets=MAC), finding("a", dev=True)]:
            with self.subTest(added=added):
                result = self.after([], added)
                self.assertExit(1, result)
                self.assertIn("a: vulnerability (RUSTSEC-2026-0001)", result.stderr)

    def test_only_the_added_advisory_is_blamed(self):
        old, new = finding("old"), finding("old", advisory="RUSTSEC-2026-0002")
        result = self.after([old], old, new)
        self.assertExit(1, result)
        self.assertIn("RUSTSEC-2026-0002", result.stderr)
        self.assertNotIn("RUSTSEC-2026-0001", result.stderr)

    def test_moving_to_another_yanked_version_blocks(self):
        self.assertExit(0, self.after([yanked("a", "1.0.0")], yanked("a", "1.0.0")))
        self.assertExit(1, self.after([yanked("a", "1.0.0")], yanked("a", "1.0.1")))

    def test_a_missing_base_blocks_only_when_there_is_something_to_compare(self):
        self.commit()
        for base in ["", "0" * 40, "f" * 40, "--output=x"]:
            self.assertExit(0, self.check("introduced", f"--base={base}"))
        self.commit(finding("a"))
        for base in ["", "0" * 40, "f" * 40, "--output=x"]:
            with self.subTest(base=base):
                result = self.check("introduced", f"--base={base}")
                self.assertExit(2, result)
                self.assertIn("no commit to compare with", result.stderr)

    def test_a_pull_request_is_compared_with_the_branch_it_merges_into(self):
        self.commit()
        self.git("branch", "-M", "main")
        self.git("checkout", "-qb", "topic")
        self.write("notes.md", "topic")
        self.git("add", "-A")
        self.git("commit", "-qm", "topic")
        self.git("checkout", "-q", "main")
        self.commit(finding("already-on-main"))
        self.git("merge", "-q", "--no-ff", "-m", "merge", "topic")
        self.assertExit(0, self.check("introduced", "--base", "HEAD^1"))
        self.assertExit(1, self.check("introduced", "--base", "HEAD^2"))

    def test_an_outage_on_either_side_blocks(self):
        base = self.commit(outage=True)
        self.assertExit(2, self.check("introduced", "--base", base))
        self.commit(finding("a"))
        self.assertExit(2, self.check("introduced", "--base", base))


class Shipped(Repository):
    def test_only_what_ships_blocks_a_release(self):
        for item, code in [
            (finding("linux-only"), 0),
            (finding("test-tool", targets=MAC, dev=True), 0),
            (finding("one-mac", targets=MAC[1:]), 1),
            (finding("everywhere", targets=MAC + LINUX), 1),
        ]:
            with self.subTest(crate=item["crate"]):
                self.commit(item)
                self.assertExit(code, self.check("shipped"))

    def test_a_newly_shipped_platform_is_checked(self):
        self.commit(finding("linux-only"))
        self.write("about.toml", f"targets = {json.dumps(MAC + LINUX)}\n")
        self.assertExit(1, self.check("shipped"))

    def test_an_empty_platform_list_blocks(self):
        self.commit()
        for text in ["", "targets = []\n", "targets = [1]\n", "targets = 'mac'\n", "targets = [\n"]:
            with self.subTest(text=text):
                self.write("about.toml", text)
                self.assertExit(2, self.check("shipped"))

    def test_a_scan_that_did_not_finish_blocks(self):
        for state in [{"outage": True}, {"hidden": 1}, {"exit": 101}]:
            with self.subTest(state=state):
                self.commit(**state)
                self.assertExit(2, self.check("shipped"))
        self.assertExit(2, self.check("shipped", deny=self.root / "missing"))

    def test_an_error_without_a_crate_or_a_readable_line_blocks(self):
        parse = MODULE["parse_report"]
        unnamed = {"type": "diagnostic", "fields": {"severity": "error", "code": "x", "graphs": []}}
        for report in ["", "not json", "[]", json.dumps(unnamed)]:
            with self.subTest(report=report), self.assertRaises(ValueError):
                parse(report)


class Exceptions(Repository):
    def exceptions(self, deny="", audit="", contributing=""):
        self.write("deny.toml", f"[advisories]\nignore = [{deny}]\n")
        self.write(".cargo/audit.toml", f"[advisories]\nignore = [{audit}]\n")
        self.write("CONTRIBUTING.md", contributing)
        return self.check("exceptions")

    def test_a_review_date_holds_through_its_last_day(self):
        self.write("deny.toml", '[advisories]\nignore = [{ id = "RUSTSEC-2026-0001", '
                                'reason = "Review by 2027-03-09." }]\n')
        problems = MODULE["exception_problems"]
        self.assertEqual(problems(self.root, date(2027, 3, 9)), [])
        self.assertEqual(len(problems(self.root, date(2027, 3, 10))), 1)

    def test_undated_and_overdue_exceptions_fail(self):
        soon = date.today() + timedelta(days=30)
        row = "| `RUSTSEC-2026-0001` | x | Review by {}. |\n"
        for expected, given in [
            (0, {}),
            (0, {"audit": '"RUSTSEC-2026-0001"', "contributing": row.format(soon)}),
            (1, {"audit": '"RUSTSEC-2026-0001"'}),
            (1, {"audit": '"RUSTSEC-2026-0001"', "contributing": row.format("2020-01-01")}),
            (1, {"deny": '"RUSTSEC-2026-0001"'}),
            (1, {"deny": '{ id = "RUSTSEC-2026-0001", reason = "Later." }'}),
            (2, {"deny": '{ id = "RUSTSEC-2026-0001", reason = "Review by 2027-13-40." }'}),
        ]:
            with self.subTest(given=given):
                self.assertExit(expected, self.exceptions(**given))


class Agreement(unittest.TestCase):
    def test_every_committed_exception_has_a_review_date(self):
        ignored = MODULE["ignored_advisories"](ROOT)
        self.assertTrue(ignored)
        self.assertEqual([advisory for advisory, dates in ignored.items() if not dates], [])

    def test_the_release_builds_exactly_the_platforms_and_package_that_are_checked(self):
        targets = set(MODULE["shipped_targets"](ROOT))
        triple = re.compile(r"\b(?:aarch64|x86_64|armv7|i686|universal2?)-[a-z0-9_]+-[a-z0-9_-]+\b")
        for path in ["scripts/build-macos-binary.sh", "scripts/package-macos.sh",
                     "scripts/check-binary-size.py", ".github/workflows/ci.yml"]:
            with self.subTest(path=path):
                self.assertEqual(set(triple.findall((ROOT / path).read_text())), targets)
        package = Path(MODULE["SHIPPED_MANIFEST"]).parent.name
        self.assertTrue((ROOT / MODULE["SHIPPED_MANIFEST"]).is_file())
        self.assertIn(f"-p {package} --bin", (ROOT / "scripts/build-macos-binary.sh").read_text())

    def test_a_release_waits_for_the_shipped_check_and_a_change_does_not(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        jobs = dict(re.findall(r"^  ([a-z-]+):\n((?:    .*\n|\n)+)", workflow, re.M))
        self.assertIn("check-advisories.py shipped", jobs["release-advisories"])
        self.assertIn("release-advisories", jobs["publish"].split("\n", 1)[0])
        self.assertIn("needs.release-advisories.result == 'success'", jobs["publish"])
        self.assertNotIn("release-advisories", jobs["rust"])
        self.assertIn("check-advisories.py introduced", jobs["supply-chain"])


if __name__ == "__main__":
    unittest.main()
