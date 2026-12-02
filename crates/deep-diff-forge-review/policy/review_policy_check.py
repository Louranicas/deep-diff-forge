#!/usr/bin/env python3
# Review council (pinned in deep-diff-forge-review): Parse workspace TOML and provenance JSON; check lint inheritance and source labels without pretending to detect all semantic antipatterns.
# Design/status: docs/REVIEW_COUNCIL.md#parsed-antipattern-guard
# Module index: docs/REVIEW_COUNCIL.md#cratesdeep-diff-forge-reviewpolicyreview_policy_checkpy
"""Parsed policy/manifest guard. This is not a semantic detector for every imported AP.

Design: docs/REVIEW_COUNCIL.md; vault: Implementation/Review Council.
AP-26: parse TOML/JSON, never infer Rust declarations from regex.
"""
import copy
import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import tomllib
import unittest

# The council embeds this file in the controller and runs it inside the candidate snapshot,
# so the workspace root is the working directory, never this file's own location.
ROOT = pathlib.Path.cwd().resolve()


def unique_object(items):
    result = {}
    for key, value in items:
        if key in result:
            raise ValueError(f"duplicate JSON field: {key}")
        result[key] = value
    return result


def enforcement_errors(row, workspace, clippy):
    """DDF's own enforcement claim on an imported row (anchor B-10), kept beside the verbatim import
    labels. Each piece of evidence must resolve against parsed configuration (AP-26), never text."""
    claim = row.get("ddf_enforcement")
    if claim is None:
        return []
    ident = row.get("id")
    if claim.get("state") != "ENFORCED" or not claim.get("task") or not claim.get("scope") or not claim.get("by"):
        return [f"{ident}: ddf_enforcement needs state ENFORCED, task, scope and evidence"]
    errors = []
    lints = workspace.get("workspace", {}).get("lints", {})
    methods = {entry.get("path") if isinstance(entry, dict) else entry for entry in (clippy or {}).get("disallowed-methods", [])}
    for evidence in claim["by"]:
        kind = evidence.get("kind")
        if kind == "workspace-lint":
            group, _, name = evidence.get("lint", "").partition(".")
            value = lints.get(group, {}).get(name)
            level = value.get("level") if isinstance(value, dict) else value
            if not name or level not in ("deny", "forbid"):
                errors.append(f"{ident}: workspace lint {evidence.get('lint')} is not deny")
        elif kind == "clippy-disallowed-method":
            if evidence.get("path") not in methods:
                errors.append(f"{ident}: clippy.toml does not disallow {evidence.get('path')}")
        else:
            errors.append(f"{ident}: unknown enforcement evidence kind {kind!r}")
    return errors


# Lint waivers above item level (KI-025). A crate-wide or workspace-wide waiver switches a clippy
# gate off for everything under it, so it fails this gate wherever it can stand; an item-level
# `#[expect(.., reason = "..")]` is judged by the reviewers. Where a waiver can stand, closed:
#   (a) an inner attribute `#![..]` in any `.rs` file whose path is `allow`, `expect` or `warn`, or
#       a `cfg_attr` carrying one at any depth. Admitted only: `#![expect(clippy::disallowed_methods,
#       reason = "..")]` in a file under a `tests/` directory, the effect-door rule of clippy.toml.
#   (b) a `[workspace.lints.<tool>]` entry at level `allow`.
#   (c) a member `[lints]` that is not exactly `workspace = true` (the inheritance check above).
#   (d) a clippy configuration other than the root clippy.toml's `disallowed-methods`.
LINT_LEVELS = {"allow", "expect", "warn"}
CLIPPY_KEYS = {"disallowed-methods"}
DOOR_LINT = ["clippy", ":", ":", "disallowed_methods"]
# A token scanner, not a parser: it only has to know where comments, strings and character
# literals end, so that `#![allow` inside one is not an attribute and one after it is.
TOKEN = re.compile(r"""
    (?P<space>\s+)
  | (?P<line>//[^\n]*)
  | (?P<block>/\*)
  | (?P<raw>(?:br|cr|r)(?P<hashes>\#*)")
  | (?P<str>(?:b|c)?"(?:\\.|[^"\\])*")
  | (?P<char>b?'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]{1,6}\}|.)|[^\\'\n])')
  | (?P<life>'[A-Za-z_][A-Za-z0-9_]*)
  | (?P<ident>(?:r\#)?[A-Za-z_][A-Za-z0-9_]*)
  | (?P<num>[0-9][A-Za-z0-9_.]*)
  | (?P<punct>[^\s])
""", re.VERBOSE | re.DOTALL)



