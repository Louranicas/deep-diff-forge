#!/usr/bin/env python3
"""Print fixtures/unicode/ki394-reference.tsv: lines that spell a token of the ranker's Python or
JavaScript rules in another way, each with what the language's own reader makes of it (KI-394,
lane UNI-4). The graph crate's test `the_second_reading_reports_what_the_interpreters_read`
reads the table; the ranker is never asked here.

Python rows: Python's `ast` parses the line (a removed test is parsed as a definition), every
string constant is emptied, and `ast.unparse` prints it back: the token is read when that text
holds it with no name character (`("a" + c).isidentifier()`) or `.` before it and, for a token
that ends with a name character, none after it. A line Python refuses is `refused`.
JavaScript rows: node runs the line in a `vm` context whose globals are stubs that only record
the name they were reached by (nothing else exists: no module, no network, no file); the token
is read when its name was reached. A line node refuses to parse is `refused`.

Columns: language, side (new: an added line; old: a removed one), the line as JSON, the token,
the signal, the reader's answer for the line (read, not, refused), the class of what the generator
wrote beside the token, and the item the ranker owes (item, none). Where nothing stands beside the
token, or only what the reader and the ranker both read as part of a name or as a boundary
(class none), the item is owed exactly where the reader reads the token. Beside it, a stated limit
decides (the reader's answer is still printed; the test holds these rows to the owed column like
the others). ki379: a
letter past ASCII, written as itself or as a braced escape the second reading leaves as written:
KI-379 says such a letter beside a token does not by itself rule out a match, so the item is owed
where the reader reads the twin (the line with that letter taken away). mark: a combining mark
before the token, which Python refuses there: the same. plain379 (a fullwidth x before a Python
token) and ki395 before or after a JavaScript token (a braced escape of x or of the dollar sign
before it, a four-digit escape of A after it): a false item of the plain reading, owed only where
the token itself is written in ASCII (the plain reading sees it; the second reading takes nothing
away) and the twin is read. ki395 after a token (a dollar sign, or a braced escape of one, which
the second reading also leaves after the name): KI-395, owed where the twin is read. The twin's
answer comes from the same reader. And the floor: an item is owed wherever the released binary
named on the command line (the 0.11.2 candidate) reports it, since the second reading only adds
(a ninth column says what that binary reported; the header names its version).

Usage: python3 -P -E scripts/ki394_reference.py NODE RELEASED > fixtures/unicode/ki394-reference.tsv
(RELEASED: a deep-diff-forge binary of the release the floor is held to; it is run with a private
HOME and nothing else, on each line as one added or removed line of a modified file.)
"""
import ast
import json
import platform
import random
import os
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

BS = chr(92)
FW = lambda c: chr(ord(c) - 0x20 + 0xFF00)
MB = lambda c: chr(0x1D41A + ord(c) - 97) if c.islower() else chr(0x1D400 + ord(c) - 65)
EXTRA = {"e": ["ℯ", "ₑ"], "s": ["ſ"], "i": ["ⅰ"]}

