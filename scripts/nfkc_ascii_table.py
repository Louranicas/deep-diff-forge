#!/usr/bin/env python3
"""Print the table `NFKC_ASCII` of crates/deep-diff-forge-graph/src/spelled.rs (KI-394), or check it.

Python reads an identifier by its NFKC form (Language Reference, "Identifiers and keywords"), so
`ｅval` is the name `eval`. The ranker's second reading of a Python line (lane UNI-4) replaces each
character past ASCII whose NFKC form is ASCII identifier text (letters, digits, `_`) by that text,
in the identifier atoms of a token pattern only. This script derives the characters from the
Unicode Character Database: every code point past ASCII that has the property XID_Continue and
whose full compatibility decomposition (the field of UnicodeData.txt, expanded until no character
has one left) is a non-empty run of ASCII letters, digits and `_`. For such a character NFKC equals
that decomposition: NFKC composes after decomposing, and no composition yields an ASCII
character. The input is pinned: the version line and the SHA-256 of both files must be those of
Unicode 18.0.0 below, or the script stops. It also checks the bound the reading documents: no
character's ASCII text is longer than twice its own UTF-8 length.

Usage: python3 -P -E scripts/nfkc_ascii_table.py UCD_DIR            (prints the Rust table)
       python3 -P -E scripts/nfkc_ascii_table.py UCD_DIR --check    (exit 1 unless spelled.rs
                                                                     holds exactly that table)
(UCD_DIR holds UnicodeData.txt and DerivedCoreProperties.txt; Fedora's unicode-ucd 18.0.0 puts
them in /usr/share/unicode/ucd.)
"""
import hashlib
import os
import sys

VERSION = "DerivedCoreProperties-18.0.0.txt"
PINS = {
    "UnicodeData.txt": "0736451de439ae7baf1425136617da495e09ee5afbe6e394374db7009ea08950",
    "DerivedCoreProperties.txt": "09c928886a178fcafd93c29e4bd59073a058e5a100b716d425cb563ab50f68c9",
}
BEGIN = "    // BEGIN NFKC_ASCII (scripts/nfkc_ascii_table.py)\n"
END = "    // END NFKC_ASCII\n"


def pinned(ucd):
    for name, digest in PINS.items():
        with open(f"{ucd}/{name}", "rb") as data:
            got = hashlib.sha256(data.read()).hexdigest()
        if got != digest:
            sys.exit(f"{name}: SHA-256 {got}, pinned {digest}: not the pinned Unicode 18.0.0 input")
    with open(f"{ucd}/DerivedCoreProperties.txt", encoding="utf-8") as lines:
        first = lines.readline()
    if VERSION not in first:
        sys.exit(f"DerivedCoreProperties.txt is {first.strip()!r}, not {VERSION}")


def xid_continue(ucd):
    found = set()
    with open(f"{ucd}/DerivedCoreProperties.txt", encoding="utf-8") as lines:
        for line in lines:
            line = line.split("#")[0].strip()
            if not line:
                continue
            field = [part.strip() for part in line.split(";")]
            if field[1] != "XID_Continue":
                continue
            first, _, last = field[0].partition("..")
            found.update(range(int(first, 16), int(last or first, 16) + 1))
    return found


def decompositions(ucd):
    found = {}
    with open(f"{ucd}/UnicodeData.txt", encoding="utf-8") as lines:
        for line in lines:
            field = line.split(";")
            if field[5]:
                parts = [p for p in field[5].split() if not p.startswith("<")]
                found[int(field[0], 16)] = [int(p, 16) for p in parts]
    return found


def table(ucd):
    pinned(ucd)
    dec = decompositions(ucd)

    def full(point):
        if point in dec:
            return "".join(full(p) for p in dec[point])
        return chr(point)

    rows = []
    for point in sorted(xid_continue(ucd)):
        if point < 0x80:
            continue
        text = full(point)
        if text and all(c.isascii() and (c.isalnum() or c == "_") for c in text):
            if len(text) > 2 * len(chr(point).encode()):
                sys.exit(f"U+{point:04X} folds to {text!r}: longer than twice its UTF-8 length")
            rows.append((point, text))
    return rows


def rust(rows):
    out = [BEGIN, f"    // Unicode 18.0.0 (pinned input, see the script); {len(rows)} characters.\n"]
    for point, text in rows:
        out.append(f"    (0x{point:05X}, \"{text}\"),\n")
    out.append(END)
    return "".join(out)


def main():
    ucd = sys.argv[1]
    text = rust(table(ucd))
    if sys.argv[2:] == ["--check"]:
        here = os.path.dirname(os.path.abspath(__file__))
        path = os.path.join(here, "..", "crates", "deep-diff-forge-graph", "src", "spelled.rs")
        with open(path, encoding="utf-8") as source:
            held = source.read()
        start, end = held.find(BEGIN), held.find(END)
        if start < 0 or end < 0 or held[start:end + len(END)] != text:
            sys.exit("spelled.rs does not hold the table this script prints")
        print("spelled.rs holds the table: OK")
    else:
        sys.stdout.write(text)


if __name__ == "__main__":
    main()
