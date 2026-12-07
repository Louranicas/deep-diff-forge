#!/usr/bin/env python3
"""Print the table `GO_NOT_LETTERS` of crates/deep-diff-forge-graph/src/lexical.rs (KI-379).

Go's specification ("Identifiers", "Letters and digits") makes a name of letters (the general
categories Lu, Ll, Lt, Lm and Lo, and `_`) and decimal digits (Nd). The graph crate's tables hold
`XID_Start` past ASCII; the characters of `XID_Start` that are no letter to Go are exactly those of
general category Nl and the four of Other_ID_Start outside L* (U+1885, U+1886, U+2118, U+212E).
This script reads both from the Unicode Character Database and prints their ranges, so the
table is never typed by hand. It checks the claim it rests on (XID_Start less L* is Nl and those
four, and no character of L* that `XID_Start` lacks is counted as a letter) and fails otherwise.

Usage: python3 -P -E scripts/go_letters_table.py UCD_DIR
(UCD_DIR holds DerivedCoreProperties.txt, PropList.txt, DerivedAge.txt and
extracted/DerivedGeneralCategory.txt; Fedora's unicode-ucd puts them in /usr/share/unicode/ucd.)
"""
import sys


def load(path):
    """property value -> set of code points, from a UCD file of `range ; value` lines."""
    found = {}
    with open(path, encoding="utf-8") as lines:
        for line in lines:
            line = line.split("#")[0].strip()
            if not line:
                continue
            field = [part.strip() for part in line.split(";")]
            first, _, last = field[0].partition("..")
            found.setdefault(field[1], set()).update(range(int(first, 16), int(last or first, 16) + 1))
    return found


def ranges(points):
    out = []
    for point in sorted(points):
        if out and out[-1][1] == point - 1:
            out[-1][1] = point
        else:
            out.append([point, point])
    return out


def main():
    ucd = sys.argv[1]
    version = open(f"{ucd}/DerivedCoreProperties.txt", encoding="utf-8").readline().strip("# \n")
    core = load(f"{ucd}/DerivedCoreProperties.txt")
    category = load(f"{ucd}/extracted/DerivedGeneralCategory.txt")
    props = load(f"{ucd}/PropList.txt")
    letters = set().union(*(category[c] for c in ("Lu", "Ll", "Lt", "Lm", "Lo")))
    start = {c for c in core["XID_Start"] if c > 0x7F}
    not_letters = start - letters
    expected = (category["Nl"] & start) | (props["Other_ID_Start"] & start - letters)
    if not_letters != expected or (props["Other_ID_Start"] & not_letters) != {0x1885, 0x1886, 0x2118, 0x212E}:
        sys.exit("XID_Start less L* is not Nl and the four of Other_ID_Start: read the data again")
    print(f"        // {version}: XID_Start less the general categories Lu, Ll, Lt, Lm, Lo")
    print(f"        // ({len(not_letters)} code points: Nl and U+1885, U+1886, U+2118, U+212E).")
    pairs = [f"(0x{a:04X}, 0x{b:04X})" for a, b in ranges(not_letters)]
    for at in range(0, len(pairs), 4):
        print("        " + ", ".join(pairs[at:at + 4]) + ",")


if __name__ == "__main__":
    main()
