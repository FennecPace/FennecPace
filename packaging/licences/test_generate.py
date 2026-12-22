"""Tests of generate.py on a tiny fixture; no cargo needed.

    python3 -m unittest discover -s packaging/licences
"""

import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import generate as g  # noqa: E402

ALLOWED = ["MIT", "Apache-2.0", "BSD-3-Clause", "ISC", "Unicode-3.0", "GPL-3.0-only"]

MIT = """MIT License

Copyright (c) 2020 Someone

Permission is hereby granted, free of charge, to any person obtaining a copy of this software
and associated documentation files (the "Software"), to deal in the Software without
restriction. The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.
"""
APACHE = """                                 Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/
"""


class Expressions(unittest.TestCase):
    def test_a_dual_licence_takes_the_first_allowed(self):
        self.assertEqual(g.choose("MIT OR Apache-2.0", ALLOWED), ["MIT"])
        self.assertEqual(g.choose("Apache-2.0 OR MIT", ALLOWED), ["MIT"])

    def test_the_old_slash_means_or(self):
        self.assertEqual(g.choose("Apache-2.0/MIT", ALLOWED), ["MIT"])
        self.assertEqual(g.normalise("MIT/Apache-2.0"), "MIT OR Apache-2.0")

    def test_and_keeps_every_part_and_picks_inside_brackets(self):
        self.assertEqual(g.choose("(MIT OR Apache-2.0) AND Unicode-3.0", ALLOWED), ["MIT", "Unicode-3.0"])
        self.assertEqual(g.choose("Apache-2.0 AND ISC", ALLOWED), ["Apache-2.0", "ISC"])

    def test_an_unknown_alternative_is_skipped_when_another_is_allowed(self):
        self.assertEqual(g.choose("Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT", ALLOWED), ["MIT"])

    def test_the_toolkit_offer_is_taken_as_gpl(self):
        expr = "GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0"
        self.assertEqual(g.choose(expr, ALLOWED), ["GPL-3.0-only"])

    def test_an_unknown_licence_fails_and_names_it(self):
        with self.assertRaisesRegex(g.LicenceError, "GPL-2.0-only"):
            g.choose("GPL-2.0-only", ALLOWED)
        with self.assertRaisesRegex(g.LicenceError, "SSPL-1.0"):
            g.choose("MIT AND SSPL-1.0", ALLOWED)

    def test_malformed_and_empty_expressions_fail(self):
        for expr in ["", "MIT OR", "(MIT", "MIT)", "AND MIT", "MIT WITH"]:
            with self.subTest(expr=expr), self.assertRaises(g.LicenceError):
                g.choose(expr, ALLOWED)


class Texts(unittest.TestCase):
    def test_classifies_by_content_and_by_licenses_folder(self):
        self.assertEqual(g.classify("LICENSE-MIT", MIT), {"MIT"})
        self.assertEqual(g.classify("LICENSE-APACHE", APACHE), {"Apache-2.0"})
        self.assertEqual(g.classify("LICENSES/GPL-3.0-only.txt", "anything"), {"GPL-3.0-only"})
        self.assertEqual(g.classify("COPYING", "See the other files."), set())

    def test_comment_marks_do_not_hide_a_licence(self):
        isc = "\n".join("// " + line for line in [
            "Permission to use, copy, modify, and/or distribute this software for any",
            "purpose with or without fee is hereby granted, provided that the above",
            "copyright notice and this permission notice appear in all copies.",
        ])
        self.assertEqual(g.classify("LICENSE.txt", isc), {"ISC"})


def crate(root: Path, name: str, version: str, licence, files: dict, licence_file=None) -> dict:
    folder = root / f"{name}-{version}"
    folder.mkdir()
    (folder / "Cargo.toml").write_text("[package]\n")
    for file_name, text in files.items():
        (folder / file_name).write_text(text)
    return {
        "id": f"{name} {version}", "name": name, "version": version, "license": licence,
        "license_file": licence_file, "repository": f"https://example.org/{name}",
        "manifest_path": str(folder / "Cargo.toml"), "source": "registry", "authors": ["A. Author"],
    }


