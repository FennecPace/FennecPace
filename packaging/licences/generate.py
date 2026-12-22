#!/usr/bin/env python3
"""The third-party software in FennecPace and its licences, generated from Cargo.lock.

    python3 packaging/licences/generate.py            write libraries.tsv and THIRD-PARTY-LICENSES.txt
    python3 packaging/licences/generate.py check      fail when either is out of date
    python3 packaging/licences/generate.py check-gradle DEPS
                                                     fail when the "gradle" rows of components.tsv
                                                     differ from Gradle's resolved runtime classpath
                                                     (DEPS: output of `gradlew :app:dependencies
                                                     --configuration releaseRuntimeClasspath`)

Which crates are in the programs we ship: `cargo tree` per platform, with the packages and
features the release builds use (see PLATFORMS), following normal dependencies only
(`-e normal,no-proc-macro`): dev-dependencies (tests), build-dependencies (build scripts, the
UI compiler) and procedural macros run on the build machine and are not linked into a
program. `cargo tree` resolves features as `cargo build` does without dev-dependencies, so a
feature that only a test turns on does not pull a crate in. Our own workspace crates are left
out (they are FennecPace).

For each crate: the licence expression from its Cargo.toml (`license`), the licence we use
when it offers a choice (the first of allowed.txt the expression allows; nothing outside
allowed.txt is accepted), the repository URL, and the licence files the package carries
(LICENSE*, COPYING*, NOTICE*, COPYRIGHT*, UNLICENSE*, and LICENSES/*): the files of the
licence we use, every NOTICE file, and any file that names no known licence (pointers,
combined notices). Identical texts are written once, with the crates they belong to.

The parts that do not come through Cargo are in components.tsv; a few crates whose Cargo.toml
does not hold a usable expression can be given one in overrides.tsv, with a reason.

Both outputs are committed: packages copy THIRD-PARTY-LICENSES.txt as it is, so a package is
the same whatever the build machine has in its Cargo registry, and the app embeds
libraries.tsv. CI runs `check`. Standard library only; needs `cargo` and the crates' sources
in the Cargo registry (`cargo metadata` downloads them).
"""

from __future__ import annotations

import argparse
import difflib
import json
import os
import re
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
LIBRARIES = HERE / "libraries.tsv"
FULL_TEXT = HERE / "THIRD-PARTY-LICENSES.txt"

DESKTOP = ["-p", "fennecpace", "-p", "fennecpace-scan", "-p", "fennecpace-devtool", "--features", "fennecpace/voice"]
# (letter, target, packages and features): as the release builds in .github/workflows/ci.yml
# (desktop: one `cargo build --release` of the three programs with the voice; Android:
# `cargo ndk build --release -p fennecpace-android` in android/app/build.gradle.kts).
PLATFORMS = [
    ("L", "x86_64-unknown-linux-gnu", DESKTOP),
    ("W", "x86_64-pc-windows-msvc", DESKTOP),
    ("A", "aarch64-linux-android", ["-p", "fennecpace-android"]),
]
PLATFORM_NAMES = {"L": "Linux", "W": "Windows", "A": "Android"}

LICENCE_FILE = re.compile(r"^(licen[cs]e|copying|notice|copyright|unlicense)", re.IGNORECASE)


class LicenceError(Exception):
    """A dependency whose licence is missing, unknown or not allowed."""


# ------------------------------------------------------------------ SPDX expressions


def _tokens(expr: str) -> list[str]:
    # Old Cargo manifests write "MIT/Apache-2.0" for "MIT OR Apache-2.0".
    expr = expr.replace("/", " OR ")
    return re.findall(r"\(|\)|[^\s()]+", expr)


def parse(expr: str) -> list[frozenset[str]]:
    """The expression as a list of alternatives, each the set of licences that apply together
    ("A AND (B OR C)" gives [{A, B}, {A, C}]). "X WITH Y" is one licence."""
    toks = _tokens(expr)
    pos = 0

    def peek() -> str | None:
        return toks[pos] if pos < len(toks) else None

    def take() -> str:
        nonlocal pos
        if pos >= len(toks):
            raise LicenceError(f"incomplete licence expression: {expr!r}")
        pos += 1
        return toks[pos - 1]

    def atom() -> list[frozenset[str]]:
        t = take()
        if t == "(":
            inner = either()
            if take() != ")":
                raise LicenceError(f"unbalanced licence expression: {expr!r}")
            return inner
        if t in (")", "AND", "OR", "WITH"):
            raise LicenceError(f"malformed licence expression: {expr!r}")
        if peek() == "WITH":
            take()
            t = f"{t} WITH {take()}"
        return [frozenset([t])]

    def both() -> list[frozenset[str]]:
        result = atom()
        while peek() == "AND":
            take()
            right = atom()
            result = [a | b for a in result for b in right]
        return result

    def either() -> list[frozenset[str]]:
        result = both()
        while peek() == "OR":
            take()
            result = result + both()
        return result

    if not toks:
        raise LicenceError("empty licence expression")
    result = either()
    if pos != len(toks):
        raise LicenceError(f"malformed licence expression: {expr!r}")
    return result


