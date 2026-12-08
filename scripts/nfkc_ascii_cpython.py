#!/usr/bin/env python3
"""Print fixtures/unicode/nfkc-ascii-cpython.txt: the characters past ASCII that go on a Python name
(`("a" + c).isidentifier()`) and whose NFKC form (`unicodedata.normalize("NFKC", c)`) is a non-empty
run of ASCII letters, digits and `_`, each with that text, as this interpreter answers. A reference
for the table of scripts/nfkc_ascii_table.py (which reads the UCD, not Python): the graph crate's
test `the_fold_table_is_cpython_s_answer_but_for_unicode_18` compares the two.

Usage: python3 -P -E scripts/nfkc_ascii_cpython.py > fixtures/unicode/nfkc-ascii-cpython.txt
"""
import platform
import sys
import unicodedata

print(f"# written by scripts/nfkc_ascii_cpython.py with CPython {platform.python_version()} "
      f"(unicodedata {unicodedata.unidata_version})")
for point in range(0x80, sys.maxunicode + 1):
    c = chr(point)
    if 0xD800 <= point <= 0xDFFF or not ("a" + c).isidentifier():
        continue
    text = unicodedata.normalize("NFKC", c)
    if text and all(x.isascii() and (x.isalnum() or x == "_") for x in text):
        print(f"{point:05X} {text}")