def rust_tokens(text):
    """(kind, text, line) of every token outside comments; strings and characters are one token."""
    tokens, at, line = [], 0, 1
    while at < len(text):
        match = TOKEN.match(text, at)
        kind = match.lastgroup if match.lastgroup != "hashes" else "raw"
        if match.group("block"):
            depth, end = 1, at + 2
            while depth and end < len(text):
                if text.startswith("/*", end):
                    depth, end = depth + 1, end + 2
                elif text.startswith("*/", end):
                    depth, end = depth - 1, end + 2
                else:
                    end += 1
            if depth:
                raise ValueError(f"line {line}: unterminated block comment")
        elif match.group("raw"):
            close = '"' + match.group("hashes")
            end = text.find(close, match.end())
            if end < 0:
                raise ValueError(f"line {line}: unterminated raw string")
            end += len(close)
            kind = "str"
        else:
            end = match.end()
            if kind == "str" and not text[at:end].endswith('"'):
                raise ValueError(f"line {line}: unterminated string")
        if kind not in ("space", "line", "block"):
            tokens.append((kind, text[at:end], line))
        line += text.count("\n", at, end)
        at = end
    return tokens


def inner_attributes(tokens):
    """(line, tokens inside the brackets) of every `#![..]` (`#`, `!`, `[`, comments allowed between)."""
    found = []
    for i in range(len(tokens) - 2):
        if [t[1] for t in tokens[i:i + 3]] == ["#", "!", "["]:
            depth, j = 1, i + 3
            while j < len(tokens) and depth:
                depth += {"[": 1, "(": 1, "{": 1, "]": -1, ")": -1, "}": -1}.get(tokens[j][1], 0) if tokens[j][0] == "punct" else 0
                j += 1
            found.append((tokens[i][2], tokens[i + 3:j - 1]))
    return found


def is_door(path, body):
    """The one admitted inner waiver: `expect(clippy::disallowed_methods, reason = "..")` under `tests/`."""
    words = [t[1] for t in body]
    return ("tests" in pathlib.PurePosixPath(path).parts[:-1]
            and words[:2] == ["expect", "("] and words[2:6] == DOOR_LINT
            and words[6:9] == [",", "reason", "="] and len(body) > 9 and body[9][0] == "str"
            and words[10:] in ([")"], [",", ")"]))


def source_waivers(path, data):
    """Errors for the inner lint waivers of one `.rs` file (rule (a)); `data` is its bytes."""
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        return [f"{path}: not UTF-8, so its lint attributes cannot be read; a Rust source must be UTF-8"]
    # Only a file with both characters can hold `#![` with comments between its tokens.
    if "#" not in text or "!" not in text:
        return []
    try:
        tokens = rust_tokens(text)
    except ValueError as error:
        return [f"{path}: {error}; its lint attributes cannot be read"]
    errors = []
    for line, body in inner_attributes(tokens):
        name = body[0][1] if body else ""
        nested = name == "cfg_attr" and any(
            t[0] == "ident" and t[1] in LINT_LEVELS and k + 1 < len(body) and body[k + 1][1] == "("
            for k, t in enumerate(body))
        if (name in LINT_LEVELS and not is_door(path, body)) or nested:
            shown = "".join(t[1] if t[0] != "str" else '"…"' for t in body)[:120]
            errors.append(f"{path}:{line}: a crate- or module-level lint waiver #![{shown}]; only #![expect(clippy::disallowed_methods, reason = \"…\")] in a file under tests/ is admitted, and item-level waivers are judged by the reviewers")
    return errors


