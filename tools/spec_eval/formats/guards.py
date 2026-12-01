#!/usr/bin/env python3
"""Evaluator for the reserved-variant and no-float clauses of docs/specs/formats.md (FMT-025, FMT-045, FMT-073).

Both clauses describe code, so the script reads the repository only: it counts the
places where a crate's source builds the reserved error variant, outside the enum
definition, its Display arm, and doc comments.
"""

import os
import re
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import fmtlib as F


def constructions(source: str, variant: str) -> tuple[int, int]:
    """(places the variant is named in code, places it is built), doc comments excluded."""
    named = built = 0
    for line in source.splitlines():
        code = line.split("//", 1)[0]
        if re.search(rf"\b{variant}\b", code):
            named += 1
            use = re.search(rf"\b(?:Error|Self)::{variant}\b", code)
            arrow = code.find("=>")
            # Before an arrow the variant is a match pattern; anywhere else it is built.
            if use and (arrow == -1 or use.start() > arrow):
                built += 1
    return named, built


def reserved(path: str, variant: str):
    def check(_game) -> None:
        named, built = constructions(F.repo_text(path), variant)
        F.expect("places_naming_the_variant", named, 2)
        F.expect("places_building_the_variant", built, 0)

    return check


# A string literal's contents and a character literal's, set aside before a line is judged.
_STRING = re.compile(r'"(?:\\.|[^"\\])*"')
_CHARACTER = re.compile(r"'(?:\\.|[^'\\])'")
# A numeric literal: not part of a name, not after a point (a tuple field, the end of a range);
# digits, an optional fraction, an optional exponent, an optional suffix or trailing name.
_NUMBER = re.compile(r"(?<![\w.])\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d[\d_]*)?(?:_?[A-Za-z]\w*)?")
_FLOAT_SUFFIX = re.compile(r"_?f(?:32|64)$")
_FLOAT_TYPE = re.compile(r"\bf(?:32|64)\b")


def names_a_float(line: str) -> bool:
    """Whether the code of a source line, comments and the contents of string and character literals set aside, names a float: the type f32 or f64 or a path through one, or a floating-point literal."""
    code = _CHARACTER.sub("''", _STRING.sub('""', line)).split("//", 1)[0]
    if _FLOAT_TYPE.search(code):
        return True
    for token in (m.group(0) for m in _NUMBER.finditer(code)):
        if token[:2].lower() in ("0x", "0b", "0o"):
            continue
        number = _FLOAT_SUFFIX.sub("", token)
        if "." in number or _FLOAT_SUFFIX.search(token) or re.fullmatch(r"\d[\d_]*[eE][+-]?\d[\d_]*", number):
            return True
    return False


# Lines the guard must refuse, and lines it must pass: the guard judges these before the source, so it cannot go blind.
MUST_REFUSE = (
    "let x: f32 = 0;",
    "fn half(v: u8) -> f64 { 0 }",
    "let m = f32::MAX;",
    "let m = f64::from(3);",
    "let x = 1.5;",
    "let x = 0.25 * y;",
    "let x = 10.0;",
    "let x = 1e5;",
    "let x = 2E-3;",
    "let x = 1.5e3;",
    "let x = 2f64;",
    "let x = 7_f32;",
    "let x = 1.0_f32;",
    "let x = 1_000.5;",
    "let a = [0.5, 1.5]; // a comment",
    'let s = "a string"; let x = 3.5;',
)
MUST_PASS = (
    "let x = 0x1e5;",
    "let x = 0xE5;",
    "let x = 0b1010;",
    "let x = 0o17;",
    "for i in 0..5 {}",
    "for i in 0..=5 {}",
    "let y = pair.0;",
    "let y = pair.0 + pair.1;",
    "let y = nested.0.1;",
    "let x = 10u32 + 7_u8;",
    "let x = 255u8;",
    "let n = v1e5 + e5;",
    "let x = 3; // 1.5 and f32 in a comment",
    '// let x: f32 = 1.5;',
    'let s = "f32 and 1.5 and 2e3 in a string";',
    "let c = '\\'';",
    'let t = "a \\" 1.5 \\" b";',
    "let size = u32::from(width) * 4;",
    "/// The 1.5 of a doc comment, f64.",
)


def integer_only(_game) -> None:
    """FMT-073: no `f32` or `f64`, path through one, or floating-point literal in the code of any source file under the texture crate's src, subdirectories included."""
    import glob

    F.expect("lines_the_guard_misjudges", [line for line in MUST_REFUSE if not names_a_float(line)] + [line for line in MUST_PASS if names_a_float(line)], [])
    found = []
    for path in sorted(glob.glob(os.path.join(F.REPO, "crates", "dds", "src", "**", "*.rs"), recursive=True)):
        relative = os.path.relpath(path, F.REPO)
        for number, line in enumerate(F.repo_text(relative).splitlines(), 1):
            if names_a_float(line):
                found.append(f"{relative}:{number}")
    F.expect("lines_naming_a_float", found, [])


CHECKS = {
    "FMT-025": reserved("crates/bp/src/lib.rs", "Encoding"),
    "FMT-045": reserved("crates/dds/src/lib.rs", "UnsupportedVersion"),
    "FMT-073": integer_only,
}

if __name__ == "__main__":
    sys.exit(F.S.run(CHECKS, sys.argv[1:], offline=frozenset(CHECKS)))
