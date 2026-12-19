"""Tests for third_party.py, on a made-up dependency graph.

    python3 -I -m unittest discover -s tools/ci
"""

import json
import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import third_party  # noqa: E402

REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
APACHE = "Apache License\nVersion 2.0, January 2004\n"


class Graph:
    """Packages in a temporary folder and the metadata cargo would print."""

    def __init__(self, root):
        self.root = pathlib.Path(root)
        self.packages, self.nodes = [], []

    def add(self, name, files=None, source=REGISTRY, kind="lib", deps=(), **extra):
        folder = self.root / f"{name}-1.0.0"
        folder.mkdir()
        (folder / "Cargo.toml").write_text("")
        for fname, text in (files or {}).items():
            (folder / fname).write_text(text)
        pid = f"{name} 1.0.0"
        self.packages.append({
            "id": pid, "name": name, "version": "1.0.0", "source": source,
            "manifest_path": str(folder / "Cargo.toml"),
            "targets": [{"kind": [kind]}], "license": "MIT OR Apache-2.0", **extra,
        })
        self.nodes.append({"id": pid, "deps": [
            {"pkg": f"{d} 1.0.0", "dep_kinds": [{"kind": k} for k in kinds]}
            for d, kinds in deps
        ]})

    def meta(self):
        return {"packages": self.packages, "resolve": {"nodes": self.nodes}}


class LinkedTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.g = Graph(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def names(self):
        return [p["name"] for p in third_party.linked(self.g.meta())]

    def test_walks_normal_dependencies_through_workspace_members(self):
        self.g.add("viy", source=None, kind="bin", deps=[("viy-agent", [None])])
        self.g.add("viy-agent", source=None, deps=[("serde", [None])])
        self.g.add("serde", deps=[("itoa", [None])])
        self.g.add("itoa")
        self.assertEqual(self.names(), ["itoa", "serde"])

    def test_leaves_out_build_and_dev_dependencies_and_proc_macros(self):
        self.g.add("viy", source=None, kind="bin", deps=[
            ("cc", ["build"]), ("tempfile", ["dev"]), ("serde_derive", [None]),
            ("log", ["dev", None]),
        ])
        self.g.add("cc")
        self.g.add("tempfile")
        self.g.add("serde_derive", kind="proc-macro", deps=[("quote", [None])])
        self.g.add("quote")
        self.g.add("log")
        self.assertEqual(self.names(), ["log"])

    def test_needs_the_viy_package(self):
        self.g.add("other", source=None)
        with self.assertRaises(SystemExit):
            third_party.linked(self.g.meta())


class RenderTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.g = Graph(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def test_repeated_texts_are_named_and_missing_files_said(self):
        self.g.add("viy", source=None, kind="bin",
                   deps=[("anyhow", [None]), ("bytes", [None]), ("vtparse", [None])])
        self.g.add("anyhow", files={"LICENSE-APACHE": APACHE, "LICENSE-MIT": "MIT, dtolnay\n"})
        self.g.add("bytes", files={"LICENSE": APACHE, "NOTICE.md": "notice\n", "src": ""},
                   repository="https://github.com/tokio-rs/bytes")
        self.g.add("vtparse", license="MIT")
        out = third_party.render(third_party.linked(self.g.meta()))
        self.assertEqual(out.count("Version 2.0, January 2004"), 1)
        self.assertIn("LICENSE: the same text as anyhow 1.0.0 LICENSE-APACHE, above.", out)
        self.assertIn("MIT, dtolnay", out)
        self.assertIn("notice", out)
        self.assertIn("https://github.com/tokio-rs/bytes", out)
        self.assertIn("vtparse 1.0.0 (MIT)\nIt ships no license file.", out)
        self.assertLess(out.index("anyhow 1.0.0"), out.index("bytes 1.0.0"))

    def test_main_reads_saved_metadata(self):
        self.g.add("viy", source=None, kind="bin", deps=[("itoa", [None])])
        self.g.add("itoa", files={"LICENSE-MIT": "MIT, itoa\n"})
        meta = pathlib.Path(self.tmp.name) / "meta.json"
        meta.write_text(json.dumps(self.g.meta()))
        out = pathlib.Path(self.tmp.name) / "THIRD_PARTY_LICENSES"
        self.assertEqual(third_party.main(["--metadata", str(meta), "--out", str(out)]), 0)
        self.assertIn("MIT, itoa", out.read_text())


if __name__ == "__main__":
    unittest.main()
