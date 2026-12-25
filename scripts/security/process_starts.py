#!/usr/bin/env python3
# Lane PDOOR (KI-460), ruling 5, reviewer M1 layer 2: the process-start inventory.
# Design: Vesper's answer 3 (section 4, reviewer M1), answer 5 (section 5), answer 8 (section 1)
# and answer 11 (section 1) on lane PDOOR.
"""Every process-start candidate in the production Rust of this repository must be a row of the
committed manifest `scripts/security/process-starts.toml`, with its class.

A candidate is a spelling, outside comments, string literals and `use` declarations, of
`Command::new`; `.spawn(`, `.output()`, `.status()` or `.exec(` (a method of that name on any
receiver: a same-named method that starts no process is classified `non-process method`);
`thread::spawn(`; `posix_spawn`/`posix_spawnp`; `fork(`/`vfork(`; an `exec*` function
(`execv`, `execve`, `execvp`, `execvpe`, `execl`, `execlp`, `execle`, `fexecve`); a raw
`libc::`/`syscall` form (`system`, `popen`, `syscall`); or a call of a start wrapper
(`run_bounded(`, `checked_start(`, `supervise(`, `output_spawned(`, `restart_ended(`). A
definition (`fn NAME`) is not a call.

A candidate is keyed by its file, its enclosing function and its primitive, with the number of
times that primitive occurs in that function: line numbers are not part of the key, so line drift
alone changes nothing, while a new, moved (another function or file) or added start changes a key
and fails closed until the manifest row is written and reviewed. Code inside a `#[cfg(test)]`
item, or in a module file declared under `#[cfg(test)]`, is keyed by its file and the enclosing
symbol `#[cfg(test)]` with the count of all its candidates.

Classes: `descriptor-door-restart` and `descriptor-checked-external-start` (Vesper's interim
classes while custody is absent: each such row carries `custody = "none (KI-465 open)"` and names
its check, its behavioural member and its omission plant; a restart row also names the door
entry, the restart function and the second complete reading), `thread`, `test-only` and
`non-process method`. A `test-only` row is in a test region or the test-support crate
`deep-diff-forge-testkit`, which no crate may take as a normal or build dependency. Every member a
row names must exist as a function of the repository. Clippy's `disallowed-methods` stays a
secondary alarm; this inventory does not rely on it.

Four spellings would hide a start from the patterns above, and each fails closed on its own: a `use`
item that renames a process primitive (`Command as Cmd`), and a production `type` alias whose
right side names `Command` or `Child` (`type P = std::process::Command;`, `type C =
tokio::process::Child;`, or the imported `type P = Command;`), whose uses (`P::new`, `P::status`)
no pattern reads (lane PDOOR's closing; the reviewer's plant Q5, Vesper's answer 9, section 3); a
production qualified path ending in `Command` or `Child` (`<std::process::Command>::new`,
`<Command as Trait>::make`); and a production trait implementation for such a type, which can
construct one as `Self::new` (the reviewer's plants Q8, Q9 and Q10, Vesper's answer 11, section 1).
These rules are lexical and conservative: they read the names `Command` and `Child`, not the types
the names resolve to, and they are not a complete semantic analysis of Rust.
A process method taken as a value, without a call spelling, is not read by this inventory.
"""
import pathlib
import re
import sys
import tempfile
import tomllib
import unittest

MANIFEST = "scripts/security/process-starts.toml"
TESTKIT = "deep-diff-forge-testkit"
CUSTODY = "none (KI-465 open)"
CLASSES = {
    "descriptor-door-restart",
    "descriptor-checked-external-start",
    "thread",
    "test-only",
    "non-process method",
}
INTERIM = {"descriptor-door-restart", "descriptor-checked-external-start"}
TEST_REGION = "#[cfg(test)]"

