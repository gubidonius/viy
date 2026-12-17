"""Tests for ai_attribution.py, on throwaway repositories.

    python3 -I -m unittest discover -s tools/ci
"""

import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import ai_attribution  # noqa: E402


class Repo:
    """A scratch repository with a commit on main, isolated from the
    caller's git environment (a hook's index, the user's config)."""

    def __init__(self, path):
        self.path = pathlib.Path(path)
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        self.env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        self.git("init", "-q", "-b", "main")
        self.commit("base")
        self.git("checkout", "-q", "-b", "change")

    def git(self, *args, name="Ada", email="ada@example.invalid"):
        subprocess.run(
            ["git", "-c", f"user.name={name}", "-c", f"user.email={email}",
             "-c", "commit.gpgsign=false", *args],
            cwd=self.path, env=self.env, check=True, capture_output=True,
        )

    def commit(self, message, **who):
        self.git("commit", "-q", "--allow-empty", "-m", message, **who)

    def findings(self):
        return ai_attribution.findings("main..change", cwd=self.path, env=self.env)


class AiAttribution(unittest.TestCase):
    def repo(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        return Repo(tmp.name)

    def test_people_and_their_co_authors_pass(self):
        r = self.repo()
        r.commit("Fix the footer\n\nCo-authored-by: Grace <grace@example.invalid>")
        r.commit("Explain how the AI model is reached")
        self.assertEqual(r.findings(), [])

    def test_a_codex_co_author_fails(self):
        r = self.repo()
        r.commit("Fix the footer\n\nCo-authored-by: Codex <noreply@openai.com>")
        found = r.findings()
        self.assertEqual(len(found), 1)
        self.assertIn("co-author trailer for an AI tool: Codex <noreply@openai.com>", found[0])

    def test_other_tools_co_authors_fail(self):
        r = self.repo()
        for trailer in ["Claude <noreply@anthropic.com>", "Copilot <x@github.com>",
                        "cursoragent <cursoragent@cursor.com>", "x[bot] <x@users.noreply>"]:
            r.commit(f"Change\n\nco-authored-by: {trailer}")
        self.assertEqual(len(r.findings()), 4)

    def test_a_generated_with_line_fails(self):
        r = self.repo()
        r.commit("Change\n\nGenerated with [Codex](https://openai.com/codex/).")
        self.assertEqual(len(r.findings()), 1)

    def test_an_ai_author_or_committer_fails(self):
        r = self.repo()
        r.commit("Change", name="Codex", email="noreply@openai.com")
        found = r.findings()
        self.assertTrue(any("authored by an AI tool" in f for f in found), found)
        self.assertTrue(any("committed by an AI tool" in f for f in found), found)

    def test_only_the_range_is_read(self):
        r = self.repo()
        r.git("checkout", "-q", "main")
        r.commit("Old\n\nCo-authored-by: Codex <noreply@openai.com>")
        r.git("checkout", "-q", "-b", "later")
        r.commit("New")
        self.assertEqual(
            ai_attribution.findings("main..later", cwd=r.path, env=r.env), [])

    def test_the_cli_exits_1_on_a_finding(self):
        r = self.repo()
        r.commit("Change\n\nCo-authored-by: Codex <noreply@openai.com>")
        script = pathlib.Path(ai_attribution.__file__)
        run = subprocess.run([sys.executable, "-I", str(script), "main..change"],
                             cwd=r.path, env=r.env, capture_output=True, text=True)
        self.assertEqual(run.returncode, 1)
        self.assertIn("Codex", run.stdout)


if __name__ == "__main__":
    unittest.main()
