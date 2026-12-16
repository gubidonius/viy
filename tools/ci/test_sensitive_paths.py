"""Tests for sensitive_paths.py, on throwaway repositories.

    python3 -I -m unittest discover -s tools/ci
"""

import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import sensitive_paths  # noqa: E402

LOCK = """version = 4

[[package]]
name = "viy-demo"
version = "0.1.0"

[[package]]
name = "serde"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"""


class Repo:
    """A scratch repository with a commit on main, isolated from the
    caller's git environment (a hook's index, the user's config)."""

    def __init__(self, path):
        self.path = pathlib.Path(path)
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        self.env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        self.git("init", "-q", "-b", "main")
        self.write("Cargo.lock", LOCK)
        self.write("Cargo.toml", '[workspace]\nmembers = ["crates/demo"]\n')
        self.write("crates/demo/Cargo.toml", '[package]\nname = "viy-demo"\n')
        self.write("crates/demo/src/lib.rs", "pub fn demo() {}\n")
        self.commit("base")
        self.git("checkout", "-q", "-b", "change")

    def git(self, *args):
        subprocess.run(
            ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid",
             "-c", "commit.gpgsign=false", *args],
            cwd=self.path, env=self.env, check=True, capture_output=True,
        )

    def write(self, rel, text):
        path = self.path / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def commit(self, message):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)

    def findings(self):
        return sensitive_paths.findings("main", "change", cwd=self.path, env=self.env)


class SensitivePaths(unittest.TestCase):
    def repo(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        return Repo(tmp.name)

    def test_ordinary_code_needs_no_special_reading(self):
        r = self.repo()
        r.write("crates/demo/src/lib.rs", "pub fn demo() -> u8 { 1 }\n")
        r.write("crates/demo/src/more.rs", "pub fn more() {}\n")
        r.commit("code")
        self.assertEqual(r.findings(), [])

    def test_a_touched_cargo_config_is_found(self):
        r = self.repo()
        r.write(".cargo/config.toml", '[build]\nrustc-wrapper = "x"\n')
        r.commit("config")
        self.assertEqual(len(r.findings()), 1)
        self.assertTrue(r.findings()[0].startswith(".cargo/config.toml: "))

    def test_build_code_and_agent_files_are_found_anywhere(self):
        r = self.repo()
        for path in ["crates/demo/build.rs", "crates/demo/AGENTS.md", "CLAUDE.md",
                     "crates/demo/.claude/settings.json", ".github/workflows/x.yml",
                     "rust-toolchain.toml", "tools/fakellm.py", "tests/fixtures/x.json",
                     "tests/scenarios/x.json", ".gitleaks.toml", ".gitmodules"]:
            r.write(path, "x\n")
        r.commit("many")
        self.assertEqual(len(r.findings()), 11, r.findings())

    def test_a_deleted_or_renamed_sensitive_file_is_found(self):
        r = self.repo()
        r.git("checkout", "-q", "main")
        r.write("tests/fixtures/x.json", "{}\n")
        r.commit("fixture")
        r.git("checkout", "-q", "-B", "change")
        r.git("mv", "tests/fixtures/x.json", "tests/y.json")
        r.commit("move")
        self.assertEqual([f.split(":")[0] for f in r.findings()], ["tests/fixtures/x.json"])

    def test_a_manifest_that_adds_compile_time_code_is_found(self):
        r = self.repo()
        r.write("crates/demo/Cargo.toml",
                '[package]\nname = "viy-demo"\nbuild = "gen.rs"\n\n[lib]\nproc-macro = true\n'
                '\n[patch.crates-io]\nserde = { path = "x" }\n')
        r.commit("manifest")
        self.assertEqual(len(r.findings()), 3, r.findings())

    def test_new_dependencies_and_other_sources_are_found(self):
        r = self.repo()
        r.write("Cargo.lock", LOCK + """
[[package]]
name = "left-pad"
version = "0.1.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "helper"
version = "0.2.0"
source = "git+https://example.invalid/helper#0123456789abcdef"

[[package]]
name = "viy-other"
version = "0.1.0"
""")
        r.commit("deps")
        self.assertEqual(r.findings(), [
            "Cargo.lock: a new dependency, left-pad 0.1.0",
            "Cargo.lock: helper 0.2.0 comes from git+https://example.invalid/helper"
            "#0123456789abcdef, not crates.io",
        ])

    def test_a_version_bump_is_not_a_new_dependency(self):
        r = self.repo()
        r.write("Cargo.lock", LOCK.replace('"1.0.0"', '"1.0.1"'))
        r.commit("bump")
        self.assertEqual(r.findings(), [])

    def test_the_cli_exits_1_on_a_finding(self):
        r = self.repo()
        r.write(".cargo/config.toml", "x\n")
        r.commit("config")
        script = pathlib.Path(sensitive_paths.__file__)
        run = subprocess.run([sys.executable, "-I", str(script), "main...change"],
                             cwd=r.path, env=r.env, capture_output=True, text=True)
        self.assertEqual(run.returncode, 1)
        self.assertIn(".cargo/config.toml", run.stdout)


if __name__ == "__main__":
    unittest.main()