class Fixture(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = Path(self.dir.name)

    def tearDown(self):
        self.dir.cleanup()

    def run_crates(self, packages, sets, members=()):
        metadata = {"packages": packages, "workspace_members": list(members)}
        return g.crates(metadata, sets, ALLOWED, {})

    def test_dual_licence_keeps_only_the_text_we_use(self):
        dual = crate(self.root, "dual", "1.0.0", "MIT OR Apache-2.0",
                     {"LICENSE-MIT": MIT, "LICENSE-APACHE": APACHE, "NOTICE": "Notice of dual."})
        (part,) = self.run_crates([dual], {"L": {("dual", "1.0.0")}, "A": {("dual", "1.0.0")}})
        self.assertEqual(part.used, ["MIT"])
        self.assertEqual(part.platforms, "LA")
        self.assertEqual([f for f, _ in part.files], ["LICENSE-MIT", "NOTICE"])
        self.assertEqual(part.missing, [])

    def test_a_crate_without_files_falls_back_with_its_authors(self):
        bare = crate(self.root, "bare", "0.1.0", "MIT", {})
        mit = crate(self.root, "other", "2.0.0", "MIT", {"LICENSE": MIT})
        parts = self.run_crates([bare, mit], {"W": {("bare", "0.1.0"), ("other", "2.0.0")}})
        self.assertEqual(parts[0].missing, ["MIT"])
        text = g.full_text(parts, ALLOWED, "Voice notice.")
        self.assertIn("bare 0.1.0: MIT as for other 2.0.0 (LICENSE)", text)
        self.assertIn("authors: A. Author", text)

    def test_identical_texts_are_written_once(self):
        a = crate(self.root, "a", "1.0.0", "MIT", {"LICENSE": MIT})
        b = crate(self.root, "b", "1.0.0", "MIT", {"LICENSE": MIT.replace("\n", "\r\n")})
        parts = self.run_crates([a, b], {"L": {("a", "1.0.0"), ("b", "1.0.0")}})
        text = g.full_text(parts, ALLOWED, "Voice notice.")
        self.assertEqual(text.count("Copyright (c) 2020 Someone"), 1)
        self.assertIn("MIT: a 1.0.0 (LICENSE), b 1.0.0 (LICENSE)", text)

    def test_an_unknown_licence_fails(self):
        bad = crate(self.root, "bad", "1.0.0", "SSPL-1.0", {})
        with self.assertRaisesRegex(g.LicenceError, "bad 1.0.0: no allowed choice"):
            self.run_crates([bad], {"L": {("bad", "1.0.0")}})

    def test_a_missing_licence_field_fails(self):
        none = crate(self.root, "none", "1.0.0", None, {})
        filed = crate(self.root, "filed", "1.0.0", None, {"LICENSE": MIT}, licence_file="LICENSE")
        with self.assertRaises(g.LicenceError) as caught:
            self.run_crates([none, filed], {"L": {("none", "1.0.0"), ("filed", "1.0.0")}})
        message = str(caught.exception)
        self.assertIn("none 1.0.0: no licence expression", message)
        self.assertIn("filed 1.0.0: no licence expression in Cargo.toml (it names a licence file instead)", message)

    def test_an_override_supplies_a_missing_expression(self):
        filed = crate(self.root, "filed", "1.0.0", None, {"LICENSE": MIT}, licence_file="LICENSE")
        metadata = {"packages": [filed], "workspace_members": []}
        (part,) = g.crates(metadata, {"L": {("filed", "1.0.0")}}, ALLOWED, {("filed", "1.0.0"): "MIT"})
        self.assertEqual(part.used, ["MIT"])

    def test_workspace_crates_are_left_out(self):
        ours = crate(self.root, "ours", "0.1.0", "GPL-3.0-or-later", {})
        ours["source"] = None
        sets = {"L": {("ours", "0.1.0")}}
        self.assertEqual(self.run_crates([ours], sets, members=[ours["id"]]), [])

    def test_a_carried_copy_of_a_library_is_listed(self):
        copy = crate(self.root, "carried", "1.0.0", "MIT", {"LICENSE": MIT})
        copy["source"] = None
        parts = self.run_crates([copy], {"A": {("carried", "1.0.0")}})
        self.assertEqual([(p.name, p.used) for p in parts], [("carried", ["MIT"])])

    def test_the_list_is_sorted_by_name_then_version(self):
        parts = [
            g.Part("zeta", "1.0.0", "L", "MIT", ["MIT"], "crate", "u"),
            g.Part("Alpha", "1.10.0", "L", "MIT", ["MIT"], "crate", "u"),
            g.Part("alpha", "1.9.0", "L", "MIT", ["MIT"], "crate", "u"),
        ]
        rows = [line.split("\t")[:2] for line in g.libraries_tsv(parts).splitlines() if not line.startswith("#")]
        self.assertEqual(rows, [["alpha", "1.9.0"], ["Alpha", "1.10.0"], ["zeta", "1.0.0"]])


class Pins(unittest.TestCase):
    def test_a_version_that_stands_in_two_files_is_checked_in_both(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            table = root / "components.tsv"
            table.write_text("Runtime\t1.2\tLWA\tMIT\tbundled\thttps://example.invalid\t-\t"
                             "a.sh|v=1.2 ; b.kts|val v = 1.2\t-\n", encoding="utf-8")
            (root / "a.sh").write_text("v=1.2\n", encoding="utf-8")
            with mock.patch.object(g, "ROOT", root):
                (root / "b.kts").write_text("val v = 1.2\n", encoding="utf-8")
                self.assertEqual([p.name for p in g.components(table, ALLOWED, set())], ["Runtime"])
                (root / "b.kts").write_text("val v = 1.3\n", encoding="utf-8")
                with self.assertRaisesRegex(g.LicenceError, "not found in b.kts"):
                    g.components(table, ALLOWED, set())


class Gradle(unittest.TestCase):
    def test_resolved_versions_without_constraints_or_boms(self):
        deps = """releaseRuntimeClasspath
+--- androidx.core:core:1.17.0
|    +--- androidx.annotation:annotation:1.1.0 -> 1.8.1 (*)
|    +--- org.jetbrains.kotlin:kotlin-stdlib -> 2.2.10 (*)
|    +--- org.jetbrains.kotlinx:kotlinx-coroutines-bom:1.8.1
|    \\--- androidx.lifecycle:lifecycle-runtime:2.6.2 (c)
"""
        self.assertEqual(g.gradle_coordinates(deps), {
            "androidx.core:core:1.17.0", "androidx.annotation:annotation:1.8.1",
            "org.jetbrains.kotlin:kotlin-stdlib:2.2.10",
        })


if __name__ == "__main__":
    unittest.main()
