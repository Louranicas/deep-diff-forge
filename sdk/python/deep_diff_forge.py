# Module index: docs/ARCHITECTURE.md#crates-as-built-030
"""Thin Python client for Deep-Diff-Forge's daemon protocol (JSON-RPC 2.0, one message per line).

Standard library only. Two transports speak the same protocol:

- ``StdioClient`` runs ``deep-diff-forge rpc`` and talks to it over a pipe; no daemon is needed.
- ``SocketClient`` connects to a running ``deep-diff-forge daemon`` over its Unix socket.

``review_patch`` returns the ``deep-diff-forge.review.v0`` document that
``deep-diff-forge --stdin-patch --json`` prints for the same bytes. A JSON-RPC error raises
``RpcError``, whose ``code`` is the daemon's: 4 for a patch that does not parse, 7 for a broken
input contract (``require_files``, ``require_hunks``), -32601 for an unknown method.
``diagnostics_patch`` fetches the ``deep-diff-forge.diagnostics.v0`` document page by page from a
daemon of engine protocol 3; an older daemon raises ``ProtocolTooOld``.
"""
import errno
import hashlib
import itertools
import json
import os
import selectors
import socket
import struct
import subprocess
import time

__all__ = ["RpcError", "TransportError", "ProtocolTooOld", "PagingError", "UnknownMembers", "Diagnostics",
           "StdioClient", "SocketClient"]

# The workspace version this client was released with (cli/tests/python_sdk.rs keeps it equal).
__version__ = "0.11.1"

# The daemon refuses a request line longer than this (deep_diff_forge_daemon::MAX_REQUEST_BYTES).
MAX_REQUEST_BYTES = 80 * 1024 * 1024


class RpcError(Exception):
    """A JSON-RPC error answer."""

    def __init__(self, code, message):
        super().__init__(f"{code}: {message}")
        self.code = code
        self.message = message


class TransportError(Exception):
    """The peer could not be reached, or its answer was not a valid response to the request."""


class ProtocolTooOld(Exception):
    """The daemon speaks an engine protocol older than ``method`` needs: it answered
    ``engine.initialize`` with that protocol with error 2, or the method with -32601. Nothing is
    built in its place from what the older daemon can answer."""

    def __init__(self, daemon, needed, method):
        if isinstance(daemon, int) and not isinstance(daemon, bool) and daemon >= needed:
            # It reported the protocol and still answered -32601 for the method.
            super().__init__(f"protocol too old: the daemon reported engine protocol {daemon} and does not know {method}")
        else:
            super().__init__(f"protocol too old: {method} needs engine protocol {needed}; the daemon speaks {daemon}")
        self.daemon = daemon
        self.needed = needed
        self.method = method


class PagingError(TransportError):
    """The daemon's diagnostics pages broke the paging contract: ``problem`` names how, at page
    ``pages`` (counting from 1). A fixed sentence; it holds no text of the patch."""

    def __init__(self, pages, problem):
        super().__init__(f"the daemon's diagnostics pages failed at page {pages}: {problem}")
        self.pages = pages
        self.problem = problem


class UnknownMembers(PagingError):
    """The daemon's diagnostics pages carry members this SDK does not know (a newer schema of v0,
    whose members are only added): this SDK version cannot rebuild their bytes, so the document
    cannot be checked against ``document_sha256`` and is not returned. Upgrade the SDK.
    ``members`` are their names (``tool.build``, ``diagnostics[].x``), escaped, at most 8, each
    cut to 64 characters."""

    def __init__(self, pages, members):
        TransportError.__init__(self, "the daemon's diagnostics document has members this SDK does not know ("
                                + ", ".join(members) + "): this SDK version cannot rebuild its bytes, so the "
                                "document cannot be checked against document_sha256; upgrade the SDK")
        self.pages = pages
        self.problem = "members this SDK does not know"
        self.members = members


class Diagnostics(dict):
    """A ``deep-diff-forge.diagnostics.v0`` document as a dict, members in the document's order;
    ``canonical_bytes`` is its exact bytes, what ``deep-diff-forge --stdin-patch --diagnostics
    --json`` prints (newline included), which hash to the pages' ``document_sha256``."""

    def __init__(self, document, canonical_bytes):
        super().__init__(document)
        self.canonical_bytes = canonical_bytes