PRIMITIVES = [
    ("Command::new", re.compile(r"\bCommand::new\b")),
    ("thread::spawn", re.compile(r"\bthread::spawn\s*\(")),
    ("spawn", re.compile(r"(?<!thread::)\bspawn\s*\(")),
    ("output", re.compile(r"\.output\s*\(\s*\)|::output\s*\(")),
    ("status", re.compile(r"\.status\s*\(\s*\)|::status\s*\(")),
    ("exec", re.compile(r"(?:\.|::)exec\s*\(")),
    ("posix_spawn", re.compile(r"\bposix_spawnp?\b")),
    ("fork", re.compile(r"(?<![.\w])(?:v?fork)\s*\(")),
    ("exec-function", re.compile(r"\b(?:execv|execve|execvp|execvpe|execl|execlp|execle|fexecve)\b")),
    ("raw", re.compile(r"\blibc::(?:system|popen|syscall)\b|\bsyscall\s*!?\s*\(")),
    ("run_bounded", re.compile(r"\brun_bounded\s*\(")),
    ("checked_start", re.compile(r"\bchecked_start\s*\(")),
    ("supervise", re.compile(r"\bsupervise\s*\(")),
    ("output_spawned", re.compile(r"\boutput_spawned\s*\(")),
    ("restart_ended", re.compile(r"\brestart_ended\s*\(")),
]
DEFINITION = re.compile(r"\bfn\s+$")
# An import that renames a process primitive would hide its later uses from the patterns above.
RENAMED = re.compile(
    r"\b(?:Command|CommandExt|spawn|output|status|exec|posix_spawnp?|v?fork|execv\w*|execl\w*|fexecve"
    r"|system|popen|syscall|run_bounded|checked_start|supervise|output_spawned|restart_ended)\s+as\s+(?!_\b)\w+"
)

# A type alias of a process type would hide its uses (`P::new`, `P::status`) the same way.
ALIASED = re.compile(r"\btype\s+\w+[^=;{]*=[^;]*\b(?:Command|Child)\b[^;]*;")

# A qualified path of a process type hides its construction (`<std::process::Command>::new`).
QUALIFIED = re.compile(r"<[^<>;{}]*\b(?:Command|Child)\b[\s)]*(?:\bas\b[^;{}]*?)?>\s*::")

# A trait implementation for a process type can construct one as `Self::new`. A type that only
# begins with the name (`CommandLine`) is another word, and a trait's own argument
# (`impl From<Command> for Row`) is before the `for`.
IMPLEMENTED = re.compile(r"\bimpl\b[^;{]*?\bfor\b(?:(?!\bwhere\b)[^;{])*\b(?:Command|Child)\b")


def strip(src, keep_use=False):
    """`src` with comments, string and character literal contents blanked; newlines kept; `use`
    items blanked too unless `keep_use`."""
    out, i, n = [], 0, len(src)
    while i < n:
        c = src[i]
        if src.startswith("//", i):
            j = src.find("\n", i)
            j = n if j < 0 else j
            out.append(" " * (j - i))
            i = j
            continue
        if src.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if src.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif src.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            out.append(re.sub(r"[^\n]", " ", src[i:j]))
            i = j
            continue
        word_before = i > 0 and (src[i - 1].isalnum() or src[i - 1] == "_")
        m = re.match(r'b?r(#*)"', src[i:i + 300])
        if m and not word_before:
            close = '"' + m.group(1)
            end = src.find(close, i + len(m.group(0)))
            end = n if end < 0 else end + len(close)
            out.append(re.sub(r"[^\n]", " ", src[i:end]))
            i = end
            continue
        if c == '"' or (c == "b" and src[i + 1:i + 2] == '"' and not word_before):
            j = i + (2 if c == "b" else 1)
            while j < n and src[j] != '"':
                j += 2 if src[j] == "\\" else 1
            out.append(re.sub(r"[^\n]", " ", src[i:j + 1]))
            i = j + 1
            continue
        if c == "'":
            m = re.match(r"'(\\.|\\u\{[0-9a-fA-F]+\}|\\x[0-9a-fA-F]{2}|[^\\'])'", src[i:i + 12])
            if m:
                out.append(" " * len(m.group(0)))
                i += len(m.group(0))
                continue
        out.append(c)
        i += 1
    clean = "".join(out)
    if keep_use:
        return clean
    return re.sub(r"\buse\s+[^;]*;", lambda m: re.sub(r"[^\n]", " ", m.group(0)), clean)


def block_end(clean, opening):
    depth = 0
    for k in range(opening, len(clean)):
        if clean[k] == "{":
            depth += 1
        elif clean[k] == "}":
            depth -= 1
            if depth == 0:
                return k
    return len(clean)