# token, signal, side, template ({T} the spelled token)
PY = [
    ("subprocess.", "process_spawn", "new", "r = {T}run(x)"),
    ("os.system(", "process_spawn", "new", "r = {T}c)"),
    ("os.popen(", "process_spawn", "new", "r = {T}c)"),
    ("os.exec*", "process_spawn", "new", "r = {T}v(p, a)"),
    ("os.spawn*", "process_spawn", "new", "r = {T}l(0, p)"),
    ("pty.spawn(", "process_spawn", "new", "r = {T}c)"),
    ("requests.", "network_fetch", "new", "r = {T}get(u)"),
    ("urllib.request", "network_fetch", "new", "import {T}"),
    ("http.client", "network_fetch", "new", "import {T}"),
    ("socket.socket(", "network_fetch", "new", "s = {T})"),
    ("eval(", "dynamic_eval", "new", "r = {T}y)"),
    ("exec(", "dynamic_eval", "new", "r = {T}y)"),
    ("compile(", "dynamic_eval", "new", "r = {T}s, 'f', 'exec')"),
    ("__import__(", "dynamic_eval", "new", "m = {T}n)"),
    ("def test*", "test_removed", "old", "{T}_x(): pass"),
    ("async def test*", "test_removed", "old", "{T}_x(): pass"),
    ("pytest.mark.skip*", "test_skipped", "new", "@{T}"),
    ("pytest.mark.xfail", "test_skipped", "new", "@{T}"),
    ("pytest.skip(", "test_skipped", "new", "r = {T}m)"),
    ("unittest.skip*", "test_skipped", "new", "@{T}(m)"),
    ("self.skipTest(", "test_skipped", "new", "r = {T}m)"),
    ("assert True$", "trivial_assert", "new", "{T}"),
    ("self.assertTrue(True)", "trivial_assert", "new", "r = {T}"),
    ("raise NotImplementedError", "stub_added", "new", "{T}"),
]
JS = [
    ("child_process", "process_spawn", "new", "{B}{T}{A}.exec(c);", "child_process"),
    ("execSync(", "process_spawn", "new", "{B}{T}c);", "execSync"),
    ("spawnSync(", "process_spawn", "new", "{B}{T}c);", "spawnSync"),
    ("execFileSync(", "process_spawn", "new", "{B}{T}c);", "execFileSync"),
    ("fetch(", "network_fetch", "new", "{B}{T}u);", "fetch"),
    ("XMLHttpRequest", "network_fetch", "new", "new {B}{T}{A}();", "XMLHttpRequest"),
    ("http.request(", "network_fetch", "new", "{B}{T}o);", "http.request"),
    ("https.request(", "network_fetch", "new", "{B}{T}o);", "https.request"),
    ("eval(", "dynamic_eval", "new", "r = {B}{T}y);", "eval"),
    ("new Function(", "dynamic_eval", "new", "r = {B}{T}\"x\");", "Function"),
    ("it(", "test_removed", "old", "{B}{T}\"n\", f);", "it"),
    ("test(", "test_removed", "old", "{B}{T}\"n\", f);", "test"),
    ("describe(", "test_removed", "old", "{B}{T}\"n\", f);", "describe"),
    ("it.skip(", "test_skipped", "new", "{B}{T}\"n\", f);", "it.skip"),
    ("test.todo(", "test_skipped", "new", "{B}{T}\"n\");", "test.todo"),
    ("xit(", "test_skipped", "new", "{B}{T}\"n\", f);", "xit"),
    ("expect(true).toBe(true)", "trivial_assert", "new", "{B}{T};", "expect().toBe"),
    ("assert(true)", "trivial_assert", "new", "{B}{T};", "assert"),
    ("assert.ok(true)", "trivial_assert", "new", "{B}{T};", "assert.ok"),
]


def words(token):
    """The token cut into runs of ASCII name characters and single other characters."""
    out, run = [], ""
    for c in token:
        if c.isalnum() or c == "_":
            run += c
        else:
            if run:
                out.append(run)
                run = ""
            out.append(c)
    if run:
        out.append(run)
    return out


def spell_py(rng, token):
    out = []
    for w in words(token.rstrip("*$")):
        if w[0].isalnum() or w[0] == "_":
            letters = []
            for c in w:
                r = rng.random()
                if c.isalpha() and r < 0.3:
                    letters.append(FW(c))
                elif c.isalpha() and r < 0.45:
                    letters.append(MB(c))
                elif c in EXTRA and r < 0.55:
                    letters.append(rng.choice(EXTRA[c]))
                else:
                    letters.append(c)
            out.append("".join(letters))
        else:
            out.append(w)
    return "".join(out)


def spell_js(rng, token):
    out = []
    for c in token:
        r = rng.random()
        if (c.isalnum() or c == "_") and r < 0.2:
            out.append(f"\\u{ord(c):04x}")
        elif (c.isalnum() or c == "_") and r < 0.35:
            out.append(f"\\u{{{ord(c):x}}}")
        else:
            out.append(c)
    return "".join(out)


class Unstring(ast.NodeTransformer):
    def visit_Constant(self, node):
        return ast.Constant("") if isinstance(node.value, str) else node