def normalise(expr: str) -> str:
    """The expression with "/" written as OR and spaces tidied, for display."""
    return " ".join(_tokens(expr)).replace("( ", "(").replace(" )", ")")


def choose(expr: str, allowed: list[str]) -> list[str]:
    """The licences we use under `expr`: the alternative made only of `allowed` licences that
    ranks best (earlier in `allowed` is better), in `allowed` order."""
    rank = {lic: i for i, lic in enumerate(allowed)}
    options = [alt for alt in parse(expr) if all(lic in rank for lic in alt)]
    if not options:
        unknown = sorted({lic for alt in parse(expr) for lic in alt if lic not in rank})
        raise LicenceError(f"no allowed choice in {expr!r} (not in allowed.txt: {', '.join(unknown)})")
    best = min(options, key=lambda alt: (sorted(rank[lic] for lic in alt), len(alt)))
    return sorted(best, key=lambda lic: rank[lic])


# ------------------------------------------------------------------ licence texts

_SIGNATURES = [
    ("Apache-2.0", ["apache license", "version 2.0"]),
    ("BSL-1.0", ["boost software license"]),
    ("Unlicense", ["this is free and unencumbered software released into the public domain"]),
    ("Unicode-3.0", ["unicode license v3"]),
    ("CDLA-Permissive-2.0", ["community data license agreement", "permissive"]),
    ("CC0-1.0", ["cc0 1.0 universal"]),
    ("GPL-3.0-only", ["gnu general public license", "version 3, 29 june 2007"]),
    ("Zlib", ["provided 'as-is'", "altered source versions must be plainly marked"]),
]


def classify(name: str, text: str) -> set[str]:
    """The licences whose text `text` (a file called `name`) holds; empty when none is
    recognised. Files under LICENSES/ are named by their SPDX id."""
    if "/" in name:
        return {Path(name).stem}
    # Licence headers copied from source files keep their comment marks.
    t = re.sub(r"(?m)^[ \t]*(//+|#+|\*+|;+)", " ", text)
    t = " ".join(t.lower().replace("`", "'").split())
    found = {lic for lic, needles in _SIGNATURES if all(n in t for n in needles)}
    if "permission is hereby granted, free of charge, to any person obtaining a copy" in t:
        if "above copyright notice and this permission notice" in t and "included in all copies" in t:
            found.add("MIT")
        else:
            found.add("MIT-0")
    if "redistribution and use in source and binary forms" in t:
        found.add("BSD-3-Clause" if ("neither the name" in t or "names of its contributors" in t) else "BSD-2-Clause")
    if "permission to use, copy, modify, and/or distribute this software for any purpose" in t:
        found.add("ISC" if "provided that the above copyright notice" in t else "0BSD")
    return found


def tidy(text: str) -> str:
    lines = [line.rstrip() for line in text.replace("\r\n", "\n").replace("\r", "\n").split("\n")]
    return "\n".join(lines).strip("\n")


def licence_files(package_dir: Path) -> list[tuple[str, str]]:
    """(name relative to the package, text) of the package's licence files, sorted by name."""
    found = []
    if package_dir.is_dir():
        for entry in sorted(package_dir.iterdir(), key=lambda p: p.name):
            if entry.is_file() and LICENCE_FILE.match(entry.name):
                found.append((entry.name, entry))
        licences = package_dir / "LICENSES"
        if licences.is_dir():
            for entry in sorted(licences.iterdir(), key=lambda p: p.name):
                if entry.is_file():
                    found.append((f"LICENSES/{entry.name}", entry))
    return [(name, tidy(path.read_text(encoding="utf-8", errors="replace"))) for name, path in found]


# ------------------------------------------------------------------ inputs


@dataclass
class Part:
    """One line of the list: a crate or a hand-kept component."""

    name: str
    version: str
    platforms: str
    expression: str
    used: list[str]
    kind: str  # crate, bundled, system
    url: str
    note: str = ""
    files: list[tuple[str, str]] = field(default_factory=list)  # (file name, text) we reproduce
    text_source: str = ""  # components: file, "standard" or "-"
    authors: str = ""
    missing: list[str] = field(default_factory=list)  # used licences without a text of its own