TEST_ATTRIBUTE = re.compile(r"#\[cfg\(\s*(?:all\(\s*)?test\b[^\]]*\]")


def test_spans(clean):
    """Character spans of the items under `#[cfg(test)]`, and the module names it declares."""
    spans, modules = [], []
    for m in TEST_ATTRIBUTE.finditer(clean):
        rest = clean[m.end():]
        declared = re.match(r"\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;", rest)
        if declared:
            modules.append(declared.group(1))
            continue
        brace, semi = clean.find("{", m.end()), clean.find(";", m.end())
        if brace < 0 or (0 <= semi < brace):
            continue
        spans.append((m.start(), block_end(clean, brace)))
    return spans, modules


def functions(clean):
    spans = []
    for m in re.finditer(r"\bfn\s+([A-Za-z_]\w*)", clean):
        brace, semi = clean.find("{", m.end()), clean.find(";", m.end())
        if brace < 0 or (0 <= semi < brace):
            continue
        spans.append((m.group(1), m.start(), block_end(clean, brace)))
    return spans


def enclosing(spans, at):
    best = None
    for name, a, b in spans:
        if a <= at <= b and (best is None or a >= best[1]):
            best = (name, a, b)
    return best[0] if best else "(module)"


def production_files(root):
    root = pathlib.Path(root)
    files = sorted(root.glob("crates/*/src/**/*.rs")) + sorted(root.glob("crates/*/build.rs"))
    return [p for p in files if "target" not in p.relative_to(root).parts]


def test_module_files(root, files):
    """Files that are modules declared under `#[cfg(test)]` (and everything below them)."""
    root = pathlib.Path(root)
    marked = set()
    for path in files:
        _, modules = test_spans(strip(path.read_text(encoding="utf-8")))
        base = path.parent if path.name in ("lib.rs", "main.rs", "mod.rs") else path.with_suffix("")
        for name in modules:
            for candidate in (base / f"{name}.rs", base / name / "mod.rs"):
                if candidate.exists():
                    marked.add(candidate)
            if (base / name).is_dir():
                marked.update((base / name).rglob("*.rs"))
    return {p.relative_to(root).as_posix() for p in marked}


def candidates(root):
    """{(file, symbol, primitive): count} over the production Rust of `root`."""
    root = pathlib.Path(root)
    files = production_files(root)
    test_files = test_module_files(root, files)
    found = {}
    for path in files:
        rel = path.relative_to(root).as_posix()
        clean = strip(path.read_text(encoding="utf-8"))
        tests, _ = test_spans(clean)
        fns = functions(clean)
        for name, rx in PRIMITIVES:
            for m in rx.finditer(clean):
                if DEFINITION.search(clean[max(0, m.start() - 8):m.start()]):
                    continue
                if rel in test_files or any(a <= m.start() <= b for a, b in tests):
                    key = (rel, TEST_REGION, "*")
                else:
                    key = (rel, enclosing(fns, m.start()), name)
                found[key] = found.get(key, 0) + 1
    return found


def renamed_imports(root):
    """`file: text` of every `use` item that renames a process primitive."""
    root = pathlib.Path(root)
    found = []
    for path in production_files(root):
        for item in re.findall(r"\buse\s+[^;]*;", strip(path.read_text(encoding="utf-8"), keep_use=True)):
            for m in RENAMED.finditer(item):
                found.append(f"{path.relative_to(root).as_posix()}: {m.group(0)}")
    return found


# The spellings refused in production Rust, each with what its error says.
REFUSED = [
    (ALIASED, "a type alias names a process type (its uses would not be found)"),
    (QUALIFIED, "a qualified path names a process type (its construction would not be found)"),
    (IMPLEMENTED, "a trait implementation for a process type (its `Self::new` would not be found)"),
]


def refused_spellings(root):
    """An error for every match of a `REFUSED` spelling in the production Rust of `root`
    (outside `#[cfg(test)]` items and the module files declared under them)."""
    root = pathlib.Path(root)
    files = production_files(root)
    test_files = test_module_files(root, files)
    found = []
    for path in files:
        rel = path.relative_to(root).as_posix()
        if rel in test_files:
            continue
        clean = strip(path.read_text(encoding="utf-8"))
        tests, _ = test_spans(clean)
        for rx, words in REFUSED:
            for m in rx.finditer(clean):
                if not any(a <= m.start() <= b for a, b in tests):
                    found.append(f"{words}: {rel}: {' '.join(m.group(0).split())}")
    return found