def candidate_files(root):
    """The files of the candidate: Git's own list in a checkout (tracked and not ignored, as the
    council's inventory), every file of the sealed snapshot otherwise (it holds nothing else)."""
    root = pathlib.Path(root)
    if (root / ".git").exists():
        listed = subprocess.run(["git", "-C", str(root), "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
                                capture_output=True, check=True).stdout
        return sorted({name for name in listed.decode("utf-8", "surrogateescape").split("\0") if name})
    names = []
    for directory, dirs, files in os.walk(root):
        dirs.sort()
        for name in files:
            names.append(str(pathlib.Path(directory, name).relative_to(root)))
    return sorted(names)


def waiver_errors(root, files):
    """Rules (a) and (d) over the candidate's files."""
    errors = []
    for name in files:
        path = pathlib.Path(root) / name
        if path.is_symlink() or not path.is_file():
            continue
        if name.endswith(".rs"):
            errors.extend(source_waivers(name, path.read_bytes()))
        elif pathlib.PurePosixPath(name).name in ("clippy.toml", ".clippy.toml") and name != "clippy.toml":
            errors.append(f"{name}: a clippy configuration other than the root clippy.toml; lint configuration is admitted only there")
    return errors


def workspace_waivers(workspace, clippy):
    """Rules (b) and (d) over the parsed root manifest and clippy.toml."""
    errors = []
    for tool, table in workspace.get("workspace", {}).get("lints", {}).items():
        for name, value in (table.items() if isinstance(table, dict) else []):
            level = value.get("level") if isinstance(value, dict) else value
            if level == "allow":
                errors.append(f"workspace.lints.{tool}.{name} is allow: a workspace-wide lint waiver")
    for key in sorted(set(clippy or {}) - CLIPPY_KEYS):
        errors.append(f"clippy.toml key {key} configures a lint; only {', '.join(sorted(CLIPPY_KEYS))} is admitted")
    return errors


def inspect(workspace, members, catalogue, clippy=None):
    errors = []
    if not members:
        errors.append("empty member inventory cannot qualify")
    lints = workspace.get("workspace", {}).get("lints", {})
    for group, name, expected in [("rust", "unsafe_code", "forbid"), ("clippy", "unwrap_in_result", "deny"), ("clippy", "panic_in_result_fn", "deny")]:
        value = lints.get(group, {}).get(name)
        level = value.get("level") if isinstance(value, dict) else value
        if level != expected:
            errors.append(f"{group}.{name} must be {expected}")
    errors.extend(workspace_waivers(workspace, clippy))
    for name, member in members:
        if member.get("lints") != {"workspace": True}:
            errors.append(f"{name}: missing inherited workspace lint boundary")
    ids = [row.get("id") for row in catalogue]
    if not ids or len(ids) != len(set(ids)):
        errors.append("empty or duplicate AP inventory")
    for row in catalogue:
        if row.get("status") != "SOURCE_REGISTER_PRESENT__HEE5_ENFORCEMENT_UNVERIFIED" or not row.get("authoritative_source") or not row.get("basis"):
            errors.append("imported AP row lost its original evidence/qualification labels")
        errors.extend(enforcement_errors(row, workspace, clippy))
    return errors


def workspace_members(root, workspace):
    """The workspace's members as its manifests state them (KI-025; lane CN round 2, row 7, and the
    closing, row 11; ruling 3, row 3): the `members` globs less `exclude`, plus the root package
    where the root manifest has `[package]`. The root entry `.` or `./` means the root package and
    is recognised before any globbing; any other expression is expanded first (one that matches
    nothing is an error, whatever its spelling simplifies to), and a match that is the root itself
    is recognised by its resolved identity. Members and exclusions are
    compared by their resolved identity inside the snapshot (the real path under its root), so two
    spellings of one member are one member and an aliased exclusion excludes. Cargo is not called:
    the checker reads the snapshot. Returns ([(name, manifest)], errors); a pattern that matches
    nothing on disk or cannot be read, a member without a manifest, the root listed without a
    `[package]`, and a member or exclusion that resolves outside the root are errors."""
    root = pathlib.Path(root).resolve()
    table = workspace.get("workspace", {})
    errors, members, seen = [], [], set()

    def inside(spelled, what):
        real = (root / spelled).resolve()
        if not real.is_relative_to(root):
            errors.append(f"workspace {what} {spelled} resolves outside the repository")
            return None
        return real

    def add(real, manifest):
        if real not in seen:
            seen.add(real)
            members.append((real.relative_to(root).as_posix() or ".", manifest))

    excluded = [real for real in (inside(path, "exclusion") for path in table.get("exclude", [])) if real]
    if "package" in workspace:
        add(root, workspace)
    def root_entry(pattern):
        if "package" not in workspace:
            errors.append(f"workspace member {pattern} is the root, whose manifest has no [package]")

    for pattern in table.get("members", []):
        # Only the spellings that need no look at the file system are the root before expansion
        # (ruling 3, row 3): `absent/..` is no match, not the root.
        if pattern in (".", "./"):
            root_entry(pattern)
            continue
        try:
            paths = sorted(root.glob(pattern))
        except ValueError:
            errors.append(f"workspace member pattern {pattern} cannot be read")
            continue
        if not paths:
            errors.append(f"workspace member {pattern} matches nothing on disk")
            continue
        for path in paths:
            real = inside(path.relative_to(root), "member")
            if real == root:
                root_entry(pattern)
                continue
            if real is None or any(real == gone or gone in real.parents for gone in excluded):
                continue
            manifest = real / "Cargo.toml"
            if not manifest.is_file():
                errors.append(f"workspace member {real.relative_to(root).as_posix()} has no Cargo.toml")
            else:
                add(real, tomllib.loads(manifest.read_text()))
    return members, errors

def main():
    workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())
    members, member_errors = workspace_members(ROOT, workspace)
    catalogue = json.loads((ROOT / "crates/deep-diff-forge-review/policy/antipatterns.json").read_text(), object_pairs_hook=unique_object)
    clippy_toml = ROOT / "clippy.toml"
    clippy = tomllib.loads(clippy_toml.read_text()) if clippy_toml.exists() else None
    errors = inspect(workspace, members, catalogue, clippy)
    errors.extend(member_errors)
    errors.extend(waiver_errors(ROOT, candidate_files(ROOT)))
    provenance = json.loads((ROOT / "review-policy/provenance.json").read_text(), object_pairs_hook=unique_object)
    for entry in provenance["files"]:
        if "destination" in entry:
            digest = hashlib.sha256((ROOT / entry["destination"]).read_bytes()).hexdigest()
            if digest != entry["sha256"]:
                errors.append("pstack reference drift: " + entry["destination"])
    report = {"schema": "deep-diff-forge.antipattern-contracts.v1", "state": "failed" if errors else "passed", "workspace_members_checked": len(members), "workspace_members": [name for name, _ in members], "advisory_catalogue_entries": len(catalogue), "semantic_detectors_qualified": 0, "ddf_enforced": sorted(row["id"] for row in catalogue if "ddf_enforcement" in row), "errors": errors}
    print(json.dumps(report, sort_keys=True))
    return 1 if errors else 0