# The byte form of docs/reference/diagnostics.md ("Byte form"): the escapes of a string, and the
# order of the members of each object.
_HIDDEN = ((0x00AD, 0x00AD), (0x034F, 0x034F), (0x061C, 0x061C), (0x115F, 0x1160), (0x17B4, 0x17B5),
           (0x180B, 0x180F), (0x200B, 0x200F), (0x202A, 0x202E), (0x2060, 0x206F), (0x3164, 0x3164),
           (0xFE00, 0xFE0F), (0xFEFF, 0xFEFF), (0xFFA0, 0xFFA0), (0xFFF0, 0xFFFB), (0x1BCA0, 0x1BCA3),
           (0x1D173, 0x1D17A), (0xE0000, 0xE0FFF))
_NAMED = {'"': '\\"', "\\": "\\\\", "\n": "\\n", "\r": "\\r", "\t": "\\t", "\b": "\\b", "\f": "\\f"}
_ORDER = {"tool": ("name", "version", "scorer_sha256"), "judge": ("state", "ranker_sha256"),
          "counts": ("files", "diagnostics", "agent", "person", "cut_files"), "cut": ("path", "rows_kept"),
          "diagnostic": ("key", "code", "label", "class", "path", "anchor", "side", "line", "occurrence",
                         "reading", "audience", "cases", "repairs", "not_accepted", "test_likely", "judge_sees")}


def _string(text):
    out = []
    for c in text:
        n = ord(c)
        if c in _NAMED:
            out.append(_NAMED[c])
        elif n < 0x20 or 0x7F <= n <= 0x9F or n in (0x2028, 0x2029) or any(a <= n <= b for a, b in _HIDDEN):
            units = [n] if n <= 0xFFFF else [0xD800 + ((n - 0x10000) >> 10), 0xDC00 + ((n - 0x10000) & 0x3FF)]
            out.extend("\\u%04x" % u for u in units)
        else:
            out.append(c)
    return '"' + "".join(out) + '"'


def _value(v):
    if isinstance(v, str):
        return _string(v)
    if v is None or isinstance(v, bool):
        return {None: "null", True: "true", False: "false"}[v]
    if isinstance(v, int):
        return str(v)
    return "[" + ", ".join(_value(x) for x in v) + "]"


def _object(d, kind):
    return "{" + ", ".join(_string(k) + ": " + _value(d[k]) for k in _ORDER[kind] if k in d) + "}"


def _block(items, opening, closing):
    return opening + closing if not items else opening + "\n    " + ",\n    ".join(items) + "\n  " + closing


def _diagnostics_bytes(header, cut, diagnostics, texts):
    """The document's bytes, written in the byte form from the reassembled members."""
    members = [("schema", _string(header["schema"])), ("input_sha256", _string(header["input_sha256"]))]
    members += [(k, _object(header[k], k)) for k in ("tool", "judge", "counts")]
    members.append(("cut", _block([_object(c, "cut") for c in cut], "[", "]")))
    members.append(("diagnostics", _block([_object(d, "diagnostic") for d in diagnostics], "[", "]")))
    ids = sorted(texts, key=lambda k: k.encode())
    members.append(("texts", _block([_string(k) + ": " + _string(texts[k]) for k in ids], "{", "}")))
    return ("{\n" + ",\n".join("  " + _string(k) + ": " + v for k, v in members) + "\n}\n").encode()


_SCHEMA = "deep-diff-forge.diagnostics.v0"
_KNOWN = {"": ("schema", "input_sha256", "tool", "judge", "counts", "cut", "diagnostics", "texts"),
          "tool.": _ORDER["tool"], "judge.": _ORDER["judge"], "counts.": _ORDER["counts"],
          "cut[].": _ORDER["cut"], "diagnostics[].": _ORDER["diagnostic"]}


def _shown(name):
    """A member name as an error shows it: hidden and control characters as escapes, cut to 64."""
    out = "".join(c if (_string(c) == '"' + c + '"' and c not in "\\\"") else _string(c)[1:-1] for c in name[:64])
    return out + ("..." if len(name) > 64 else "")