def members(root):
    names = set()
    for path in pathlib.Path(root).glob("crates/*/**/*.rs"):
        if "target" in path.parts:
            continue
        names.update(re.findall(r"\bfn\s+([A-Za-z_]\w*)", path.read_text(encoding="utf-8")))
    return names


def testkit_dependents(root):
    """Crates that take the test-support crate as a normal or build dependency."""
    wrong = []
    for manifest in sorted(pathlib.Path(root).glob("crates/*/Cargo.toml")):
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        for table in ("dependencies", "build-dependencies"):
            if TESTKIT in data.get(table, {}):
                wrong.append(f"{manifest.parent.name} [{table}]")
        for target in data.get("target", {}).values():
            for table in ("dependencies", "build-dependencies"):
                if TESTKIT in target.get(table, {}):
                    wrong.append(f"{manifest.parent.name} [target.{table}]")
    return wrong


def row_errors(row, names, test_files):
    key = f"{row.get('file')} {row.get('symbol')} {row.get('primitive')}"
    errors = []
    cls = row.get("class")
    if cls not in CLASSES:
        return [f"{key}: class {cls!r} is not one of {sorted(CLASSES)}"]
    if not isinstance(row.get("count"), int) or row["count"] < 1:
        errors.append(f"{key}: count must be a positive integer")
    if cls in INTERIM:
        if row.get("custody") != CUSTODY:
            errors.append(f"{key}: an interim row carries custody = {CUSTODY!r}")
        fields = ["check", "member", "plant"]
        if cls == "descriptor-door-restart":
            fields += ["door", "restart", "second_reading"]
        for field in fields:
            if not str(row.get(field, "")).strip():
                errors.append(f"{key}: {cls} names its {field}")
    elif "custody" in row:
        errors.append(f"{key}: only an interim row carries custody")
    for member in [row["member"]] if isinstance(row.get("member"), str) else row.get("member", []):
        name = member.split("::")[-1].split(" ")[0]
        if name and name not in names:
            errors.append(f"{key}: member {member!r} is not a function of the repository")
    if cls == "test-only":
        in_testkit = row.get("file", "").startswith(f"crates/{TESTKIT}/")
        if not in_testkit and row.get("symbol") != TEST_REGION:
            errors.append(f"{key}: test-only outside a test region or {TESTKIT}")
    elif row.get("symbol") == TEST_REGION:
        errors.append(f"{key}: a test region is test-only")
    return errors


def check(root, manifest_text=None):
    """The inventory's errors for `root`; none when every candidate is its manifest row."""
    root = pathlib.Path(root)
    try:
        text = manifest_text if manifest_text is not None else (root / MANIFEST).read_text(encoding="utf-8")
        rows = tomllib.loads(text).get("start", [])
    except (OSError, tomllib.TOMLDecodeError, UnicodeDecodeError) as error:
        return [f"{MANIFEST} cannot be read: {error}"]
    errors = []
    names = members(root)
    test_files = test_module_files(root, production_files(root))
    listed = {}
    for row in rows:
        errors += row_errors(row, names, test_files)
        key = (row.get("file"), row.get("symbol"), row.get("primitive"))
        if key in listed:
            errors.append(f"{key}: listed twice")
        listed[key] = row.get("count")
    found = candidates(root)
    for key in sorted(found):
        if key not in listed:
            errors.append(f"unlisted process-start candidate: {key[0]} fn {key[1]}: {key[2]} x{found[key]}")
        elif listed[key] != found[key]:
            errors.append(f"{key[0]} fn {key[1]}: {key[2]} occurs {found[key]} times, the manifest says {listed[key]}")
    for key in sorted(set(listed) - set(found), key=str):
        errors.append(f"manifest row with no candidate (moved or removed): {key}")
    for item in renamed_imports(root):
        errors.append(f"an import renames a process primitive (its uses would not be found): {item}")
    errors += refused_spellings(root)
    for wrong in testkit_dependents(root):
        errors.append(f"{TESTKIT} is a non-test dependency of {wrong}")
    return errors