class NegativeControls(unittest.TestCase):
    def setUp(self):
        self.workspace = {"workspace": {"lints": {"rust": {"unsafe_code": "forbid"}, "clippy": {"unwrap_in_result": "deny", "panic_in_result_fn": "deny"}}}}
        self.members = [("crate", {"lints": {"workspace": True}})]
        self.catalogue = [{"id": "AP-01", "status": "SOURCE_REGISTER_PRESENT__HEE5_ENFORCEMENT_UNVERIFIED", "authoritative_source": "pinned", "basis": "unverified"}]

    def test_valid_contract(self):
        self.assertEqual(inspect(self.workspace, self.members, self.catalogue), [])

    def test_missing_lint_inheritance_refuses(self):
        self.assertTrue(inspect(self.workspace, [("crate", {})], self.catalogue))

    def test_lint_weakening_refuses(self):
        for group, name in [("rust", "unsafe_code"), ("clippy", "unwrap_in_result"), ("clippy", "panic_in_result_fn")]:
            planted = copy.deepcopy(self.workspace)
            planted["workspace"]["lints"][group][name] = "allow"
            self.assertTrue(inspect(planted, self.members, self.catalogue))

    def test_empty_inventory_refuses(self):
        self.assertTrue(inspect(self.workspace, [], self.catalogue))
        self.assertTrue(inspect(self.workspace, self.members, []))

    def test_laundered_or_duplicate_catalogue_refuses(self):
        planted = copy.deepcopy(self.catalogue)
        planted[0]["status"] = "ENFORCED"
        self.assertTrue(inspect(self.workspace, self.members, planted))
        self.assertTrue(inspect(self.workspace, self.members, self.catalogue * 2))

    def test_enforcement_claims_must_resolve(self):
        workspace = copy.deepcopy(self.workspace)
        workspace["workspace"]["lints"]["clippy"]["allow_attributes"] = "deny"
        clippy = {"disallowed-methods": [{"path": "std::time::Instant::now", "reason": "door"}]}
        claim = {"state": "ENFORCED", "task": "B-03", "scope": "s", "by": [
            {"kind": "workspace-lint", "lint": "clippy.allow_attributes"},
            {"kind": "clippy-disallowed-method", "path": "std::time::Instant::now"}]}
        row = dict(self.catalogue[0], ddf_enforcement=claim)
        self.assertEqual(inspect(workspace, self.members, [row], clippy), [])
        self.assertTrue(inspect(self.workspace, self.members, [row], clippy), "lint not deny")
        self.assertTrue(inspect(workspace, self.members, [row], {"disallowed-methods": []}), "method not disallowed")
        self.assertTrue(inspect(workspace, self.members, [row], None), "no clippy.toml")
        for broken in [dict(claim, state="PARTIAL"), dict(claim, by=[]), dict(claim, task=""),
                       dict(claim, by=[{"kind": "comment-says-so"}])]:
            self.assertTrue(inspect(workspace, self.members, [dict(row, ddf_enforcement=broken)], clippy), broken)

    def test_duplicate_json_keys_refuse(self):
        with self.assertRaises(ValueError):
            json.loads('{"state":"hold","state":"pass"}', object_pairs_hook=unique_object)