def _unknown_members(pages):
    """The names of the members of the pages' document that this SDK does not know, sorted, at
    most 8."""
    found = set()

    def look(prefix, value):
        if isinstance(value, dict):
            found.update(prefix + _shown(k) for k in value if k not in _KNOWN[prefix])
    first = pages[0] if isinstance(pages[0], dict) else {}
    look("", {k: v for k, v in first.items() if k != "page"})
    for member in ("tool", "judge", "counts"):
        look(member + ".", first.get(member))
    for page in pages:
        if not isinstance(page, dict):
            continue
        for member, place in (("cut", "cut[]."), ("diagnostics", "diagnostics[].")):
            for item in page.get(member) if isinstance(page.get(member), list) else []:
                look(place, item)
    return sorted(found)[:8]


def _result(response, request_id):
    """The result of a JSON-RPC 2.0 response to ``request_id``. The version, the id and the error
    object's shape are checked before anything in it is believed, errors included."""
    if not isinstance(response, dict) or response.get("jsonrpc") != "2.0":
        raise TransportError("not a JSON-RPC 2.0 response")
    # An invalid request is answered with id null (JSON-RPC 2.0 §5); one request per exchange makes
    # that error this call's, so only an error may carry it.
    null_error = "id" in response and response["id"] is None and "result" not in response
    # The id is this request's integer: Python finds True == 1 and 1.0 == 1, so the type is checked
    # too (register KI-275; the Rust client reads it as an integer).
    answered = response.get("id")
    if not (type(answered) is int and answered == request_id) and not null_error:
        raise TransportError(f"response id {answered!r} does not match {request_id}")
    if ("result" in response) == ("error" in response):
        raise TransportError("a response must have exactly one of result and error")
    if "error" in response:
        error = response["error"]
        code = error.get("code") if isinstance(error, dict) else None
        message = error.get("message") if isinstance(error, dict) else None
        if not isinstance(code, int) or isinstance(code, bool) or not isinstance(message, str):
            raise TransportError("the error has no integer code and string message")
        raise RpcError(code, message)
    return response["result"]


