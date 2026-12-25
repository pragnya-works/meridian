import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/ci-plan.py"
plan = runpy.run_path(SCRIPT)["plan"]
MAIN = "refs/heads/main"
PR = "refs/pull/7/merge"


class Routing(unittest.TestCase):
    def test_routes(self):
        for path, expected in [
            ("README.md", set()),
            ("web/tests/download.spec.ts", {"web"}),
            ("crates/meridian-ui/src/theme.rs", {"workspace"}),
            ("crates/meridian-core/src/domain.rs", {"workspace", "mutants"}),
            ("crates/meridian-core/tests/git.rs", {"workspace"}),
            ("scripts/prune-ci-caches.py", {"workspace"}),
            ("scripts/macos-dmg/layout.py", {"workspace", "package"}),
            ("tests/macos-dmg.sh", {"workspace", "package"}),
            ("Cargo.lock", {"workspace", "package"}),
            (".github/workflows/ci.yml", {"workspace", "package", "web"}),
        ]:
            with self.subTest(path=path):
                result = plan({path}, "pull_request", PR)
                self.assertEqual({key for key, enabled in result.items() if enabled}, expected)

    def test_bundled_inputs_require_pr_packaging(self):
        for asset in ["app-icon.png", "phosphor/LICENSE", "lucide/LICENSE", "fonts/OFL.txt", "fonts/NotoSansBengali-OFL.txt"]:
            with self.subTest(asset=asset):
                path = f"crates/meridian-ui/assets/{asset}"
                self.assertTrue(plan({path}, "pull_request", PR)["package"])
                self.assertTrue(plan({path}, "push", MAIN)["publish"])
        self.assertFalse(plan({"crates/meridian-ui/assets/fonts/Geist-Regular.ttf"},
                              "pull_request", PR)["package"])

    def test_packager_and_router_agree_on_missing_and_empty_inputs(self):
        with tempfile.TemporaryDirectory() as tmp:
            script = Path(tmp, "scripts/package-macos.sh")
            script.parent.mkdir()
            shutil.copy(ROOT / "scripts/package-macos.sh", script)
            command = ["bash", str(script)]
            declared = subprocess.check_output([*command, "--list-inputs"])
            paths = declared.decode().rstrip("\0").split("\0")
            for path in paths:
                target = Path(tmp, path)
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(b"x")
            subprocess.run([*command, "--check-inputs"], check=True)
            for path in paths:
                with self.subTest(path=path):
                    self.assertTrue(plan({path}, "pull_request", PR)["package"])
                    target = Path(tmp, path)
                    target.unlink()
                    self.assertEqual(subprocess.check_output([*command, "--list-inputs"]), declared)
                    for missing in (True, False):
                        if not missing:
                            target.touch()
                        result = subprocess.run([*command, "--check-inputs"], capture_output=True)
                        self.assertEqual(result.returncode, 1)
                        self.assertIn(path.encode(), result.stderr)
                    target.write_bytes(b"x")

    def test_release_boundary(self):
        for path in ["LICENSE", "about.hbs", "Cargo.toml", "Cargo.lock", ".cargo/config.toml",
                     "scripts/publish-macos-r2.sh", "crates/meridian-ui/assets/fonts/OFL.txt",
                     "crates/meridian-ui/src/theme.rs", "crates/meridian-cli/build.rs"]:
            result = plan({path}, "push", MAIN)
            self.assertTrue(result["package"] and result["publish"] and result["workspace"], path)
        for path in ["tests/macos-dmg.sh", "web/index.html", "coverage-baseline.json",
                     "crates/meridian-server/tests/git.rs", ".github/workflows/ci.yml"]:
            self.assertFalse(plan({path}, "push", MAIN)["publish"], path)
        self.assertTrue(plan(set(), "workflow_dispatch", MAIN)["package"])
        self.assertFalse(plan(set(), "workflow_dispatch", MAIN)["publish"])
        self.assertFalse(plan({"Cargo.lock"}, "push", "refs/heads/topic")["publish"])

    def test_unreleased_app_changes_ship_with_the_next_push(self):
        app = {"crates/meridian-ui/src/theme.rs"}
        for unreleased in [app, {"Cargo.lock"}]:
            result = plan({"README.md"}, "push", MAIN, unreleased)
            self.assertTrue(result["package"] and result["publish"] and result["workspace"])
        for unreleased in [set(), {"web/index.html", "crates/meridian-server/tests/git.rs"}]:
            self.assertFalse(plan({"README.md"}, "push", MAIN, unreleased)["package"])
        for event, ref in [("pull_request", PR), ("push", "refs/heads/topic")]:
            self.assertFalse(plan({"README.md"}, event, ref, app)["package"])

    def test_the_last_published_tag_bounds_what_is_unreleased(self):
        with tempfile.TemporaryDirectory() as tmp:
            def git(*args):
                return subprocess.check_output(["git", *args], cwd=tmp, text=True).strip()

            def commit(path):
                file = Path(tmp, path)
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_text(path)
                git("add", "-A")
                git("commit", "-qm", path)
                return git("rev-parse", "HEAD")

            def publishes(before):
                event = Path(tmp, "event.json")
                event.write_text(json.dumps({"before": before}))
                result = subprocess.run([sys.executable, SCRIPT], cwd=tmp, capture_output=True, text=True,
                                        env=dict(os.environ, GITHUB_EVENT_NAME="push",
                                                 GITHUB_EVENT_PATH=str(event), GITHUB_REF=MAIN))
                self.assertEqual(result.returncode, 0, result.stderr)
                return "publish=true" in result.stdout.splitlines()

            git("init", "-q")
            git("config", "user.name", "CI")
            git("config", "user.email", "ci@example.invalid")
            commit("crates/meridian-ui/src/first.rs")
            git("tag", "v0.1.0-preview.9")
            commit("crates/meridian-ui/src/second.rs")
            git("tag", "v0.1.0-preview.10")
            shipped = git("rev-parse", "HEAD")
            notes = commit("notes.md")
            self.assertFalse(publishes(shipped), "the newest tag is chosen by number, not by text")
            lost = commit("crates/meridian-ui/src/lost.rs")
            later = commit("later.md")
            self.assertTrue(publishes(lost), "an unpublished app change ships with a later push")
            git("tag", "v0.1.0-preview.11", later)
            self.assertFalse(publishes(lost))
            git("tag", "-d", "v0.1.0-preview.9", "v0.1.0-preview.10", "v0.1.0-preview.11")
            self.assertFalse(publishes(lost), "without a release only the push counts")

    def test_git_diff(self):
        with tempfile.TemporaryDirectory() as tmp:
            def git(*args):
                return subprocess.check_output(["git", *args], cwd=tmp, text=True).strip()

            def run(event, payload):
                file = Path(tmp, "event.json")
                file.write_text(json.dumps(payload))
                return subprocess.run([sys.executable, SCRIPT], cwd=tmp, capture_output=True, text=True,
                                      env=dict(os.environ, GITHUB_EVENT_NAME=event,
                                               GITHUB_EVENT_PATH=str(file), GITHUB_REF=PR))

            git("init", "-q")
            git("config", "user.name", "CI")
            git("config", "user.email", "ci@example.invalid")
            source = Path(tmp, "crates/meridian-core/src/file.rs")
            source.parent.mkdir(parents=True)
            source.write_text("hello")
            git("add", ".")
            git("commit", "-qm", "base")
            base = git("rev-parse", "HEAD")
            Path(tmp, "web").mkdir()
            source.rename(Path(tmp, "web/line\nbreak"))
            for n in range(301):
                Path(tmp, f"{n}.md").touch()
            git("add", "-A")
            git("commit", "-qm", "move")
            result = run("pull_request", {"pull_request": {"base": {"sha": base}}})
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(set(result.stdout.splitlines()), {
                "workspace=true", "mutants=true", "web=true", "package=false", "publish=false"})
            invalid = run("pull_request", {"pull_request": {"base": {"sha": "0" * 40}}})
            self.assertNotEqual(invalid.returncode, 0)
            self.assertEqual(invalid.stdout, "")
            for before in ["--stat", "f" * 40]:
                failed = run("push", {"before": before})
                self.assertNotEqual(failed.returncode, 0)
                self.assertEqual(failed.stdout, "")

    def test_required_check(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        query = workflow.split("jq -e '", 1)[1].split("' <<<", 1)[0]
        for files in [set(), {"web/index.html"}, {"crates/meridian-core/src/git.rs", "Cargo.lock"}]:
            outputs = {k: json.dumps(v) for k, v in plan(files, "pull_request", PR).items()}
            results = {"changes": {"result": "success", "outputs": outputs}}
            for name, key in [("workspace", "workspace"), ("quality", "workspace"),
                              ("supply-chain", "workspace"), ("core-mutants", "mutants"),
                              ("web", "web"), ("macos-package", "package")]:
                results[name] = {"result": "success" if outputs[key] == "true" else "skipped"}

            def accepted(data):
                return subprocess.run(["jq", "-e", query], input=json.dumps(data), text=True,
                                      capture_output=True).returncode == 0

            self.assertTrue(accepted(results))
            for job, info in results.items():
                for outcome in {"failure", "cancelled", "skipped", "success"} - {info["result"]}:
                    self.assertFalse(accepted({**results, job: {**info, "result": outcome}}), job)
            del outputs["workspace"]
            self.assertFalse(accepted(results))


if __name__ == "__main__":
    unittest.main()