class MembershipControls(unittest.TestCase):
    """Lane CN round 2, row 7: the members are the manifests' (Astra's fixture, CN-A-M2)."""

    LINTS = '[lints]\nworkspace = true\n'

    def tree(self, root_manifest, members):
        # The root one level inside the temporary directory, so that "outside" stays in it.
        root = pathlib.Path(self.enterContext(tempfile.TemporaryDirectory())) / "root"
        root.mkdir()
        (root / "Cargo.toml").write_text(root_manifest)
        for name, text in members.items():
            (root / name).mkdir(parents=True)
            (root / name / "Cargo.toml").write_text(text)
        return root, tomllib.loads(root_manifest)

    def root_manifest(self, extra=""):
        return ('[package]\nname = "rootapp"\nversion = "0.1.0"\n' + extra +
                '[workspace]\nmembers = ["crates/m*"]\nexclude = ["crates/misc"]\n'
                '[workspace.lints.rust]\nunsafe_code = "forbid"\n'
                '[workspace.lints.clippy]\nunwrap_in_result = "deny"\npanic_in_result_fn = "deny"\n')

    def members_of(self, root_manifest):
        root, workspace = self.tree(root_manifest, {
            "crates/member": '[package]\nname = "member"\nversion = "0.1.0"\n' + self.LINTS,
            "crates/misc": '[package]\nname = "misc"\nversion = "0.1.0"\n'})
        members, errors = workspace_members(root, workspace)
        catalogue = [{"id": "AP-01", "status": "SOURCE_REGISTER_PRESENT__HEE5_ENFORCEMENT_UNVERIFIED", "authoritative_source": "pinned", "basis": "unverified"}]
        return [name for name, _ in members], errors + inspect(workspace, members, catalogue)

    def test_an_excluded_crate_is_not_refused_for_its_lints(self):
        names, errors = self.members_of(self.root_manifest(self.LINTS))
        self.assertEqual(names, [".", "crates/member"])
        self.assertEqual(errors, [])

    def test_the_root_package_is_checked(self):
        names, errors = self.members_of(self.root_manifest())
        self.assertIn(".", names)
        self.assertEqual(errors, [".: missing inherited workspace lint boundary"])

    def test_the_root_listed_as_a_member_is_the_root_package(self):
        for spelled in ['"."', '"./"', '"crates/.."']:
            manifest = self.root_manifest(self.LINTS).replace('members = ["crates/m*"]', f'members = [{spelled}, "crates/m*"]')
            self.assertEqual(self.members_of(manifest), ([".", "crates/member"], []), spelled)
        without = self.root_manifest().replace('members = ["crates/m*"]', 'members = [".", "crates/m*"]')
        self.assertEqual(self.members_of(without)[1], [".: missing inherited workspace lint boundary"])
        root, workspace = self.tree('[workspace]\nmembers = ["."]\n', {})
        self.assertEqual(workspace_members(root, workspace), ([], ["workspace member . is the root, whose manifest has no [package]"]))

    def test_a_prefix_ending_in_dotdot_is_the_root_only_when_it_matches(self):
        # Ruling 3, row 3 (Astra CN-A-R3-M1): a member that matches nothing is no match, even when
        # its spelling simplifies to the root; a matched one is the root, recognised by identity.
        for missing in ['"absent*/.."', '"absent/.."']:
            manifest = self.root_manifest(self.LINTS).replace('members = ["crates/m*"]', f'members = [{missing}, "crates/m*"]')
            names, errors = self.members_of(manifest)
            self.assertEqual(names, [".", "crates/member"], missing)
            self.assertEqual(errors, [f"workspace member {missing.strip(chr(34))} matches nothing on disk"], missing)
        for existing in ['"crat*/.."', '"crates/.."']:
            manifest = self.root_manifest(self.LINTS).replace('members = ["crates/m*"]', f'members = [{existing}, "crates/m*"]')
            self.assertEqual(self.members_of(manifest), ([".", "crates/member"], []), existing)
        root, workspace = self.tree('[workspace]\nmembers = ["crat*/.."]\n', {"crates/member": '[package]\nname = "member"\n'})
        self.assertEqual(workspace_members(root, workspace), ([], ["workspace member crat*/.. is the root, whose manifest has no [package]"]))

    def test_two_spellings_of_one_member_are_one_member(self):
        manifest = self.root_manifest(self.LINTS).replace('members = ["crates/m*"]', 'members = ["crates/member", "crates/../crates/member"]')
        self.assertEqual(self.members_of(manifest), ([".", "crates/member"], []))

    def test_an_aliased_exclusion_excludes(self):
        manifest = self.root_manifest(self.LINTS).replace('exclude = ["crates/misc"]', 'exclude = ["crates/../crates/misc"]')
        self.assertEqual(self.members_of(manifest), ([".", "crates/member"], []))

    def test_a_member_or_exclusion_resolving_outside_is_refused(self):
        root, workspace = self.tree('[workspace]\nmembers = ["../outside"]\nexclude = ["../elsewhere"]\n', {})
        (root.parent / "outside").mkdir()
        (root.parent / "outside" / "Cargo.toml").write_text('[package]\nname = "outside"\n')
        members, errors = workspace_members(root, workspace)
        self.assertEqual(members, [])
        self.assertEqual(sorted(errors), ["workspace exclusion ../elsewhere resolves outside the repository",
                                          "workspace member ../outside resolves outside the repository"])

    def test_no_input_ends_the_checker_without_its_report(self):
        root, _ = self.tree('[workspace]\nmembers = []\n', {})
        (root / "Cargo.toml").write_text('[workspace]\nmembers = [\n')
        done = subprocess.run([sys.executable, "-I", str(pathlib.Path(__file__).resolve())], cwd=root,
                              capture_output=True, text=True, check=False)
        self.assertEqual(done.returncode, 1, done.stderr)
        report = json.loads(done.stdout)
        self.assertEqual((report["state"], report["errors"]), ("failed", ["the checker failed: TOMLDecodeError"]))

    def test_a_member_missing_on_disk_is_refused(self):
        root, workspace = self.tree('[workspace]\nmembers = ["crates/gone"]\n', {})
        self.assertEqual(workspace_members(root, workspace), ([], ["workspace member crates/gone matches nothing on disk"]))