def read_table(path: Path, columns: int) -> list[list[str]]:
    rows = []
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        cells = line.split("\t")
        if len(cells) != columns:
            raise LicenceError(f"{path.name}:{number}: {len(cells)} columns, expected {columns}")
        rows.append(cells)
    return rows


def read_allowed(path: Path) -> list[str]:
    return [cells[0] for cells in read_table(path, 2)]


def read_overrides(path: Path) -> dict[tuple[str, str], str]:
    if not path.exists():
        return {}
    return {(name, version): expr for name, version, expr, _reason in read_table(path, 4)}


def cargo(*args: str) -> str:
    return subprocess.run(
        ["cargo", *args], cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout


def tree_set(target: str, packages: list[str]) -> set[tuple[str, str]]:
    """(name, version) of every crate linked into the programs of `packages` on `target`."""
    out = cargo(
        "tree", "--locked", "-e", "normal,no-proc-macro", "--target", target, *packages,
        "--prefix", "none", "--no-dedupe", "-f", "{p}",
    )
    found = set()
    for line in out.splitlines():
        parts = line.split()
        if len(parts) >= 2 and parts[1].startswith("v"):
            found.add((parts[0], parts[1][1:]))
    return found


def crates(
    metadata: dict, sets: dict[str, set[tuple[str, str]]], allowed: list[str],
    overrides: dict[tuple[str, str], str],
) -> list[Part]:
    """The third-party crates of `sets` (platform letter to (name, version)) as parts."""
    ours = set(metadata.get("workspace_members", []))
    by_key = {(p["name"], p["version"]): p for p in metadata["packages"]}
    keys = sorted(set().union(*sets.values()))
    parts, errors = [], []
    for key in keys:
        package = by_key.get(key)
        if package is None:
            errors.append(f"{key[0]} {key[1]}: not in cargo metadata")
            continue
        # Ours are the workspace's members only. A copy of a library carried in the repository
        # (`vendor/`, built through `[patch.crates-io]`) has no registry source either, and is
        # still somebody else's work under its own licence.
        if package["id"] in ours:
            continue
        name, version = key
        expr = overrides.get(key) or package.get("license")
        if not expr:
            hint = " (it names a licence file instead)" if package.get("license_file") else ""
            errors.append(f"{name} {version}: no licence expression in Cargo.toml{hint}; decide by hand in overrides.tsv")
            continue
        try:
            used = choose(expr, allowed)
        except LicenceError as e:
            errors.append(f"{name} {version}: {e}")
            continue
        platforms = "".join(letter for letter, _t, _p in PLATFORMS if key in sets.get(letter, set()))
        files = licence_files(Path(package["manifest_path"]).parent)
        keep, covered = [], set()
        for file_name, text in files:
            kinds = classify(file_name, text)
            notice = file_name.upper().startswith("NOTICE")
            if notice or not kinds or kinds & set(used):
                keep.append((file_name, text))
                covered |= kinds & set(used)
        url = (package.get("repository") or package.get("homepage") or f"https://crates.io/crates/{name}").strip()
        parts.append(Part(
            name=name, version=version, platforms=platforms, expression=normalise(expr),
            used=used, kind="crate", url=url, files=keep,
            authors=", ".join(package.get("authors") or []),
            missing=[lic for lic in used if lic not in covered],
        ))
    if errors:
        raise LicenceError("\n".join(errors))
    return parts


# Between the pins of a part whose version stands in several files.
PIN_SEPARATOR = " ; "


def components(path: Path, allowed: list[str], cargo_keys: set[tuple[str, str]]) -> list[Part]:
    parts, errors = [], []
    for name, version, platforms, expr, kind, url, text, pin, note in read_table(path, 9):
        try:
            used = choose(expr, allowed)
        except LicenceError as e:
            errors.append(f"components.tsv, {name}: {e}")
            continue
        if pin.startswith("lock|"):
            crate, _, crate_version = pin[5:].partition(" ")
            if (crate, crate_version) not in cargo_keys:
                errors.append(f"components.tsv, {name}: {crate} {crate_version} is not in the shipped crates")
        elif "|" in pin:
            for one in pin.split(PIN_SEPARATOR):
                file, _, needle = one.partition("|")
                if needle not in (ROOT / file).read_text(encoding="utf-8"):
                    errors.append(f"components.tsv, {name}: {needle!r} not found in {file}")
        files = []
        if text not in ("-", "standard"):
            files = [(Path(text).name, tidy((HERE / text).read_text(encoding="utf-8")))]
        parts.append(Part(
            name=name, version=version, platforms=platforms, expression=normalise(expr),
            used=used, kind=kind, url=url, note="" if note == "-" else note, files=files,
            text_source=text, missing=used if text == "standard" else [],
        ))
    if errors:
        raise LicenceError("\n".join(errors))
    return parts


# ------------------------------------------------------------------ outputs


def sort_key(part: Part) -> tuple:
    return (part.name.lower(), [int(x) if x.isdigit() else x for x in re.split(r"[.+-]", part.version)])


def libraries_tsv(parts: list[Part]) -> str:
    lines = [
        "# Generated by packaging/licences/generate.py from Cargo.lock and components.tsv; do not edit.",
        "# name\tversion\tplatforms (L Linux, W Windows, A Android)\tlicence we use\tlicence of the part\tkind\turl",
    ]
    for p in sorted(parts, key=sort_key):
        lines.append("\t".join([p.name, p.version, p.platforms, " AND ".join(p.used), p.expression, p.kind, p.url]))
    return "\n".join(lines) + "\n"


def full_text(parts: list[Part], allowed: list[str], voice_notice: str) -> str:
    rule = "=" * 78
    thin = "-" * 78
    rank = {lic: i for i, lic in enumerate(allowed)}
    shipped = sorted([p for p in parts if p.kind != "system"], key=sort_key)
    system = sorted([p for p in parts if p.kind == "system"], key=sort_key)
    out = [
        "FennecPace: third-party software and licences",
        rule,
        "",
        "FennecPace is free software under the GNU General Public License, version 3 or (at your",
        "option) any later version (the file LICENSE beside this one). Its source code is at",
        "https://github.com/FennecPace/FennecPace.",
        "",
        "The programs are built with the third-party software listed below, each under its own",
        "licence. Where a part offers a choice of licences, \"used\" names the one FennecPace takes.",
        "Platforms: L Linux, W Windows, A Android.",
        "",
        "Generated by packaging/licences/generate.py from Cargo.lock; do not edit by hand.",
        "",
        "",
        "1. Parts of the programs",
        thin,
        "",
    ]
    for p in shipped:
        choice = "" if " AND ".join(p.used) == p.expression else f" (offered: {p.expression})"
        out.append(f"{p.name} {p.version}  [{p.platforms}]  used: {' AND '.join(p.used)}{choice}")
        out.append(f"    {p.url}")
        if p.note:
            out.append(f"    {p.note}")
    out += [
        "",
        "",
        "2. Linked from the system on Linux, not included in the packages",
        thin,
        "",
    ]
    for p in system:
        out.append(f"{p.name}  {p.expression}  {p.url}")
        if p.note:
            out.append(f"    {p.note}")
    out += [
        "",
        "On Windows the programs use libraries of the operating system and the Microsoft Visual C++",
        "runtime (vcruntime140, msvcp140) installed on the system; none of them is shipped.",
        "",
        "",
        "3. Voices and speech",
        thin,
        "",
        voice_notice.rstrip("\n"),
        "",
        "",
        "4. Licence texts",
        thin,
        "",
        "Every text once, with the parts it belongs to. A part that carries no text of its",
        "licence is listed at the end of this section with the text that stands for it.",
        "",
    ]
    # Group identical texts.
    groups: dict[str, dict] = {}
    for p in shipped:
        for file_name, text in p.files:
            key = " ".join(text.split())
            g = groups.setdefault(key, {"text": text, "parts": [], "kinds": classify(file_name, text)})
            g["parts"].append(f"{p.name} {p.version} ({file_name})")
    # The usual text of each licence: the one most parts share.
    standard: dict[str, str] = {}
    for g in sorted(groups.values(), key=lambda g: (-len(g["parts"]), g["parts"][0].lower())):
        if len(g["kinds"]) == 1:
            (lic,) = g["kinds"]
            standard.setdefault(lic, g["parts"][0])
    def group_rank(g: dict) -> tuple:
        ranks = sorted(rank.get(k, len(rank)) for k in g["kinds"]) or [len(rank) + 1]
        return (ranks, g["parts"][0].lower())
    for g in sorted(groups.values(), key=group_rank):
        kinds = ", ".join(sorted(g["kinds"], key=lambda k: rank.get(k, len(rank)))) or "notice"
        out.append(rule)
        out.append(f"{kinds}: {', '.join(g['parts'])}")
        out.append(rule)
        out.append("")
        out.append(g["text"])
        out.append("")
    lacking = [p for p in shipped if p.missing]
    if lacking:
        out += [rule, "Parts without a text of their own for the licence used", rule, ""]
        for p in lacking:
            for lic in p.missing:
                if lic not in standard:
                    raise LicenceError(f"{p.name} {p.version}: no text of {lic} anywhere; add one to components.tsv")
            who = f"; authors: {p.authors}" if p.authors else ""
            texts = "; ".join(f"{lic} as for {standard[lic]}" for lic in p.missing)
            out.append(f"{p.name} {p.version}: {texts}, with its own authors' copyright{who}")
        out.append("")
    return "\n".join(out).rstrip("\n") + "\n"


def generate() -> tuple[str, str]:
    allowed = read_allowed(HERE / "allowed.txt")
    overrides = read_overrides(HERE / "overrides.tsv")
    metadata = json.loads(cargo("metadata", "--locked", "--format-version", "1"))
    sets = {letter: tree_set(target, packages) for letter, target, packages in PLATFORMS}
    parts = crates(metadata, sets, allowed, overrides)
    keys = {(p.name, p.version) for p in parts}
    parts += components(HERE / "components.tsv", allowed, keys)
    voice = (ROOT / "packaging" / "voice" / "NOTICE.txt").read_text(encoding="utf-8")
    return libraries_tsv(parts), full_text(parts, allowed, tidy(voice))


def gradle_coordinates(text: str) -> set[str]:
    """group:artifact:version of every runtime library in `gradlew dependencies` output
    (resolved versions; constraints and BOMs left out)."""
    found = set()
    for line in text.splitlines():
        m = re.search(r"--- (\S+)(?: -> (\S+))?", line)
        if not m or line.rstrip().endswith("(c)"):
            continue
        pieces = m.group(1).split(":")
        if len(pieces) < 2:
            continue
        group_artifact = ":".join(pieces[:2])
        version = m.group(2) or (pieces[2] if len(pieces) >= 3 else "")
        if group_artifact.endswith("-bom") or not version:
            continue
        found.add(f"{group_artifact}:{version}")
    return found


def check_gradle(deps: Path) -> int:
    rows = read_table(HERE / "components.tsv", 9)
    listed = {f"{name}:{version}" for name, version, _pl, _l, _k, _u, _t, pin, _n in rows
              if pin == "gradle" or pin.startswith("android/app/build.gradle.kts|")}
    resolved = gradle_coordinates(deps.read_text(encoding="utf-8"))
    if listed == resolved:
        print(f"components.tsv lists the {len(resolved)} Android runtime libraries Gradle resolves.")
        return 0
    for c in sorted(resolved - listed):
        print(f"resolved by Gradle, missing in components.tsv: {c}", file=sys.stderr)
    for c in sorted(listed - resolved):
        print(f"in components.tsv, not resolved by Gradle: {c}", file=sys.stderr)
    return 1


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("mode", nargs="?", default="write", choices=["write", "check", "check-gradle"])
    parser.add_argument("deps", nargs="?", type=Path)
    args = parser.parse_args()
    if args.mode == "check-gradle":
        if args.deps is None:
            parser.error("check-gradle needs the dependencies file")
        return check_gradle(args.deps)
    try:
        libraries, text = generate()
    except LicenceError as e:
        print(f"licence check failed:\n{e}", file=sys.stderr)
        return 1
    if args.mode == "write":
        LIBRARIES.write_text(libraries, encoding="utf-8")
        FULL_TEXT.write_text(text, encoding="utf-8")
        print(f"{LIBRARIES.relative_to(ROOT)}: {libraries.count(chr(10)) - 2} parts; "
              f"{FULL_TEXT.relative_to(ROOT)}: {len(text.encode()) // 1024} KiB")
        return 0
    stale = False
    for path, new in ((LIBRARIES, libraries), (FULL_TEXT, text)):
        old = path.read_text(encoding="utf-8") if path.exists() else ""
        if old != new:
            stale = True
            print(f"{path.relative_to(ROOT)} is out of date:", file=sys.stderr)
            diff = difflib.unified_diff(old.splitlines(), new.splitlines(), "committed", "generated", lineterm="", n=1)
            for i, line in enumerate(diff):
                if i == 60:
                    print("...", file=sys.stderr)
                    break
                print(line, file=sys.stderr)
    if stale:
        print("Run `python3 packaging/licences/generate.py` and commit the result.", file=sys.stderr)
        return 1
    print("Third-party licence list is up to date; every licence is allowed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