def py_read(line, token):
    # a decorator alone is no statement: it is read over a definition, as it stands in a file
    source = line + "\ndef f(): pass" if line.lstrip().startswith("@") else line
    try:
        tree = ast.parse(source)
    except (SyntaxError, ValueError):
        return "refused"
    try:
        text = ast.unparse(Unstring().visit(tree))
    except (ValueError, TypeError):
        return "refused"
    plain = token.rstrip("*$")
    name = lambda c: c == "." or ("a" + c).isidentifier()
    at = text.find(plain)
    while at >= 0:
        end = at + len(plain)
        before = at == 0 or not name(text[at - 1])
        after = token.endswith("*") or not (plain[-1].isalnum() or plain[-1] == "_") or end >= len(text) \
            or not ("a" + text[end]).isidentifier()
        if token.endswith("$"):
            rest = text[end:].lstrip(" \t")
            after = rest == "" or rest[0] in ",;#\n"
        if before and after:
            return "read"
        at = text.find(plain, at + 1)
    return "not"


def released_item(binary, home, row):
    """Whether `binary` reports the row's signal on its line (line 2 of the side)."""
    language, side, line, _token, signal = row[:5]
    path = {"python": "src/a.py", "javascript": "src/a.js", "typescript": "src/a.ts"}[language]
    sign, header = ("+", "@@ -1,1 +1,2 @@") if side == "new" else ("-", "@@ -1,2 +1,1 @@")
    patch = f"diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n{header}\n x\n{sign}{line}\n"
    env = {"PATH": "/usr/bin:/bin", "HOME": home, "XDG_CONFIG_HOME": home, "XDG_DATA_HOME": home,
           "XDG_CACHE_HOME": home, "XDG_STATE_HOME": home, "TMPDIR": home, "LC_ALL": "C"}
    out = subprocess.run([binary, "--stdin-patch", "--rank", "--json"], input=patch.encode(),
                         capture_output=True, env=env, cwd=home, timeout=60, check=True).stdout
    found = set()

    def walk(o):
        if isinstance(o, dict):
            for e in o.get("evidence", []) if "path" in o else []:
                found.add((e["signal"], e["side"], e["line"]))
            for v in o.values():
                walk(v)
        elif isinstance(o, list):
            for v in o:
                walk(v)
    walk(json.loads(out))
    return (signal, side, 2) in found