class _Client:
    def __init__(self):
        self._ids = itertools.count(1)

    def call(self, method, **params):
        """Call ``method`` with keyword ``params`` and return its result."""
        request_id = next(self._ids)
        line = json.dumps({"jsonrpc": "2.0", "id": request_id, "method": method, "params": params},
                          separators=(",", ":"), ensure_ascii=False)
        try:
            request = line.encode() + b"\n"
        except UnicodeEncodeError as error:
            # Python strings can hold a lone surrogate; UTF-8, and so the daemon, cannot.
            raise ValueError(f"the request holds a string that is not valid Unicode: {error.reason} "
                             f"at character {error.start}") from error
        if len(request) > MAX_REQUEST_BYTES:
            raise ValueError("request exceeds the daemon's maximum size")
        answer = self._exchange(request)
        try:
            response = json.loads(answer.decode("utf-8"))
            return _result(response, request_id)
        except TransportError as error:
            self._invalid(error)
        except (ValueError, RecursionError) as error:
            # An answer that is not UTF-8 JSON is a transport failure, as in the Rust SDK; so is
            # one nested too deeply for json.loads, which raises RecursionError, not ValueError.
            # The daemon's own errors (RpcError) pass through: the child answered properly.
            self._invalid(TransportError(f"not a valid response: {error}"))

    def _invalid(self, error):
        """Raise ``error``, the transport failure for an answer that is not a valid response."""
        raise error

    def _object(self, method, **params):
        """``call`` of a method whose result is a JSON object; any other result is an answer that
        is not a valid response to it: ``TransportError`` (register KI-274; before, the caller's
        ``.get`` or ``[...]`` raised AttributeError, KeyError or TypeError and the child lived on)."""
        result = self.call(method, **params)
        if not isinstance(result, dict):
            self._invalid(TransportError(f"the result of {method} is not an object"))
        return result

    def review_patch(self, patch, require_files=False, require_hunks=False):
        """The ``deep-diff-forge.review.v0`` document for ``patch``."""
        return self.call("diff.compute", patch=patch, require_files=require_files, require_hunks=require_hunks)

    def rank_patch(self, patch, require_files=False, require_hunks=False):
        """The sealed ``deep-diff-forge.rank.v0`` document for ``patch``: its files by review risk.

        Its ``canonical_json`` member is the document's exact bytes, what ``deep-diff-forge
        --stdin-patch --rank --json`` prints (newline included): seal or compare those, not a
        re-serialisation of the dict."""
        return self.call("diff.rank", patch=patch, require_files=require_files, require_hunks=require_hunks)

    def verify_findings(self, patch, findings, require_files=False, require_hunks=False):
        """The sealed ``deep-diff-forge.findings.v0`` verdict on ``findings`` (finding objects) for
        ``patch``: each accepted with its anchor normalised, or refused with a reason. Protocol 2.

        The findings travel as one request, so a finding holding a string UTF-8 cannot carry (a lone
        surrogate, which ``json.loads`` accepts) raises ``ValueError`` naming its index before
        anything is sent; the CLI, reading JSONL bytes, refuses such a line as ``malformed``."""
        findings = list(findings)
        for index, finding in enumerate(findings):
            try:
                json.dumps(finding, ensure_ascii=False).encode()
            except UnicodeEncodeError as error:
                raise ValueError(f"finding {index} holds a string that is not valid Unicode: {error.reason}") from error
        return self.call("findings.verify", patch=patch, findings=findings, require_files=require_files,
                         require_hunks=require_hunks)

    def methods(self):
        """Every daemon method with its params, result and protocol version."""
        methods = self._object("engine.methods").get("methods")
        if not isinstance(methods, list):
            self._invalid(TransportError("the result of engine.methods has no list of methods"))
        return methods

    def diagnostics_patch(self, patch, require_files=False, require_hunks=False, max_bytes=None):
        """The ``deep-diff-forge.diagnostics.v0`` document of ``patch`` (``diff.diagnostics``,
        engine protocol 3), fetched in pages of at most ``max_bytes`` (the daemon's default when
        None) and returned as ``Diagnostics``: the document as a dict, and its exact bytes.

        It sends ``engine.initialize`` with protocol 3 once for the call, then follows the
        cursors. A daemon that speaks an older protocol raises ``ProtocolTooOld`` (never worked
        around). The pages must keep one ``total`` and one ``document_sha256``, each must start
        where the last ended and hold a diagnostic, no cursor may come back and the cursors must
        end with the document: at most ``total`` pages (one for an empty document), ``total`` no
        more than the patch's length in bytes; otherwise ``PagingError``. The document is rebuilt
        in the documented byte form and returned only when its schema is
        ``deep-diff-forge.diagnostics.v0`` and its bytes hash to ``document_sha256``.
        A daemon's refusal raises ``RpcError`` with its message as it came: the SDK cuts nothing
        from it, and ``diff.diagnostics`` words a parse failure with where the patch failed and
        none of its text."""
        method, needed = "diff.diagnostics", 3
        try:
            daemon = self._object("engine.initialize", protocol=needed).get("protocol")
        except RpcError as error:
            if error.code != 2:
                raise
            raise ProtocolTooOld(self._object("engine.initialize").get("protocol"), needed, method) from None
        if not isinstance(daemon, int) or isinstance(daemon, bool) or daemon < needed:
            raise ProtocolTooOld(daemon, needed, method)
        params = {"patch": patch, "require_files": require_files, "require_hunks": require_hunks}
        if max_bytes is not None:
            params["max_bytes"] = max_bytes
        limit = len(patch.encode("utf-8", "surrogatepass"))
        pages, cursors, expected, total, digest = [], set(), 0, None, None
        while True:
            try:
                page = self.call(method, **params)
            except RpcError as error:
                if error.code == -32601:
                    raise ProtocolTooOld(daemon, needed, method) from None
                # Raised as the daemon worded it: diff.diagnostics names where a patch failed to
                # parse and none of its text, so the SDK reads no English here.
                raise

            def bad(problem, at=len(pages) + 1):
                return PagingError(at, problem)
            member = page.get("page") if isinstance(page, dict) else None
            numbers = [member.get(k) if isinstance(member, dict) else None for k in ("first", "count", "total")]
            sha = member.get("document_sha256") if isinstance(member, dict) else None
            if not all(isinstance(n, int) and not isinstance(n, bool) and n >= 0 for n in numbers) \
                    or not isinstance(sha, str):
                raise bad("a page has no page member of the contract")
            first, count, this_total = numbers
            held = page.get("diagnostics")
            if not isinstance(held, list) or len(held) != count:
                raise bad("a page's count is not the diagnostics it holds")
            total = this_total if total is None else total
            digest = sha if digest is None else digest
            if this_total != total:
                raise bad("total changed between pages")
            if sha != digest:
                raise bad("document_sha256 changed between pages")
            if first != expected:
                raise bad("a page does not start where the last one ended")
            if this_total > limit:
                raise bad("total is more diagnostics than the patch has bytes")
            if count == 0 and this_total > 0:
                raise bad("a page holds no diagnostic")
            expected = first + count
            if expected > this_total:
                raise bad("a page goes past total")
            cursor = member.get("next_cursor")
            if cursor is not None and not isinstance(cursor, str):
                raise bad("next_cursor is neither a string nor null")
            if cursor is None:
                if expected != this_total:
                    raise bad("the cursors ended before the document did")
                pages.append(page)
                break
            if expected == this_total:
                raise bad("the cursors did not end with the document")
            if cursor in cursors:
                raise bad("a cursor came back")
            cursors.add(cursor)
            params["cursor"] = cursor
            pages.append(page)
        members = _unknown_members(pages)
        if members:
            raise UnknownMembers(len(pages), members)
        # The checksum holds the bytes, not what they are: the schema identifier is checked as the
        # Rust client checks it (review round 1, SDK-A-M1: 0.11.1's client returned a document of
        # another schema whose checksum matched).
        if pages[0].get("schema") != _SCHEMA:
            raise PagingError(len(pages), "its schema is not " + _SCHEMA)
        try:
            cut = [c for p in pages for c in p["cut"]]
            diagnostics = [d for p in pages for d in p["diagnostics"]]
            texts = {}
            for p in pages:
                texts.update(p["texts"])
            canonical = _diagnostics_bytes(pages[0], cut, diagnostics, texts)
        except (KeyError, TypeError, AttributeError):
            raise PagingError(len(pages), "a page is not a deep-diff-forge.diagnostics.v0 page") from None
        if hashlib.sha256(canonical).hexdigest() != digest:
            raise PagingError(len(pages), "the rebuilt document does not hash to document_sha256")
        return Diagnostics(json.loads(canonical.decode("utf-8")), canonical)


