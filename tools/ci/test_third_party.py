"""Tests for third_party.py, on made-up cargo output.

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
TARGET = "x86_64-unknown-linux-musl"


class Graph:
    """Packages in a temporary folder, the metadata cargo would print for
    them and the lines `cargo tree --prefix none --format {p}` would."""

    def __init__(self, root):
        self.root = pathlib.Path(root)
        self.packages = []
        self.lines = []

    def add(self, name, files=None, source=REGISTRY, built=True, **extra):
        folder = self.root / f"{name}-1.0.0"
        folder.mkdir()
        (folder / "Cargo.toml").write_text("")
        for fname, text in (files or {}).items():
            (folder / fname).write_text(text)
        self.packages.append({
            "id": f"{name} 1.0.0", "name": name, "version": "1.0.0", "source": source,
            "manifest_path": str(folder / "Cargo.toml"),
            "license": "MIT OR Apache-2.0", **extra,
        })
        if built:
            self.lines.append(f"{name} v1.0.0" + (f" ({folder})" if source is None else ""))

    def meta(self):
        return {"packages": self.packages}

    def tree(self):
        # cargo prints a package again, marked (*), each time it recurs.
        return "\n".join(self.lines + [f"{self.lines[-1]} (*)", ""])

    def linked(self):
        return third_party.linked(self.meta(), third_party.built(self.tree()))


class LinkedTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.g = Graph(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def test_only_registry_crates_cargo_tree_lists_are_written(self):
        self.g.add("viy", source=None)
        self.g.add("viy-agent", source=None)
        self.g.add("serde")
        self.g.add("itoa")
        # In the metadata's graph, e.g. turned on by a dev dependency's
        # feature, but not in the binary.
        self.g.add("quinn-proto", built=False)
        self.assertEqual([p["name"] for p in self.g.linked()], ["itoa", "serde"])

    def test_cargo_tree_leaves_out_build_and_dev_dependencies_and_proc_macros(self):
        args = third_party.tree_args(TARGET)
        self.assertEqual(args[args.index("-e") + 1], "normal,no-proc-macro")
        self.assertEqual(args[args.index("--target") + 1], TARGET)
        self.assertEqual(args[args.index("-p") + 1], "viy")
        self.assertIn("--locked", args)

    def test_reads_tree_lines_with_paths_and_repeats(self):
        tree = "viy v0.4.0 (/src/crates/viy)\nserde v1.0.230\nserde v1.0.230 (*)\n\n"
        self.assertEqual(third_party.built(tree), {("viy", "0.4.0"), ("serde", "1.0.230")})

    def test_needs_the_viy_package(self):
        with self.assertRaises(SystemExit):
            third_party.built("other v1.0.0 (/src)\n")

    def test_a_crate_missing_from_the_metadata_stops_it(self):
        self.g.add("viy", source=None)
        self.g.add("itoa")
        with self.assertRaises(SystemExit):
            third_party.linked(self.g.meta(), {("viy", "1.0.0"), ("ghost", "1.0.0")})


class RenderTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.g = Graph(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def test_repeated_texts_are_named_and_missing_files_said(self):
        self.g.add("viy", source=None)
        self.g.add("anyhow", files={"LICENSE-APACHE": APACHE, "LICENSE-MIT": "MIT, dtolnay\n"})
        self.g.add("bytes", files={"LICENSE": APACHE, "NOTICE.md": "notice\n", "src": ""},
                   repository="https://github.com/tokio-rs/bytes")
        self.g.add("vtparse", license="MIT")
        out = third_party.render(self.g.linked())
        self.assertEqual(out.count("Version 2.0, January 2004"), 1)
        self.assertIn("LICENSE: the same text as anyhow 1.0.0 LICENSE-APACHE, above.", out)
        self.assertIn("MIT, dtolnay", out)
        self.assertIn("notice", out)
        self.assertIn("https://github.com/tokio-rs/bytes", out)
        self.assertIn("vtparse 1.0.0 (MIT)\nIt ships no license file.", out)
        self.assertLess(out.index("anyhow 1.0.0"), out.index("bytes 1.0.0"))

    def test_main_reads_saved_metadata_and_tree(self):
        self.g.add("viy", source=None)
        self.g.add("itoa", files={"LICENSE-MIT": "MIT, itoa\n"})
        tmp = pathlib.Path(self.tmp.name)
        (tmp / "meta.json").write_text(json.dumps(self.g.meta()))
        (tmp / "tree.txt").write_text(self.g.tree())
        out = tmp / "THIRD_PARTY_LICENSES"
        saved = ["--metadata", str(tmp / "meta.json"), "--tree", str(tmp / "tree.txt")]
        self.assertEqual(third_party.main([*saved, "--out", str(out)]), 0)
        self.assertIn("MIT, itoa", out.read_text())

    def test_main_wants_both_saved_outputs(self):
        meta = pathlib.Path(self.tmp.name) / "meta.json"
        meta.write_text("{}")
        out = pathlib.Path(self.tmp.name) / "out"
        with self.assertRaises(SystemExit):
            third_party.main(["--metadata", str(meta), "--out", str(out)])


if __name__ == "__main__":
    unittest.main()