class WaiverControls(unittest.TestCase):
    """KI-025: a lint waiver above item level fails, wherever rules (a) to (d) say it can stand."""

    def refused(self, path, text):
        errors = source_waivers(path, text.encode("utf-8") if isinstance(text, str) else text)
        self.assertTrue(errors, (path, text))
        return errors

    def admitted(self, path, text):
        self.assertEqual(source_waivers(path, text.encode("utf-8")), [], (path, text))

    def test_gap_1b_crate_expect_of_a_lint_group(self):
        self.refused("crates/x/src/lib.rs", '#![expect(clippy::all, reason = "waived")]\npub fn f() {}\n')

    def test_gap_1c_allow_that_also_allows_allow_attributes(self):
        self.refused("crates/x/src/lib.rs", "#![allow(clippy::allow_attributes, clippy::allow_attributes_without_reason, clippy::all)]\n")

    def test_gap_3b_workspace_lint_at_allow(self):
        workspace = {"workspace": {"lints": {"clippy": {"all": {"level": "allow", "priority": -1}, "unwrap_in_result": "deny"}}}}
        self.assertEqual(workspace_waivers(workspace, None), ["workspace.lints.clippy.all is allow: a workspace-wide lint waiver"])
        workspace["workspace"]["lints"]["clippy"]["all"] = "allow"
        self.assertTrue(workspace_waivers(workspace, None))
        # And through the gate's own entry point.
        base = {"workspace": {"lints": {"rust": {"unsafe_code": "forbid"}, "clippy": {"unwrap_in_result": "deny", "panic_in_result_fn": "deny", "all": "allow"}}}}
        catalogue = [{"id": "AP-01", "status": "SOURCE_REGISTER_PRESENT__HEE5_ENFORCEMENT_UNVERIFIED", "authoritative_source": "pinned", "basis": "unverified"}]
        self.assertIn("workspace.lints.clippy.all is allow: a workspace-wide lint waiver",
                      inspect(base, [("crate", {"lints": {"workspace": True}})], catalogue))

    def test_gap_4a_clippy_configuration_beyond_disallowed_methods(self):
        self.assertEqual(workspace_waivers({}, {"disallowed-methods": [], "too-many-arguments-threshold": 100}),
                         ["clippy.toml key too-many-arguments-threshold configures a lint; only disallowed-methods is admitted"])
        base = {"workspace": {"lints": {"rust": {"unsafe_code": "forbid"}, "clippy": {"unwrap_in_result": "deny", "panic_in_result_fn": "deny"}}}}
        catalogue = [{"id": "AP-01", "status": "SOURCE_REGISTER_PRESENT__HEE5_ENFORCEMENT_UNVERIFIED", "authoritative_source": "pinned", "basis": "unverified"}]
        self.assertTrue(inspect(base, [("crate", {"lints": {"workspace": True}})], catalogue,
                                {"disallowed-methods": [], "too-many-arguments-threshold": 100}))
        with tempfile.TemporaryDirectory() as root:
            for name in ["crates/x/clippy.toml", "crates/x/.clippy.toml", ".clippy.toml"]:
                (pathlib.Path(root) / name).parent.mkdir(parents=True, exist_ok=True)
                (pathlib.Path(root) / name).write_text("too-many-arguments-threshold = 100\n")
            errors = waiver_errors(root, candidate_files(root))
            self.assertEqual(len(errors), 3, errors)

    def test_every_position_and_every_level_of_an_inner_waiver(self):
        for path, text in [
            ("crates/x/src/lib.rs", "#![allow(warnings)]\n"),
            ("crates/x/src/lib.rs", "#![warn(clippy::all)]\n"),
            ("crates/x/src/lib.rs", "#![cfg_attr(all(), allow(clippy::all))]\n"),
            ("crates/x/src/lib.rs", "#![cfg_attr(all(), cfg_attr(not(miri), expect(clippy::all, reason = \"r\")))]\n"),
            ("crates/x/src/lib.rs", "# /* a comment */ ! [allow(clippy::all)]\n"),
            ("crates/x/src/lib.rs", "mod inner {\n    #![allow(clippy::all)]\n    pub fn f() {}\n}\n"),
            ("crates/x/build.rs", "#![allow(clippy::all)]\nfn main() {}\n"),
            ("crates/x/examples/e.rs", "#![allow(clippy::all)]\nfn main() {}\n"),
            ("crates/x/benches/b.rs", "#![allow(clippy::all)]\nfn main() {}\n"),
        ]:
            self.refused(path, text)

    def test_the_test_door_only_in_its_exact_form_under_tests(self):
        door = '#![expect(\n    clippy::disallowed_methods,\n    reason = "integration test: drives processes"\n)]\n'
        self.admitted("crates/x/tests/t.rs", door)
        self.admitted("crates/x/tests/t.rs", door.replace('processes"\n', 'processes",\n'))
        self.refused("crates/x/src/lib.rs", door)
        self.refused("crates/x/tests/t.rs", "#![expect(clippy::disallowed_methods)]\n")
        self.refused("crates/x/tests/t.rs", '#![expect(clippy::disallowed_methods, clippy::all, reason = "r")]\n')
        self.refused("crates/x/tests/t.rs", '#![allow(clippy::disallowed_methods, reason = "r")]\n')

    def test_item_level_and_other_inner_attributes_are_not_waivers(self):
        self.admitted("crates/x/src/lib.rs", '#[expect(clippy::too_many_lines, reason = "one table")]\nfn f() {}\n')
        self.admitted("crates/x/src/lib.rs", '#![forbid(unsafe_code)]\n#![doc = "#![allow(x)]"]\n#![cfg_attr(docsrs, feature(doc_cfg))]\n')
        self.admitted("crates/x/src/main.rs", "#!/usr/bin/env run-cargo-script\nfn main() {}\n")

    def test_hidden_in_a_raw_string_does_not_fire(self):
        self.admitted("crates/x/src/lib.rs", 'const S: &str = r#"\n#![allow(clippy::all)]\n"#;\n')
        self.admitted("crates/x/src/lib.rs", 'const S: &[u8] = br##"#![allow(warnings)] "# still"##;\n')
        self.admitted("crates/x/src/lib.rs", 'const S: &str = r#"one" #![allow(clippy::all)] two"#;\n')

    def test_hidden_in_a_block_comment_does_not_fire(self):
        self.admitted("crates/x/src/lib.rs", "/* outer /* nested */\n#![allow(clippy::all)]\n*/\nfn f() {}\n")
        self.admitted("crates/x/src/lib.rs", "// #![allow(clippy::all)]\nfn f() {}\n")

    def test_a_real_waiver_after_a_string_or_char_holding_one_fires(self):
        errors = self.refused("crates/x/src/lib.rs", 'const S: &str = "#![allow(x)] \\" still";\nconst C: char = \'"\';\nfn g<\'a>(_: &\'a str) {}\n#![allow(clippy::all)]\n')
        self.assertEqual(len(errors), 1, errors)
        self.assertTrue(errors[0].startswith("crates/x/src/lib.rs:4: "), errors)

    def test_a_source_that_is_not_utf8_or_unterminated_is_refused(self):
        self.assertIn("not UTF-8", self.refused("crates/x/src/lib.rs", b"\xff#![allow(x)]\n")[0])
        self.assertIn("unterminated", self.refused("crates/x/src/lib.rs", "#![allow(x)]\n/* open\n")[0])

    def test_stated_limit_a_crate_attribute_spelled_in_a_macro_argument_is_refused(self):
        # The reader reads tokens, not the compiled program (a stated limit): this sets no lint.
        self.refused("crates/x/src/lib.rs", "pub const TEXT: &str = stringify!(#![allow(dead_code)]);\n")

    def test_stated_limit_a_lint_attribute_spelled_in_a_doc_attribute_is_refused(self):
        # Also a stated limit: a documentation attribute that spells a lint attribute sets no lint.
        self.refused("crates/x/src/lib.rs", "#![cfg_attr(all(), doc = stringify!(allow(dead_code)))]\npub fn f() {}\n")

    def test_the_real_tree_passes(self):
        if not (ROOT / "Cargo.toml").exists():
            self.skipTest(f"skipped: no repository at {ROOT}")
        workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())
        clippy = tomllib.loads((ROOT / "clippy.toml").read_text())
        self.assertEqual(workspace_waivers(workspace, clippy), [])
        files = candidate_files(ROOT)
        self.assertGreater(sum(1 for f in files if f.endswith(".rs")), 100)
        self.assertEqual(waiver_errors(ROOT, files), [])


if __name__ == "__main__":
    if sys.argv[1:] == ["--selftest"]:
        unittest.main(argv=[sys.argv[0]])
    elif sys.argv[1:]:
        raise SystemExit("usage: review_policy_check.py [--selftest]")
    else:
        # No input ends the checker without its report (lane CN closing, row 11): an unexpected
        # exception is a failure named by its class, never its message (it could carry file content).
        try:
            CODE = main()
        except Exception as error:  # noqa: BLE001
            print(json.dumps({"schema": "deep-diff-forge.antipattern-contracts.v1", "state": "failed",
                              "errors": [f"the checker failed: {type(error).__name__}"]}, sort_keys=True))
            CODE = 1
        raise SystemExit(CODE)