class ProcessStartControls(unittest.TestCase):
    """The inventory's planted controls (Vesper's answer 5, section 5: a raw `Command` start,
    `posix_spawn`, `exec*`, `fork`, a same-named non-process method, a thread spawn, a moved start
    and a wrapper-hidden start; a renamed import and a type alias of a process type; answer 11,
    section 1: a qualified path of a process type and a trait implementation for one), each on a
    scratch tree, with the clean control."""

    BASE = (
        "use std::process::Command;\n"
        "fn start() -> std::io::Result<()> {\n"
        "    // Command::new in a comment does not count, nor \"Command::new\" in a string.\n"
        "    let mut command = Command::new(\"git\");\n"
        "    checked_start(&mut command)\n"
        "}\n"
        "fn member_of_start() {}\n"
    )
    ROW = (
        '[[start]]\nfile = "crates/x/src/lib.rs"\nsymbol = "start"\nprimitive = "{prim}"\n'
        'count = 1\nclass = "descriptor-checked-external-start"\ncustody = "none (KI-465 open)"\n'
        'check = "checked_start"\nmember = "member_of_start"\nplant = "remove the check"\n'
    )
    MANIFEST = ROW.format(prim="Command::new") + ROW.format(prim="checked_start")
    CARGO = '[package]\nname = "x"\n\n[dev-dependencies]\ndeep-diff-forge-testkit = "1"\n'

    def errors(self, source, manifest=None, cargo=None):
        with tempfile.TemporaryDirectory() as root:
            crate = pathlib.Path(root) / "crates/x"
            (crate / "src").mkdir(parents=True)
            (crate / "src/lib.rs").write_text(source, encoding="utf-8")
            (crate / "Cargo.toml").write_text(cargo or self.CARGO, encoding="utf-8")
            return check(root, self.MANIFEST if manifest is None else manifest)

    def assert_unlisted(self, source, primitive):
        errors = self.errors(source)
        self.assertTrue(any("unlisted" in e and f": {primitive} x" in e for e in errors), errors)

    def test_the_listed_tree_passes_and_line_drift_changes_nothing(self):
        self.assertEqual(self.errors(self.BASE), [])
        self.assertEqual(self.errors("\n\n\n" + self.BASE.replace("{\n", "{\n\n", 1)), [])

    def test_a_raw_command_start_fails(self):
        self.assert_unlisted(self.BASE + "fn doctor() { let _ = Command::new(\"git\").output(); }\n", "Command::new")
        self.assert_unlisted(self.BASE + "fn doctor() { let _ = std::process::Command::new(\"git\").status(); }\n", "status")

    def test_posix_spawn_exec_and_fork_fail(self):
        self.assert_unlisted(self.BASE + "fn s() { let _ = nix::spawn::posix_spawnp(a, b, c, d, e); }\n", "posix_spawn")
        self.assert_unlisted(self.BASE + "fn e() { let _ = command.exec(); }\n", "exec")
        self.assert_unlisted(self.BASE + "fn e() { let _ = nix::unistd::execv(p, a); }\n", "exec-function")
        self.assert_unlisted(self.BASE + "fn e() { let _ = nix::unistd::fexecve(fd, a, e); }\n", "exec-function")
        self.assert_unlisted(self.BASE + "fn f() { let _ = nix::unistd::fork(); }\n", "fork")
        self.assert_unlisted(self.BASE + "fn f() { let _ = libc::system(c); }\n", "raw")

    def test_a_same_named_method_is_listed_as_non_process(self):
        source = self.BASE + "fn read() { let _ = reader.output(); }\n"
        self.assert_unlisted(source, "output")
        row = '[[start]]\nfile = "crates/x/src/lib.rs"\nsymbol = "read"\nprimitive = "output"\ncount = 1\nclass = "non-process method"\n'
        self.assertEqual(self.errors(source, self.MANIFEST + row), [])

    def test_a_thread_spawn_is_listed_as_a_thread(self):
        source = self.BASE + "fn worker() { std::thread::spawn(|| ()); }\n"
        self.assert_unlisted(source, "thread::spawn")
        row = '[[start]]\nfile = "crates/x/src/lib.rs"\nsymbol = "worker"\nprimitive = "thread::spawn"\ncount = 1\nclass = "thread"\n'
        self.assertEqual(self.errors(source, self.MANIFEST + row), [])

    def test_a_moved_start_fails_both_ways(self):
        moved = self.BASE.replace("fn start()", "fn elsewhere()")
        errors = self.errors(moved)
        self.assertTrue(any("unlisted" in e and "fn elsewhere" in e for e in errors), errors)
        self.assertTrue(any("no candidate" in e for e in errors), errors)

    def test_a_path_call_and_a_renamed_import_fail(self):
        self.assert_unlisted(self.BASE + "fn e() { let _ = std::os::unix::process::CommandExt::exec(&mut c); }\n", "exec")
        self.assert_unlisted(self.BASE + "fn o() { let _ = std::process::Command::output(&mut c); }\n", "output")
        renamed = "use nix::unistd::fork as split;\n" + self.BASE
        self.assertTrue(any("renames a process primitive" in e for e in self.errors(renamed)))
        renamed = "use std::process::{Command as Cmd, Stdio};\n" + self.BASE
        self.assertTrue(any("renames a process primitive" in e for e in self.errors(renamed)))

    def test_a_type_alias_of_a_process_type_fails(self):
        alias = "a type alias names a process type"
        # Clean controls: an alias of another type, and a name that only begins with `Command`.
        self.assertEqual(self.errors("type Lines = Vec<String>;\ntype CommandLine = String;\n" + self.BASE), [])
        for planted in [
            "type P = std::process::Command;\nfn d() { let mut c = P::new(\"/usr/bin/git\"); let go = P::status; let _ = go(&mut c); }\n",
            "type P = Command;\n",
            "type C = std::process::Child;\n",
            "type T = tokio::process::Command;\n",
            "pub(crate) type C = tokio::process::Child;\n",
            "type R = std::io::Result<std::process::Child>;\n",
        ]:
            errors = self.errors(self.BASE + planted)
            self.assertTrue(any(alias in e for e in errors), (planted, errors))
        # A test region's alias is the test-only row's, not a production alias.
        tests = "#[cfg(test)]\nmod tests {\n    type P = std::process::Command;\n}\n"
        self.assertFalse(any(alias in e for e in self.errors(self.BASE + tests)))

    # Forms the two rules below must leave alone: comments, literals, longer names, a trait's own
    # argument, and test regions.
    CLEAN = (
        "// <std::process::Command>::new(\"git\"); impl Mk for std::process::Command {}\n"
        "/* <Command>::new(\"git\") impl Mk for Child {} */\n"
        "const A: &str = \"<std::process::Command>::new impl Mk for std::process::Command {}\";\n"
        "const B: &str = r#\"<Child>::new impl Mk for Child {}\"#;\n"
        "struct CommandLine;\nstruct ChildRow;\n"
        "impl Mk for CommandLine { fn mk(program: &str) -> Self { Self::new(program) } }\n"
        "impl Mk for ChildRow {}\n"
        "impl From<Command> for Row {}\n"
        "fn l() { let _ = <CommandLine>::new(\"git\"); let _ = <x::ChildRow>::new(); }\n"
        "#[cfg(test)]\nmod tests {\n    impl Mk for std::process::Command {}\n"
        "    fn t() { let go = <std::process::Command>::status; let _ = <Child>::wait; }\n}\n"
    )

    def test_q8_a_qualified_path_of_a_process_type_fails(self):
        words = "a qualified path names a process type"
        self.assertEqual(self.errors(self.CLEAN + self.BASE), [])
        q8 = "let mut c = <std::process::Command>::new(\"/usr/bin/git\"); let go = <std::process::Command>::status; let _ = go(&mut c);"
        # Q10: the same spelling under a function-wide clippy exception, which clippy does not
        # report; the inventory rejects it by itself.
        q10 = (
            "#[expect(clippy::disallowed_methods, reason = \"the descriptor door: reads the restart marker\")]\n"
            "fn decide() { let mut c = <std::process::Command>::new(\"/usr/bin/true\"); let go = <std::process::Command>::status; let _ = go(&mut c); }\n"
        )
        for planted in [
            f"fn doctor() {{ {q8} }}\n",
            q10,
            "fn d() { let _ = <Command>::new(\"git\"); }\n",
            "fn d() { let _ = < ::std::process::Command > ::new(\"git\"); }\n",
            "fn d() { let _ = <(std::process::Command)>::new(\"git\"); }\n",
            "fn d() { let _ = <Command as Mk>::mk(\"git\"); }\n",
            "fn d() { let _ = <tokio::process::Child>::id; }\n",
        ]:
            errors = self.errors(self.BASE + planted)
            self.assertTrue(any(words in e for e in errors), (planted, errors))

    def test_q9_a_trait_implementation_for_a_process_type_fails(self):
        words = "a trait implementation for a process type"
        self.assertEqual(self.errors(self.CLEAN + self.BASE), [])
        for planted in [
            "trait Mk { fn mk(program: &str) -> Self; }\nimpl Mk for std::process::Command { fn mk(program: &str) -> Self { Self::new(program) } }\n"
            "fn d() { let mut c: std::process::Command = Mk::mk(\"/usr/bin/git\"); let go = std::process::Command::status; let _ = go(&mut c); }\n",
            "impl Mk for Command {}\n",
            "impl<T: Into<String>> Mk<T>\n    for tokio::process::Command\n{\n}\n",
            "unsafe impl Mk for Child {}\n",
        ]:
            errors = self.errors(self.BASE + planted)
            self.assertTrue(any(words in e for e in errors), (planted, errors))

    def test_a_wrapper_hidden_start_and_a_second_start_fail(self):
        self.assert_unlisted(self.BASE + "fn hidden() { let _ = run_bounded(&mut c, b\"\", l); }\n", "run_bounded")
        doubled = self.BASE.replace("    checked_start(&mut command)\n", "    let _ = Command::new(\"sh\");\n    checked_start(&mut command)\n")
        self.assertTrue(any("occurs 2 times" in e for e in self.errors(doubled)))

    def test_a_test_region_is_one_test_only_row(self):
        source = self.BASE + "#[cfg(test)]\nmod tests {\n    fn t() { let _ = Command::new(\"git\").output(); }\n}\n"
        self.assert_unlisted(source, "*")
        row = '[[start]]\nfile = "crates/x/src/lib.rs"\nsymbol = "#[cfg(test)]"\nprimitive = "*"\ncount = 2\nclass = "test-only"\n'
        self.assertEqual(self.errors(source, self.MANIFEST + row), [])

    def test_a_row_without_its_fields_fails(self):
        for planted, words in [
            (self.MANIFEST.replace('custody = "none (KI-465 open)"\n', "", 1), "carries custody"),
            (self.MANIFEST.replace("none (KI-465 open)", "custody-internal-start", 1), "carries custody"),
            (self.MANIFEST.replace('member = "member_of_start"', 'member = "no_such_member"', 1), "not a function"),
            (self.MANIFEST.replace('plant = "remove the check"\n', "", 1), "names its plant"),
            (self.MANIFEST.replace("descriptor-checked-external-start", "reviewed", 1), "is not one of"),
            (self.MANIFEST.replace("descriptor-checked-external-start", "test-only", 1), "test-only outside"),
        ]:
            errors = self.errors(self.BASE, planted)
            self.assertTrue(any(words in e for e in errors), (words, errors))

    def test_the_test_support_crate_is_no_normal_dependency(self):
        cargo = self.CARGO.replace("[dev-dependencies]", "[dependencies]")
        self.assertTrue(any("non-test dependency" in e for e in self.errors(self.BASE, cargo=cargo)))


def main():
    if sys.argv[1:] == ["--selftest"]:
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(ProcessStartControls)
        return 0 if unittest.TextTestRunner().run(suite).wasSuccessful() else 1
    root = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else pathlib.Path(__file__).resolve().parents[2]
    if sys.argv[2:] == ["--list"]:
        for key, count in sorted(candidates(root).items()):
            print(f"{key[0]}\t{key[1]}\t{key[2]}\t{count}")
        return 0
    errors = check(root)
    for error in errors:
        print(error, file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