class StdioClient(_Client):
    """``deep-diff-forge rpc`` as a child process; close it (or use ``with``) to end it. Each answer
    must arrive within ``timeout`` seconds, and the answer line must fit the daemon's size cap
    (``MAX_REQUEST_BYTES``, its newline counted) and be a valid response; otherwise the child is
    killed and ``TransportError`` raised, so a stuck, runaway or misbehaving child cannot hang or
    exhaust the caller. The deadline covers the write too: a child that stops reading cannot block
    a large request. An answer that arrives before the whole request is taken is returned, and the
    child, now out of step with the stream, is killed, also when it broke the pipe. A child that
    writes more than one line for one request, or a line between two calls, is out of step too:
    that call raises ``TransportError`` and the child is killed (a stray line that arrives once the
    next call has begun, while its request is written or after, is still read as that call's answer
    if its id is the request's or it is an error with id null (if it arrives before the whole
    request is taken, the child is then killed)). A program that cannot be started raises
    ``TransportError`` from the constructor. Once the client is closed or its child killed, both
    pipes are closed and every call raises ``TransportError``."""

    def __init__(self, command=("deep-diff-forge", "rpc"), timeout=30.0):
        super().__init__()
        self._timeout = timeout
        self._buffer = bytearray()
        self._ended = None
        try:
            self._process = subprocess.Popen(list(command), stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                             stderr=subprocess.DEVNULL)
        except OSError as error:
            # A missing or unrunnable program: the child could not be reached (register KI-274).
            raise TransportError(f"deep-diff-forge rpc could not be started: {error}") from error
        # Both pipes are non-blocking and driven by one selector under one deadline: a blocking
        # write of a request larger than the pipe buffer would hang on a child that stops reading,
        # before any deadline was armed.
        os.set_blocking(self._process.stdin.fileno(), False)
        os.set_blocking(self._process.stdout.fileno(), False)

    def _exchange(self, request):
        if self._ended:
            raise TransportError(f"deep-diff-forge rpc has ended: {self._ended}")
        deadline = time.monotonic() + self._timeout
        pending = memoryview(request)
        stdin, stdout = self._process.stdin.fileno(), self._process.stdout.fileno()
        # A line written before this request is no answer to it (register KI-275): before, it was
        # taken as this call's, and an error with id null was raised as this call's RpcError.
        if self._buffer or self._waiting(stdout):
            self._fail("deep-diff-forge rpc wrote a line no request asked for")
        # The buffer grows in place and only new bytes are searched, so a long answer is read in
        # time linear in its size (before, each chunk copied and rescanned the whole buffer).
        newline = self._buffer.find(b"\n")
        with selectors.DefaultSelector() as selector:
            selector.register(stdin, selectors.EVENT_WRITE)
            selector.register(stdout, selectors.EVENT_READ)
            # Read while writing, so a child that answers (or refuses) early cannot deadlock us.
            # A whole answer line ends the exchange even if part of the request is unsent.
            while newline < 0:
                if len(self._buffer) >= MAX_REQUEST_BYTES:
                    self._fail("the answer exceeds the daemon's maximum size")
                remaining = deadline - time.monotonic()
                ready = selector.select(remaining) if remaining > 0 else []
                if not ready:
                    self._fail(f"no answer within {self._timeout} s")
                for key, _ in ready:
                    if key.fd == stdin:
                        pending = self._write(selector, pending)
                        continue
                    try:
                        chunk = os.read(stdout, 1 << 16)
                    except BlockingIOError:
                        continue
                    except OSError as error:
                        self._fail(f"reading the answer of deep-diff-forge rpc failed: {error}")
                    if not chunk:
                        self._fail("deep-diff-forge rpc closed without answering")
                    scanned = len(self._buffer)
                    self._buffer += chunk
                    newline = self._buffer.find(b"\n", scanned)
        # The cap counts the newline, as the daemon's does for a request line.
        if newline + 1 > MAX_REQUEST_BYTES:
            self._fail("the answer exceeds the daemon's maximum size")
        line = bytes(self._buffer[:newline])
        del self._buffer[:newline + 1]
        if self._buffer:
            # One request, one line: bytes after the answer's newline mean the child is out of
            # step, and which line answers this request cannot be told (register KI-275).
            self._fail("deep-diff-forge rpc wrote more than one line for one request")
        if pending is None or pending:
            # It answered before taking the whole request: the unsent tail would garble the next
            # one, so the out-of-step child is killed and the next call is a TransportError.
            self._end("it answered before taking the whole request and was killed")
        return line

    def _waiting(self, stdout):
        """Whether the child has written bytes that no request has asked for yet. End of file is
        not such bytes: the exchange then reports the closed child as before."""
        with selectors.DefaultSelector() as selector:
            selector.register(stdout, selectors.EVENT_READ)
            if not selector.select(0):
                return False
        try:
            chunk = os.read(stdout, 1 << 16)
        except BlockingIOError:
            return False
        except OSError as error:
            self._fail(f"reading the answer of deep-diff-forge rpc failed: {error}")
        self._buffer += chunk
        return bool(chunk)

    def _write(self, selector, pending):
        """Write what the pipe takes of ``pending`` and return the rest: empty once it is all
        written, None once the child stopped reading (a broken pipe: the request was not taken)."""
        try:
            pending = pending[os.write(self._process.stdin.fileno(), pending):]
        except BlockingIOError:
            return pending
        except BrokenPipeError:
            # The child stopped reading: it may still answer (a refusal), or close without one.
            pending = None
        except OSError as error:
            self._fail(f"writing the request to deep-diff-forge rpc failed: {error}")
        if not pending:
            selector.unregister(self._process.stdin.fileno())
        return pending

    def _end(self, reason):
        """End the child (killed unless it already exited) and close both pipes."""
        if self._process.poll() is None:
            self._process.kill()
        self._process.wait()
        for pipe in (self._process.stdin, self._process.stdout):
            try:
                pipe.close()
            except OSError:
                pass
        self._ended = reason

    def _invalid(self, error):
        self._end("it was killed after a failed call")
        raise error

    def _fail(self, message):
        self._invalid(TransportError(message))

    def close(self):
        if self._ended:
            return
        try:
            self._process.stdin.close()
        except BrokenPipeError:
            pass
        try:
            self._process.wait(timeout=self._timeout)
        except subprocess.TimeoutExpired:
            pass
        self._end("the client was closed")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()