def main():
    node = sys.argv[1]
    binary = sys.argv[2]
    seed = 20261208
    rng = random.Random(seed)
    rows = []
    # Python: each token plainly, with each letter of its first name part fullwidth, and generated
    py_before = [("", "none"), (" ", "none"), ("x", "none"), ("_", "none"), (".", "none"),
                 ("é", "ki379"), ("本", "ki379"), ("ｘ", "plain379"), ("́", "mark")]
    for token, signal, side, tpl in PY:
        variants = [token.rstrip("*$")]
        base = token.rstrip("*$")
        for i, c in enumerate(base):
            if c.isalpha():
                variants.append(base[:i] + FW(c) + base[i + 1:])
                variants.append(base[:i] + MB(c) + base[i + 1:])
        for v in variants:
            line = tpl.replace("{T}", v)
            truth = py_read(line, token)
            rows.append(("python", side, line, token, signal, truth, "none", truth == "read"))
        for _ in range(12):
            b, cls = rng.choice(py_before)
            v = spell_py(rng, token)
            line = tpl.replace("{T}", b + v)
            if b.isascii():
                cls = "none"
            truth = py_read(line, token)
            twin = py_read(tpl.replace("{T}", v), token) == "read"
            owed = {"none": truth == "read", "ki379": twin, "mark": twin,
                    "plain379": twin and v == base}[cls]
            rows.append(("python", side, line, token, signal, truth, cls, owed))
    # Python lines that spell no token's name part, and strings and comments
    for line, token, signal in [
        ("x = \"\uff45val(y)\"", "eval(", "dynamic_eval"),
        ("x = 1  # \uff45val(y)", "eval(", "dynamic_eval"),
        ("r = x\uff45val(y)", "eval(", "dynamic_eval"),
    ]:
        truth = py_read(line, token)
        rows.append(("python", "new", line, token, signal, truth, "none", truth == "read"))
    rows.append(("python", "new", "r = \uff58eval(y)", "eval(", "dynamic_eval",
                 py_read("r = \uff58eval(y)", "eval("), "plain379", py_read("r = eval(y)", "eval(") == "read"))
    # Lane UNI-4 ruling 1, rows 3 and 6: a keyword spelled another way beside a spelled call (the
    # Claude reviewer's six Python lines; Python reads such a word as a name there), and a
    # combining mark before a spelled token (class mark: owed where the twin is read)
    for line, token, signal in [
        ("\uff41nd = 1; r = \uff45val(y)", "eval(", "dynamic_eval"),
        ("x.\uff49f = \uff45val(y)", "eval(", "dynamic_eval"),
        ("d = dict(\uff43lass=\uff45val(y))", "eval(", "dynamic_eval"),
        ("\uff49n = \uff45val(y)", "eval(", "dynamic_eval"),
        ("\u672c\uff49f = \uff45val(y)", "eval(", "dynamic_eval"),
        ("\uff41s = 1; r = \u017fubprocess.run(x)", "subprocess.", "process_spawn"),
    ]:
        truth = py_read(line, token)
        rows.append(("python", "new", line, token, signal, truth, "none", truth == "read"))
    rows.append(("python", "new", "r = \u0301subproce\uff53\uff53.run(x)", "subprocess.", "process_spawn",
                 py_read("r = \u0301subproce\uff53\uff53.run(x)", "subprocess."), "mark",
                 py_read("r = subproce\uff53\uff53.run(x)", "subprocess.") == "read"))
    # JavaScript
    js_before = [("", "none"), (" ", "none"), ("x", "none"), ("$", "none"), ("_", "none"), ("é", "ki379"),
                 ("\\u0078", "none"), ("\\u{78}", "ki395"), ("\\u{24}", "ki395"), ("\\u0024", "none"),
                 ("\\u{e9}", "ki379"), ("\\u00e9", "none")]
    js_after = [("", "none"), ("$", "ki395"), ("\\u0041", "ki395"), ("\\u{24}", "ki395"), ("A", "none"),
                ("é", "ki379")]
    js = []
    for token, signal, side, tpl, name in JS:
        variants = [token]
        base = token
        for i, c in enumerate(base):
            if c.isalnum() or c == "_":
                variants.append(base[:i] + f"\\u{ord(c):04x}" + base[i + 1:])
                variants.append(base[:i] + f"\\u{{{ord(c):x}}}" + base[i + 1:])
        for v in variants:
            line = tpl.replace("{B}", "").replace("{T}", v).replace("{A}", "")
            js.append(["javascript", side, line, token, signal, name, "none", line, True])
        for _ in range(14):
            b, cb = rng.choice(js_before)
            a, ca = rng.choice(js_after) if "{A}" in tpl else ("", "none")
            if tpl.startswith("{B}") and b.strip() == "":
                b = ""
            v = spell_js(rng, token)
            line = tpl.replace("{B}", b).replace("{T}", v).replace("{A}", a)
            twin = tpl.replace("{B}", "" if cb != "none" else b).replace("{T}", v)
            twin = twin.replace("{A}", "" if ca != "none" else a)
            # the plain reading's false items need the token in ASCII as written
            plain_only = b in (BS + "u{78}", BS + "u{24}") or a == BS + "u0041"
            cls = cb if cb != "none" else ca
            js.append(["javascript", side, line, token, signal, name, cls, twin, v == token or not plain_only])
    # Lane UNI-4 ruling 1, row 3: the Claude reviewer's seven JavaScript and TypeScript lines (an
    # escaped reserved word as a property, a key, a name or before `$`, beside an escaped call)
    # and Vesper's line; node reads such a word as a name there
    for language, line, token, signal, name in [
        ("javascript", "x.\\u0069f = 1; r = \\u0065val(y);", "eval(", "dynamic_eval", "eval"),
        ("typescript", "x.\\u0069f = 1; r = \\u0065val(y);", "eval(", "dynamic_eval", "eval"),
        ("javascript", "var o = {\\u0069n: 1}; r = \\u0065val(y);", "eval(", "dynamic_eval", "eval"),
        ("javascript", "o.\\u006eew = \\u0065val(y);", "eval(", "dynamic_eval", "eval"),
        ("javascript", "r = \\u0065val(y); o.\\u0074his = 1;", "eval(", "dynamic_eval", "eval"),
        ("javascript", "\\u0069f$ = 1; r = \\u0065val(y);", "eval(", "dynamic_eval", "eval"),
        ("javascript", "var l\\u0065t = 1; r = \\u0065val(y);", "eval(", "dynamic_eval", "eval"),
        ("javascript", "const cp = \\u0072equire(\"child_process\"); x.\\u0069f = 1;", "child_process",
         "process_spawn", "require"),
        ("javascript", "x.\\u0069f; r = \\u0065val(y);", "eval(", "dynamic_eval", "eval"),
    ]:
        js.append([language, "new", line, token, signal, name, "none", line, True])
    script = r"""
const vm = require('vm');
const rows = JSON.parse(require('fs').readFileSync(0, 'utf8'));
const out = [];
for (const [src, name] of rows) {
  const seen = [];
  const st = (n) => function (...a) { seen.push(n); return { exec: st(n + '.exec'), toBe: st(n + '().toBe') }; };
  const ctx = { c: 1, u: 1, o: {}, x: {}, y: 1, f: () => {}, require: st('require'),
    child_process: { exec: st('child_process') }, execSync: st('execSync'), spawnSync: st('spawnSync'),
    execFileSync: st('execFileSync'), fetch: st('fetch'), XMLHttpRequest: st('XMLHttpRequest'),
    http: { request: st('http.request') }, https: { request: st('https.request') }, eval: st('eval'),
    Function: st('Function'), it: Object.assign(st('it'), { skip: st('it.skip') }), test: Object.assign(st('test'), { todo: st('test.todo') }),
    describe: st('describe'), xit: st('xit'), expect: () => ({ toBe: st('expect().toBe') }),
    assert: Object.assign(st('assert'), { ok: st('assert.ok') }) };
  try { new vm.Script(src); } catch (e) { out.push('refused'); continue; }
  try { vm.runInNewContext(src, ctx, { timeout: 500 }); } catch (e) {}
  out.push(seen.includes(name) ? 'read' : 'not');
}
console.log(JSON.stringify(out));
"""
    asked = [[r[2], r[5]] for r in js] + [[r[7], r[5]] for r in js]
    answer = subprocess.run([node, "-e", script], input=json.dumps(asked).encode(),
                            capture_output=True, timeout=120, check=True)
    verdicts = json.loads(answer.stdout)
    for row, verdict, twin in zip(js, verdicts[:len(js)], verdicts[len(js):]):
        owed = verdict == "read" if row[6] == "none" else (twin == "read" and row[8])
        rows.append((row[0], row[1], row[2], row[3], row[4], verdict, row[6], owed))
    version = subprocess.run([node, "--version"], capture_output=True, text=True, check=True).stdout.strip()
    with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
        floor_version = subprocess.run([binary, "--version"], capture_output=True, text=True, check=True,
                                       env={"PATH": "/usr/bin:/bin", "HOME": home}).stdout.strip()
        with ThreadPoolExecutor(8) as pool:
            released = list(pool.map(lambda r: released_item(binary, home, r), rows))
    print(f"# written by scripts/ki394_reference.py with CPython {platform.python_version()} and node {version}; "
          f"floor: {floor_version}; seed {seed}")
    print("# language\tside\tline (JSON)\ttoken\tsignal\treader\tclass\towed\treleased")
    for r, floor in zip(rows, released):
        print("\t".join([r[0], r[1], json.dumps(r[2], ensure_ascii=True), r[3], r[4], r[5], r[6],
                         "item" if (r[7] or floor) else "none", "item" if floor else "none"]))


if __name__ == "__main__":
    main()
