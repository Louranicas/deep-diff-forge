#!/usr/bin/env python3
# KI454 CI-ONLY MEASUREMENT (investigation MAC3, register KI-454): never merged.
"""The macOS measurement of KI-454 (council: descriptors [N] stayed open after the controller
re-started itself without them). Every line printed starts with `KI454-MEASURE`.

  facts                       the platform (Vesper's point 1)
  race   SECONDS REPEATS      the kernel-level race probe, no product code (points 1, 2, 3)
  spawnclose                  posix_spawn's close action on a descriptor that is not open
  stress BIN SECONDS REPEATS  the product's door under same-number, distinct-number, solo,
                              close-on-exec, no-trace and minimal/full trace (points 2, 3, 5, 6)
  summary DIR...              each trace directory: counts and the classification of point 5

Run with `python3 -I`. Scratch goes under $RUNNER_TEMP (else $TMPDIR) /ki454.
"""
import json
import os
import resource
import subprocess
import sys
import time

P = "KI454-MEASURE"
ROOT = os.path.join(os.environ.get("RUNNER_TEMP") or os.environ.get("TMPDIR") or "/var/tmp", "ki454")


def say(*parts):
    print(P, *parts, flush=True)


def run(argv):
    try:
        out = subprocess.run(argv, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
        return (out.stdout + out.stderr).strip()
    except (OSError, subprocess.SubprocessError) as e:
        return "unavailable: %r" % (e,)


# ---------------------------------------------------------------------------------------------
def facts():
    import platform

    say("facts python=%s" % sys.version.split()[0], "mac_ver=%r" % (platform.mac_ver(),))
    say("facts uname=%r" % (os.uname(),))
    for key in ["kern.osversion", "kern.osproductversion", "kern.version", "hw.machine", "hw.ncpu",
                "hw.model", "kern.maxfiles", "kern.maxfilesperproc"]:
        say("facts sysctl %s=%r" % (key, run(["/usr/sbin/sysctl", "-n", key])))
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    say("facts RLIMIT_NOFILE soft=%d hard=%d (this python process)" % (soft, hard))
    say("facts launchctl_maxfiles=%r" % run(["/bin/launchctl", "limit", "maxfiles"]))
    for key in sorted(os.environ):
        if key.startswith(("ImageOS", "ImageVersion", "RUNNER_", "GITHUB_RUN", "GITHUB_SHA", "GITHUB_REF")):
            say("facts env %s=%r" % (key, os.environ[key]))
    say("facts pid=%d ppid=%d" % (os.getpid(), os.getppid()))
    mine = []
    for n in range(3, 4096):
        try:
            st = os.fstat(n)
        except OSError:
            continue
        mine.append("%d:%o/%d/%d:inh=%s" % (n, st.st_mode, st.st_dev, st.st_ino, os.get_inheritable(n)))
    say("facts own_descriptors_above_2=%r" % mine)


# ---------------------------------------------------------------------------------------------
# One worker process of the race probe: holds descriptor `k` of `kind` and looks it up (or, for the
# path control, an ordinary file's path) for `seconds`; prints one JSON line.
WORKER = r"""
import json,os,socket,sys,time
k,kind,seconds,target,regular=int(sys.argv[1]),sys.argv[2],float(sys.argv[3]),sys.argv[4],sys.argv[5]
if kind=='devnull':fd=os.open('/dev/null',os.O_RDONLY)
elif kind=='pipe':fd,_w=os.pipe()
elif kind=='reg':fd=os.open(regular,os.O_RDONLY)
elif kind=='sock':a,b=socket.socketpair();fd=os.dup(a.fileno())
else:raise SystemExit('kind')
os.dup2(fd,k,inheritable=False)
if fd!=k:os.close(fd)
path=target if target!='-' else '/dev/fd/%d'%k
ok=0;errs={};t0=time.time();end=t0+seconds;first=None
while time.time()<end:
    for _ in range(500):
        try:
            os.lstat(path);ok+=1
        except OSError as e:
            errs[e.errno]=errs.get(e.errno,0)+1
            if first is None:first=round(time.time()-t0,4)
print(json.dumps({'pid':os.getpid(),'k':k,'kind':kind,'path':path,'ok':ok,'errnos':errs,'first_err_s':first,'secs':round(time.time()-t0,3)}),flush=True)
"""


def race(seconds, repeats):
    os.makedirs(ROOT, exist_ok=True)
    regular = os.path.join(ROOT, "race-regular-file")
    with open(regular, "w") as f:
        f.write("ki454")
    workers = 8
    modes = [
        # (name, [(k, kind, path-or-dash)...])
        ("same-k-devnull", [(140, "devnull", "-")] * workers),
        ("same-k-pipe", [(140, "pipe", "-")] * workers),
        ("same-k-reg", [(140, "reg", "-")] * workers),
        ("same-k-sock", [(140, "sock", "-")] * workers),
        ("same-k-mixed-kinds", [(140, ["devnull", "pipe", "reg", "sock"][i % 4], "-") for i in range(workers)]),
        ("distinct-k-devnull", [(140 + i, "devnull", "-") for i in range(workers)]),
        ("solo-devnull", [(140, "devnull", "-")]),
        ("solo-reg", [(140, "reg", "-")]),
        ("regular-path-control", [(140, "devnull", regular)] * workers),
    ]
    for rep in range(1, repeats + 1):
        for name, plan in modes:
            procs = [subprocess.Popen([sys.executable, "-I", "-c", WORKER, str(k), kind, str(seconds), path, regular],
                                      stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True)
                     for k, kind, path in plan]
            results = []
            for p in procs:
                out, _ = p.communicate()
                for line in out.splitlines():
                    try:
                        results.append(json.loads(line))
                    except ValueError:
                        pass
            looks = sum(r["ok"] + sum(r["errnos"].values()) for r in results)
            errs = {}
            for r in results:
                for e, n in r["errnos"].items():
                    errs[e] = errs.get(e, 0) + n
            failed = sum(errs.values())
            say("race rep=%d mode=%s workers=%d seconds=%s looks=%d failed=%d rate_per_million=%.3f errnos=%s per_worker=%s"
                % (rep, name, len(plan), seconds, looks, failed, (1e6 * failed / looks) if looks else 0.0,
                   json.dumps(errs, sort_keys=True),
                   json.dumps([(r["k"], r["kind"], r["ok"], r["errnos"], r["first_err_s"]) for r in results])))


# ---------------------------------------------------------------------------------------------
SPAWN_CHILD = "import os,sys\nprint('child-sees-%s'%(os.path.exists('/dev/fd/'+sys.argv[1]) and 'open' or 'closed'))"


def spawnclose():
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    say("spawnclose RLIMIT_NOFILE soft=%d hard=%d" % (soft, hard))
    for fd in (777, 20000):
        try:
            os.fstat(fd)
            say("spawnclose fd=%d is open here; skipped" % fd)
            continue
        except OSError:
            pass
        r, w = os.pipe()
        try:
            pid = os.posix_spawn(sys.executable, [sys.executable, "-I", "-c", SPAWN_CHILD, str(fd)], os.environ,
                                 file_actions=[(os.POSIX_SPAWN_CLOSE, fd), (os.POSIX_SPAWN_DUP2, w, 1)])
            os.close(w)
            out = os.read(r, 200).decode().strip()
            _, status = os.waitpid(pid, 0)
            say("spawnclose case=not-open fd=%d result=spawned child_said=%r status=%d" % (fd, out, status))
        except OSError as e:
            os.close(w)
            say("spawnclose case=not-open fd=%d result=refused errno=%d (%s)" % (fd, e.errno, os.strerror(e.errno)))
        os.close(r)
    # Control: a close action on a descriptor that IS open and inheritable.
    fd = os.open("/dev/null", os.O_RDONLY)
    os.set_inheritable(fd, True)
    r, w = os.pipe()
    try:
        pid = os.posix_spawn(sys.executable, [sys.executable, "-I", "-c", SPAWN_CHILD, str(fd)], os.environ,
                             file_actions=[(os.POSIX_SPAWN_CLOSE, fd), (os.POSIX_SPAWN_DUP2, w, 1)])
        os.close(w)
        out = os.read(r, 200).decode().strip()
        _, status = os.waitpid(pid, 0)
        say("spawnclose case=open-control fd=%d result=spawned child_said=%r status=%d" % (fd, out, status))
    except OSError as e:
        os.close(w)
        say("spawnclose case=open-control fd=%d result=refused errno=%d" % (fd, e.errno))
    os.close(r)
    # Control of the control: no close action, the inheritable descriptor reaches the child.
    r, w = os.pipe()
    pid = os.posix_spawn(sys.executable, [sys.executable, "-I", "-c", SPAWN_CHILD, str(fd)], os.environ,
                         file_actions=[(os.POSIX_SPAWN_DUP2, w, 1)])
    os.close(w)
    out = os.read(r, 200).decode().strip()
    os.waitpid(pid, 0)
    say("spawnclose case=no-close-control fd=%d child_said=%r" % (fd, out))
    os.close(r)
    os.close(fd)


# ---------------------------------------------------------------------------------------------
# One stress worker: holds `k` (inheritable or close-on-exec) and starts the controller in a loop.
STRESS_WORKER = r"""
import json,os,subprocess,sys,time
bin_,k,how,seconds=sys.argv[1],int(sys.argv[2]),sys.argv[3],float(sys.argv[4])
fd=os.open('/dev/null',os.O_RDONLY);os.dup2(fd,k,inheritable=(how=='i'))
if fd!=k:os.close(fd)
n=0;codes={};refusals=0;other=[];end=time.time()+seconds
while time.time()<end:
    p=subprocess.run([bin_,'council','import-tuicr','/nonexistent-ki454','--session','/nonexistent-ki454'],
                     stdin=subprocess.DEVNULL,capture_output=True,text=True,close_fds=False)
    n+=1;codes[p.returncode]=codes.get(p.returncode,0)+1
    if 'stayed open after the controller re-started' in p.stderr:refusals+=1
    elif len(other)<3 and 'nonexistent-ki454' not in p.stderr:other.append(p.stderr.strip()[-200:])
print(json.dumps({'pid':os.getpid(),'k':k,'how':how,'runs':n,'codes':codes,'refusals_by_stderr':refusals,'other_stderr':other}),flush=True)
"""


def stress(binary, seconds, repeats):
    workers = 8
    modes = [
        # name, trace level ('' = no trace), [(k, how)...], pressure lookers on k
        ("same-k-notrace", "", [(140, "i")] * workers, 0),
        ("same-k-minimal", "minimal", [(140, "i")] * workers, 0),
        ("same-k-full", "full", [(140, "i")] * workers, 0),
        ("distinct-k-minimal", "minimal", [(140 + i, "i") for i in range(workers)], 0),
        ("solo-minimal", "minimal", [(140, "i")], 0),
        ("cloexec-minimal", "minimal", [(140, "c")] * workers, 0),
        ("same-k-lookers-minimal", "minimal", [(140, "i")] * workers, 8),
        ("same-k-lookers-notrace", "", [(140, "i")] * workers, 8),
    ]
    for rep in range(1, repeats + 1):
        for name, level, plan, lookers in modes:
            trace = os.path.join(ROOT, "stress", "%s-%d" % (name, rep))
            os.makedirs(trace, exist_ok=True)
            env = dict(os.environ)
            for key in ("DDF_KI454_TRACE_DIR", "DDF_KI454_TRACE_LEVEL", "DDF_KI454_INJECT_FC_DROP",
                        "DDF_KI454_INJECT_RC_DROP", "DDF_COUNCIL_RESTARTED_BY"):
                env.pop(key, None)
            if level:
                env["DDF_KI454_TRACE_DIR"] = trace
                env["DDF_KI454_TRACE_LEVEL"] = level
            look = [subprocess.Popen([sys.executable, "-I", "-c", WORKER, "140", "devnull", str(seconds), "-", "-"],
                                     stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL) for _ in range(lookers)]
            procs = [subprocess.Popen([sys.executable, "-I", "-c", STRESS_WORKER, binary, str(k), how, str(seconds)],
                                      stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True, env=env)
                     for k, how in plan]
            results = []
            for p in procs:
                out, _ = p.communicate()
                for line in out.splitlines():
                    try:
                        results.append(json.loads(line))
                    except ValueError:
                        pass
            for p in look:
                p.wait()
            runs = sum(r["runs"] for r in results)
            refusals = sum(r["refusals_by_stderr"] for r in results)
            codes = {}
            for r in results:
                for c, n in r["codes"].items():
                    codes[c] = codes.get(c, 0) + n
            other = [o for r in results for o in r["other_stderr"]][:3]
            say("stress rep=%d mode=%s level=%s workers=%d lookers=%d seconds=%s runs=%d refusals_by_stderr=%d codes=%s other_stderr=%r trace_dir=%s"
                % (rep, name, level or "none", len(plan), lookers, seconds, runs, refusals,
                   json.dumps(codes, sort_keys=True), other, trace if level else "-"))
            if level:
                summary_one(trace, "stress:%s-%d" % (name, rep))


# ---------------------------------------------------------------------------------------------
def field(line, key):
    at = line.find(" %s=" % key)
    if at < 0:
        return None
    rest = line[at + len(key) + 2:]
    if rest.startswith("["):
        depth = 0
        for i, ch in enumerate(rest):
            depth += ch == "["
            depth -= ch == "]"
            if depth == 0:
                return rest[: i + 1]
    return rest.split(" ", 1)[0]


def nums(text):
    text = (text or "[]").strip("[]")
    return [int(x) for x in text.split(",") if x.strip().lstrip("-").isdigit()]


def ids_in(text):
    """`N:IDENT` pairs from a `[N:D:...;M:...]` list or `ids=[...]`."""
    out = {}
    for item in (text or "[]").strip("[]").split(";"):
        if ":" in item:
            n, _, ident = item.partition(":")
            if n.strip().isdigit():
                out[int(n)] = ident
    return out


def dkey(ident):
    """The identity part of a `D:` record that names the open file: kind/dev/ino (not flags)."""
    if not ident or not ident.startswith("D:"):
        return None
    parts = ident[2:].split("/")
    return "/".join(parts[:3])


def load(trace):
    ctl = {}
    for name in sorted(os.listdir(trace)):
        if not name.endswith(".txt"):
            continue
        with open(os.path.join(trace, name), errors="replace") as f:
            ctl[name[:-4]] = [l.rstrip("\n") for l in f]
    return ctl


def summary_one(trace, label, print_cap=40):
    ctl = load(trace)
    c = {}

    def inc(key, n=1):
        c[key] = c.get(key, 0) + n

    first_err = {}
    kept_numbers = {}
    interesting = []
    by_pid = {}
    for pid, lines in ctl.items():
        door = [l for l in lines if l.startswith(P + " door ")]
        role = "restarted" if any(" role=restarted " in l for l in door) else "first"
        by_pid[pid] = (role, lines)
        inc("controllers_" + role)
        flag = False
        for l in door:
            for n in nums(field(l, "kept")):
                kept_numbers.setdefault(role, {}).setdefault(n, 0)
                kept_numbers[role][n] += 1
            if field(l, "readdir_err") not in (None, "none"):
                inc("readdir_error_" + role)
                flag = True
            # A dropped number whose duplicate also failed is closed (most often the listing's own
            # descriptor): counted, not shown.
            if nums(field(l, "dropped")):
                inc("door_dropped_any_" + role)
            if nums(field(l, "dropped_live")):
                inc("door_dropped_live_" + role)
                flag = True
        for l in lines:
            if l.startswith(P + " fd ") and " product=dropped " in l:
                live = "live" if (field(l, "dup") or "").startswith("D:") else "closed"
                key = (role, live, field(l, "first"))
                first_err[key] = first_err.get(key, 0) + 1
            for word in ("FAIL-OPEN", "PARTIAL", "REFUSE"):
                if l.startswith("%s %s " % (P, word)):
                    inc(word + "_" + role)
                    flag = True
            if l.startswith(P + " sweep ") and field(l, "unlisted_present") not in (None, "[]"):
                inc("unlisted_present_" + role)
                flag = True
            if l.startswith(P + " prespawn ") and nums(field(l, "prespawn_new")):
                inc("prespawn_new_first")
                flag = True
            if l.startswith(P + " spawned ") and "spawn_err" in l:
                inc("spawn_error_first")
                flag = True
        if flag:
            interesting.append(pid)
    # Point 5: each re-started controller that refused, classified against its first controller.
    classes = []
    for pid, (role, lines) in by_pid.items():
        refuse = [l for l in lines if l.startswith(P + " REFUSE ")]
        if role != "restarted" or not refuse:
            continue
        by = field(refuse[0], "by")
        rc_fd = {int(field(l, "fd")): field(l, "dup") for l in lines if l.startswith(P + " fd ") and field(l, "fd")}
        fc = by_pid.get(by, (None, []))[1]
        fc_door = next((l for l in fc if l.startswith(P + " door ")), "")
        fc_fd = {int(field(l, "fd")): l for l in fc if l.startswith(P + " fd ") and field(l, "fd")}
        fc_sweep = next((l for l in fc if l.startswith(P + " sweep ")), "")
        fc_pre = next((l for l in fc if l.startswith(P + " prespawn ")), "")
        fc_listed = nums(field(fc_door, "listed"))
        fc_closes = nums(field(fc_pre, "closes"))
        fc_ids = ids_in(field(fc_pre, "ids"))
        for n in nums(field(refuse[0], "kept")):
            rc_key = dkey(rc_fd.get(n))
            fc_line = fc_fd.get(n, "")
            fc_key = dkey(field(fc_line, "dup")) or dkey(fc_ids.get(n))
            same = rc_key is not None and rc_key == fc_key
            if not fc:
                kind = "no-first-controller-trace"
            elif field(fc_door, "readdir_err") not in (None, "none"):
                kind = "partial-readdir-error"
            elif n in fc_closes:
                kind = "failed-close-action" if same else "number-reused-after-close"
            elif n in fc_listed and " product=dropped " in fc_line:
                kind = "named-but-metadata-failed(%s)" % field(fc_line, "first")
            elif n in nums(field(fc_pre, "prespawn_new")):
                kind = "newly-opened-before-spawn"
            elif n not in fc_listed and (n in nums(field(fc_sweep, "present")) or n in fc_ids):
                kind = "unlisted-but-present"
            elif fc_key is None:
                kind = "opened-only-in-restarted(or-unseen-by-first)"
            else:
                kind = "unclassified"
            classes.append("rc=%s fc=%s fd=%d class=%s identity_match=%s rc_id=%s fc_id=%s"
                           % (pid, by, n, kind, same, rc_key, fc_key))
    say("summary %s controllers=%d counts=%s" % (label, len(ctl), json.dumps(c, sort_keys=True)))
    say("summary %s dropped_first_look=%s" % (label, json.dumps({"%s:%s:%s" % k: v for k, v in sorted(first_err.items(), key=str)})))
    say("summary %s kept_numbers=%s" % (label, json.dumps({r: dict(sorted(v.items())) for r, v in kept_numbers.items()})))
    for line in classes:
        say("classify %s %s" % (label, line))
    # Print every interesting controller whole, and its partner (first <-> restarted), up to a cap.
    shown = set()
    for pid in interesting:
        role, lines = by_pid[pid]
        partners = [pid]
        door = next((l for l in lines if l.startswith(P + " door ")), "")
        if role == "restarted":
            partners.insert(0, field(door, "by"))
        else:
            for l in lines:
                if l.startswith(P + " spawned ") and field(l, "child"):
                    partners.append(field(l, "child"))
        for p in partners:
            if p in shown or p not in by_pid:
                continue
            if len(shown) >= print_cap:
                break
            shown.add(p)
            for l in by_pid[p][1]:
                say("trace %s %s" % (label, l[len(P) + 1:] if l.startswith(P) else l))
    if len(interesting) > len(shown):
        say("summary %s interesting=%d printed_controllers=%d (cap %d)" % (label, len(interesting), len(shown), print_cap))


def main():
    cmd = sys.argv[1] if len(sys.argv) > 1 else ""
    if cmd == "facts":
        facts()
    elif cmd == "race":
        race(float(sys.argv[2]), int(sys.argv[3]))
    elif cmd == "spawnclose":
        spawnclose()
    elif cmd == "stress":
        stress(sys.argv[2], float(sys.argv[3]), int(sys.argv[4]))
    elif cmd == "summary":
        for d in sys.argv[2:]:
            if os.path.isdir(d):
                summary_one(d, os.path.basename(d.rstrip("/")))
            else:
                say("summary %s missing" % d)
    else:
        print(__doc__)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