def _closed_by_daemon(error):
    """Whether a failed send means the daemon closed its end: a broken pipe, a reset (Linux, when
    it closed with bytes unread) or "not connected" (macOS, which Python raises as a plain
    ``OSError`` with ``errno.ENOTCONN``)."""
    return isinstance(error, (BrokenPipeError, ConnectionResetError)) or error.errno == errno.ENOTCONN


def _peer_uid(connection):
    """The effective user ID of the daemon at the other end, or None where Python cannot read it.

    Linux reads ``SO_PEERCRED`` (pid, uid, gid: a signed ``pid_t`` and two unsigned ids, so a uid
    of 2^31 or more is not read as negative); macOS reads ``LOCAL_PEERCRED`` (a ``xucred`` whose
    second field is the uid). The daemon checks its clients itself on every platform.
    """
    if hasattr(socket, "SO_PEERCRED"):
        _, uid, _ = struct.unpack("iII", connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED,
                                                              struct.calcsize("iII")))
        return uid
    if hasattr(socket, "LOCAL_PEERCRED"):
        sol_local = getattr(socket, "SOL_LOCAL", 0)
        raw = connection.getsockopt(sol_local, socket.LOCAL_PEERCRED, 256)
        return struct.unpack_from("=II", raw)[1]
    return None


class SocketClient(_Client):
    """A running ``deep-diff-forge daemon``; one connection per call, as the daemon expects. The
    whole call, connecting, sending and reading the answer, must end within ``timeout`` seconds,
    and the answer line must fit the daemon's size cap (``MAX_REQUEST_BYTES``, its newline
    counted). An answer the daemon sends before it has taken the whole request (a refusal) is
    read, not lost."""

    def __init__(self, path, timeout=30.0):
        super().__init__()
        self._path = str(path)
        self._timeout = timeout

    def _exchange(self, request):
        # A missing socket, a refused connection or a failed exchange is "could not be reached",
        # the same TransportError the stdio client raises, not a bare OSError.
        deadline = time.monotonic() + self._timeout
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
                return self._converse(connection, request, deadline)
        except socket.timeout as error:
            raise TransportError(f"no answer from the daemon at {self._path} within {self._timeout} s") from error
        except OSError as error:
            raise TransportError(f"the daemon at {self._path} could not be reached: {error}") from error

    def _converse(self, connection, request, deadline):
        def arm():
            # One deadline for the whole call: each step waits only for what is left of it. Before,
            # each step had the whole timeout, so a daemon sending a byte at a time held the caller.
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise socket.timeout("the deadline passed")
            connection.settimeout(remaining)

        arm()
        connection.connect(self._path)
        # Refuse a daemon of another user before sending it anything, as the Rust client does.
        uid = _peer_uid(connection)
        if uid is not None and uid != os.geteuid():
            raise TransportError(f"the daemon at {self._path} runs as uid {uid}, not uid {os.geteuid()}")
        # A daemon that refuses a request early (its read budget is full) answers and closes before
        # the rest arrives, so the send breaks with the answer already waiting: read it, and report
        # the broken send only when there is none (as the Rust client does). It breaks as a broken
        # pipe, a reset or "not connected" (macOS); before, "not connected" lost the answer.
        unsent, broken = memoryview(request), None
        while unsent:
            arm()
            try:
                unsent = unsent[connection.send(unsent):]
            except OSError as error:
                if not _closed_by_daemon(error):
                    raise
                broken = error
                break
        # Bytes, not text: the caller decodes under its TransportError mapping.
        answer, newline = bytearray(), -1
        while newline < 0:
            if len(answer) >= MAX_REQUEST_BYTES:
                raise TransportError("the answer exceeds the daemon's maximum size")
            arm()
            try:
                chunk = connection.recv(1 << 16)
            except OSError as error:
                # After a broken send, a receive that fails as "not connected" with nothing read is
                # the same close seen again (macOS): the send's error, the first cause, is raised.
                # A reset is raised as itself, as in 0.11.1.
                if broken is not None and not answer and error.errno == errno.ENOTCONN:
                    raise broken
                raise
            if not chunk:
                if broken is not None:
                    raise broken
                raise TransportError("the daemon closed without a complete answer")
            scanned = len(answer)
            answer += chunk
            newline = answer.find(b"\n", scanned)
        # The cap counts the newline, as the daemon's does for a request line.
        if newline + 1 > MAX_REQUEST_BYTES:
            raise TransportError("the answer exceeds the daemon's maximum size")
        return bytes(answer[:newline + 1])
