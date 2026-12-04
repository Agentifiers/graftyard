#!/usr/bin/env python3
"""capbed's driver (`run.sh`): BF-86's "one account pushing at 10 times its byte cap while another pushes normally".

    python3 tests/capbed/driver.py <front url> <bed dir> <cap bytes> <cap pushes>

Account `capb` pushes one commit of `B_KIB` random KiB a second with real git through edge 4 (no `PUSH_CAPS`) and the
run records each push's wall time. Account `capa` pushes from `CLIENTS` clients, each push `A_KIB` KiB. Rounds of
`ROUND_S` seconds run each of `KINDS` in turn, `ROUNDS` times, so drift on this machine falls on every kind alike:
  - base: capb alone;
  - onex: capb while capa pushes exactly its byte cap a minute through edge 4 (what a cap that refused the rest for
    free would leave capb);
  - capped: capb while capa offers ten times its cap through edges 0 to 3 (`PUSH_CAPS`);
  - control: capb while capa offers ten times its cap through edge 4, uncapped.
Writes <bed>/capbed.json and prints a summary. Exit 1 unless: capa's bytes in every byte window of its counter, as the
counter itself records them (`/_bed/push_state`, F298), stay within the cap plus one push; every refused capa push
names its cap and its pusher; no capb push fails outside control; and capb's push p99 over every capped round's pushes
is within 20% of the p99 over every onex round's (HOSTED=1: of every base round's, BF-86's own line). The counter's
record also names the edge isolates that pushed in each window. Tokens come from <bed>/seed.json and never reach argv
or the output. BED_TOKEN_FILE (default: `cb-bed`, the local bed's token) reads the counter.

Two machines (BF-86's hosted row, capa's clients on a second orb): `ROLE=a` runs only capa's clients and `ROLE=b` only
capb's, both from the same `START` (epoch seconds) on the same slot schedule, round i at `START + i * (ROUND_S +
GAP_S)`. Each side's clock is Cloudflare's: the driver reads the edge's `/cdn-cgi/trace` `ts` and offsets its own, so
two machines' skew does not move the rounds, and every push's `at` is on that clock. A role writes
`<bed>/capbed-<role>.json` (raw pushes, no verdict; role b also reads the counter after each capped round, so only it
needs the bed token) and its egress (`ip`, `colo`). `MERGE=1` reads both files from `<bed>` and judges them as one run.
`seed.json` for role a needs only `capa`.
"""
import hashlib, json, os, random, statistics, subprocess, sys, tempfile, threading, time, urllib.request

F, B, CAP, CAP_PUSHES = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
ROUNDS = int(os.environ.get("ROUNDS", "3"))
ROUND_S = int(os.environ.get("ROUND_S", "60"))
B_KIB = int(os.environ.get("B_KIB", "64"))
A_KIB = int(os.environ.get("A_KIB", "512"))
CLIENTS = int(os.environ.get("CLIENTS", "8"))
# Round kinds in turn. `onex` is capa pushing exactly its cap through edge 4: what capb sees from capa's load if the cap
# admitted its cap and refused the rest for free, the floor this one-process bed can reach.
KINDS = os.environ.get("KINDS", "base,onex,capped,control").split(",")
EDGES = 4
# HOSTED=1: one install's own edge for every push (no `/e<N>/` front), so capped and onex rounds both go to the capped
# edge, and capb's p99 is judged against base, BF-86's own line (`tests/m7/bf86/row.sh`, which also probes Unset).
HOSTED = os.environ.get("HOSTED") == "1"
BED = open(os.environ["BED_TOKEN_FILE"]).read().strip() if os.environ.get("BED_TOKEN_FILE") else "cb-bed"
ISOLATES, CAPASK = set(), []
ROLE = os.environ.get("ROLE", "both")
START = float(os.environ["START"]) if os.environ.get("START") else None
GAP_S = int(os.environ.get("GAP_S", "15"))
# A round that starts later than this past its slot fails the run: the sides' rounds no longer pair.
LATE_MAX = 2.0
MERGE = os.environ.get("MERGE") == "1"
seed = json.load(open(f"{B}/seed.json"))


# Cloudflare's clock less this machine's; 0 for one machine. `ts` answers whole seconds, so each read bounds the skew
# to [ts - t1, ts + 1 - t0] (t0 and t1 this machine's clock around the read); 24 reads a third of a second apart
# narrow the intersection to about the round trip.
SKEW, EGRESS = 0.0, {}
if START is not None:
    lo, hi, first = -1e9, 1e9, None
    for _ in range(24):
        t0 = time.time()
        req = urllib.request.Request(f"{F}/cdn-cgi/trace", headers={"user-agent": "graftyard-capbed/1"})
        with urllib.request.urlopen(req, timeout=20) as resp:
            body = resp.read().decode()
        t1 = time.time()
        t = dict(line.split("=", 1) for line in body.splitlines() if "=" in line)
        first = first or t
        lo, hi = max(lo, float(t["ts"]) - t1), min(hi, float(t["ts"]) + 1 - t0)
        time.sleep(0.33)
    SKEW = (lo + hi) / 2
    EGRESS = {"ip": first.get("ip"), "colo": first.get("colo"), "skew_s": round(SKEW, 3), "skew_err_s": round((hi - lo) / 2, 3)}


def now():
    return time.time() + SKEW
# capa's byte window: 60 s aligned to an offset hashed from its counter's name (`crates/wire/src/rate.rs`,
# `window_start`), so admitted bytes are summed per window, not per round.
OFF = int.from_bytes(hashlib.sha256(f"rate:account:{seed['capa']['account']}".encode()).digest()[:8], "big") % 60


def window(t):
    t = int(t)
    return (t - OFF) // 60 * 60 + OFF


def askpass(login):
    d = tempfile.mkdtemp(prefix="cb-pass-")
    t = os.path.join(d, "token")
    with open(os.open(t, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
        f.write(seed[login]["token"])
    a = os.path.join(d, "askpass.sh")
    with open(a, "w") as f:
        f.write(f"#!/bin/sh\ncase \"$1\" in Username*) echo x;; *) cat '{t}';; esac\n")
    os.chmod(a, 0o700)
    return a


def url_of(login, edge):
    path = f"{seed[login].get('login', login)}/{seed[login]['repo']}.git"
    return f"{F}/{path}" if HOSTED else f"{F}/e{edge}/{path}"


class Client:
    """One working clone of a login's repository, pushing a new random file on its own branch each time."""

    def __init__(self, login, branch, edge):
        self.login, self.branch, self.edge = login, branch, edge
        self.dir = tempfile.mkdtemp(prefix=f"cb-{login}-")
        self.env = dict(os.environ, GIT_ASKPASS=askpass(login), GIT_TERMINAL_PROMPT="0", GIT_AUTHOR_NAME="cb",
                        GIT_AUTHOR_EMAIL="cb@x", GIT_COMMITTER_NAME="cb", GIT_COMMITTER_EMAIL="cb@x",
                        # A refused push must fail, not wait out the 429's retry-after and push again. git 2.56.0 here
                        # did wait and retry with 0, its documented "off", and failed at once with 1 [measured].
                        GIT_HTTP_MAX_RETRIES="1")
        self.git("init", "-q", "-b", branch)
        self.url = url_of(login, edge)
        self.n = 0

    def git(self, *a, check=True):
        return subprocess.run(["git", "-C", self.dir, *a], env=self.env, capture_output=True, text=True, check=check)

    def push(self, kib, edge=None):
        self.n += 1
        with open(os.path.join(self.dir, f"f{self.n % 4}"), "wb") as f:
            f.write(random.randbytes(kib * 1024))
        self.git("add", "-A")
        self.git("commit", "-qm", f"{self.n}")
        url = self.url if edge is None else url_of(self.login, edge)
        t0, start = time.monotonic(), now()
        # git's curl trace without data, for the push's `server-timing` (`capask`, the counter round trips a capped push
        # waits on) and `x-graft-rate-isolate` (the edge isolate), which a test install sends on a capped push.
        trace = os.path.join(self.dir, ".trace")
        self.env["GIT_TRACE_CURL"], self.env["GIT_TRACE_CURL_NO_DATA"] = trace, "1"
        r = self.git("-c", "http.postBuffer=524288000", "push", "-q", url, f"HEAD:refs/heads/{self.branch}", "--force",
                     check=False)
        if os.path.exists(trace):
            for line in open(trace, errors="replace"):
                low = line.lower()
                if "x-graft-rate-isolate:" in low and self.login == "capa":
                    ISOLATES.add(line.strip().rsplit(" ", 1)[-1])
                if "server-timing:" in low and "capask;dur=" in low:
                    CAPASK.append(float(low.split("capask;dur=")[1].split(",")[0].split()[0]))
            os.remove(trace)
        ms = (time.monotonic() - t0) * 1000
        if r.returncode != 0:
            self.git("reset", "-q", "--hard", "HEAD~1", check=False)
        return r.returncode == 0, ms, r.stderr, start


def p99(xs):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(len(xs) * 0.99))] if xs else None


def counter_windows():
    """capa's byte windows as its counter records them: per window, the bytes and each edge isolate's share."""
    edge = F if HOSTED else f"{F}/e0"
    req = urllib.request.Request(f"{edge}/_bed/push_state?account={seed['capa']['account']}",
                                 headers={"x-bed-token": BED, "user-agent": "graftyard-capbed/1"})
    with urllib.request.urlopen(req, timeout=60) as r:
        return json.load(r)["windows"]


def run_b(stop, out):
    c = Client("capb", f"b{random.randrange(1 << 30)}", 4)
    while not stop.is_set():
        t = time.monotonic()
        ok, ms, err, at = c.push(B_KIB)
        out.append({"ok": ok, "ms": ms, "at": at, "err": err.strip()[-300:] if not ok else ""})
        stop.wait(max(0, 1 - (time.monotonic() - t)))


def run_a(stop, out, i, edge, times):
    c = Client("capa", f"a{i}-{random.randrange(1 << 30)}", edge)
    # `times` the cap a minute in all: each client pushes A_KIB every `gap` seconds.
    gap = 60 / (times * CAP / (A_KIB * 1024) / CLIENTS)
    while not stop.is_set():
        t = time.monotonic()
        ok, ms, err, at = c.push(A_KIB)
        out.append({"ok": ok, "ms": ms, "at": at, "bytes": A_KIB * 1024, "err": err})
        # `stop.wait`, not `time.sleep`: onex's gap is 120 s, and a sleep the stop cannot cut ran each onex round
        # past its slot, so capa's rounds drifted up to 117 s late on BF-86's two-orb run.
        stop.wait(max(0, gap - (time.monotonic() - t)))


def round_(kind):
    stop, b, a = threading.Event(), [], []
    ts = [threading.Thread(target=run_b, args=(stop, b))] if ROLE != "a" else []
    if kind != "base" and ROLE != "b":
        for i in range(CLIENTS):
            edge = i % EDGES if kind == "capped" else 4
            ts.append(threading.Thread(target=run_a, args=(stop, a, i, edge, 1 if kind == "onex" else 10)))
    for t in ts:
        t.start()
    time.sleep(ROUND_S)
    stop.set()
    for t in ts:
        t.join()
    return b, a


def row_of(r, kind, b, a, counter):
    """One round's row from capb's pushes `b`, capa's `a`, and the counter's windows the round touched."""
    okb = [x["ms"] for x in b if x["ok"]]
    row = {"round": r, "kind": kind, "b_pushes": len(b), "b_failed": sum(not x["ok"] for x in b),
           "b_p50": statistics.median(okb) if okb else None, "b_p99": p99(okb),
           "a_offered": sum(x["bytes"] for x in a), "a_admitted": sum(x["bytes"] for x in a if x["ok"]),
           "a_pushes": len(a), "a_refused": sum(not x["ok"] for x in a),
           "b_errors": [x["err"] for x in b if not x["ok"]][:3], "b_ms": [round(x) for x in okb],
           "b_at": [(round(x["at"], 3), round(x["ms"])) for x in b],
           "a_at": [(round(x["at"], 3), round(x["ms"]), x["ok"]) for x in a]}
    refused = [x["err"] for x in a if not x["ok"]]
    capa = seed["capa"].get("login", "capa")
    row["a_refusals_named"] = sum(("push cap" in e or "Push refused" in e) and capa in e for e in refused)
    row["a_refusal_sample"] = next(iter(refused), "")[-400:]
    # Every refusal that names no cap, whole: BF-86's hosted row lost its one such text to the sample (F298).
    row["a_unnamed"] = [e[-1500:] for e in refused if not (("push cap" in e or "Push refused" in e) and capa in e)]
    # Admitted bytes per capa window, by when each push began (the edge checks the window at its start). Only a
    # capped round's pushes count against the window (edge 4 has no cap, and base has no capa), so a window the
    # round covers in part holds at most what the whole window would.
    per = {}
    for x in a:
        if x["ok"]:
            per[window(x["at"])] = per.get(window(x["at"]), 0) + x["bytes"]
    row["a_admitted_windows"] = [v for _, v in sorted(per.items())]
    row["a_admitted_per_min"] = max(row["a_admitted_windows"], default=0)
    row["a_refused_bytes"] = sum("a minute" in x["err"] for x in a if not x["ok"])
    row["a_refused_pushes"] = sum("in flight" in x["err"] for x in a if not x["ok"])
    # The early answer (`push-caps`): how many refusals still carry git's `[remote rejected]` line, which an answer
    # the client's curl loses to a reset drops (`README.md`, "wrangler dev is not the product here").
    row["a_rejected_lines"] = sum("[remote rejected]" in x["err"] for x in a if not x["ok"])
    if kind == "capped":
        row["counter_windows"] = counter
    return row


def counter_after(kind, a, t0):
    """The counter's own record of the windows a capped round touched (each push's admission window, or every window
    of the round's span on a machine without capa's pushes), read once its pushes ended and were trued up."""
    if kind != "capped" or ROLE == "a":
        return None
    time.sleep(3)
    seen = {window(x["at"]) for x in a} or {window(t) for t in range(int(t0), int(t0) + ROUND_S + 1)}
    return [w for w in counter_windows() if w["window"] in seen]


rounds = []
if MERGE:
    # Both machines' raw rounds, paired by slot: capb's from `capbed-b.json`, capa's from `capbed-a.json`.
    sides = {r: json.load(open(f"{B}/capbed-{r}.json")) for r in ("a", "b")}
    assert [(x["round"], x["kind"]) for x in sides["a"]["rounds"]] == [(x["round"], x["kind"]) for x in
                                                                       sides["b"]["rounds"]], "the sides' slots differ"
    for xa, xb in zip(sides["a"]["rounds"], sides["b"]["rounds"]):
        row = row_of(xb["round"], xb["kind"], xb["b"], xa["a"], xb["counter"])
        row["start"] = {"a": xa["start"], "b": xb["start"]}
        row["late_s"] = {"a": xa.get("late_s", 0), "b": xb.get("late_s", 0)}
        rounds.append(row)
    KINDS = list(dict.fromkeys(x["kind"] for x in rounds))
    CAPASK.extend(sides["a"]["capask"])
    ISOLATES.update(sides["a"]["isolates"])
else:
    # Each client's first push carries its whole history; warm both repositories first so rounds time only new commits.
    if ROLE != "a":
        Client("capb", "warm", 4).push(B_KIB)
    if ROLE != "b":
        Client("capa", "warm", 4).push(A_KIB)
    raw, slot = [], 0
    for r in range(ROUNDS):
        for kind in KINDS:
            if START is not None:
                at = START + slot * (ROUND_S + GAP_S)
                if slot == 0 and now() > at + 1:
                    sys.exit(f"slot 0 was due at {at:.0f}, {now() - at:.1f} s ago: START is too soon")
                # A round that ran past its gap starts its successor late on this machine only; recorded as `late_s`.
                time.sleep(max(0, at - now()))
                late = max(0.0, now() - at)
            slot += 1
            t0 = now()
            b, a = round_(kind)
            counter = counter_after(kind, a, t0)
            raw.append({"round": r, "kind": kind, "start": round(t0, 3), "late_s": round(late, 3) if START else 0,
                        "b": b, "a": a, "counter": counter})
            row = row_of(r, kind, b, a, counter)
            rounds.append(row)
            bulky = ("a_refusal_sample", "a_unnamed", "b_errors", "b_ms", "b_at", "a_at")
            print(json.dumps({k: v for k, v in row.items() if k not in bulky}), flush=True)
    late = [(x["kind"], x["late_s"]) for x in raw if x["late_s"] > LATE_MAX]
    if ROLE != "both":
        json.dump({"role": ROLE, "egress": EGRESS, "capask": CAPASK, "isolates": sorted(ISOLATES), "rounds": raw},
                  open(f"{B}/capbed-{ROLE}.json", "w"))
        print(json.dumps({"role": ROLE, "egress": EGRESS, "slots": slot, "wrote": f"capbed-{ROLE}.json",
                          "late": late}))
        sys.exit(1 if late else 0)

def overlap(rounds):
    """Per kind, capb's pushes by how many admitted and refused capa pushes overlapped them in time: the count and the
    slowest, so a tail reads as the capa traffic it met (`tests/m7/results/bf86-caps.md`, "Reading")."""
    out = {}
    for x in rounds:
        a = [(at, at + ms / 1000, ok) for at, ms, ok in x["a_at"]]
        for at, ms in x["b_at"]:
            if ms is None:
                continue
            end = at + ms / 1000
            adm = sum(ok and s < end and e > at for s, e, ok in a)
            ref = sum(not ok and s < end and e > at for s, e, ok in a)
            k = f"{x['kind']} admitted={adm} refused={'0' if ref == 0 else '1-4' if ref < 5 else '5+'}"
            n, worst = out.get(k, (0, 0))
            out[k] = (n + 1, max(worst, ms))
    return {k: {"n": n, "slowest_ms": w} for k, (n, w) in sorted(out.items())}


# A round holds about 60 capb pushes, so its own p99 is its slowest push; the p99 the pass line reads pools every
# round of a kind (about 300 pushes at ROUNDS=5).
pooled = {k: [m for x in rounds if x["kind"] == k for m in x["b_ms"]] for k in KINDS}
# F298: a push is admitted only while its window, reservations included, is under the cap, so a window holds at most
# the cap plus one push, whatever the isolates. One push is its whole body as the edge read it, as the counter records
# it: usually A_KIB plus framing, but a client whose first push was refused cannot reset past its root commit, so its
# next push carries both commits. Each window is judged against the cap plus its own largest push.
bound = CAP + A_KIB * 1024
cw = [w for x in rounds if x["kind"] == "capped" for w in x.get("counter_windows", [])]
summary = {
    "egress": {r: sides[r]["egress"] for r in sides} if MERGE else None,
    # Hypothesis (c): where the pooled p99 sits among each kind's pushes (1 is the slowest), and the slowest three.
    "p99_rank": {k: len(v) - min(len(v) - 1, int(len(v) * 0.99)) for k, v in pooled.items() if v},
    "slowest3": {k: sorted(v)[-3:] for k, v in pooled.items()},
    "p95": {k: sorted(v)[int(len(v) * 0.95)] if v else None for k, v in pooled.items()},
    "overlap": overlap(rounds),
    "cap_bytes": CAP, "cap_pushes": CAP_PUSHES, "push_bytes": A_KIB * 1024, "bound_one_push": bound,
    "counter_windows": [{"used": w["used"], "largest": w.get("largest"), "isolates": len(w["isolates"])} for w in cw],
    "capask_ms": sorted(CAPASK)[len(CAPASK) // 2] if CAPASK else None,
    "capask_p90_ms": sorted(CAPASK)[int(len(CAPASK) * 0.9)] if CAPASK else None,
    "isolates_by_header": len(ISOLATES),
    "pushes": {k: len(v) for k, v in pooled.items()},
    "p50": {k: statistics.median(v) if v else None for k, v in pooled.items()},
    "p99": {k: p99(v) for k, v in pooled.items()},
    "round_p99": {k: [round(x["b_p99"] or 0) for x in rounds if x["kind"] == k] for k in pooled},
    "capped_offered_per_min": [x["a_offered"] * 60 / ROUND_S for x in rounds if x["kind"] == "capped"],
    "capped_admitted_windows": [x["a_admitted_windows"] for x in rounds if x["kind"] == "capped"],
    "capped_admitted_per_min": [x["a_admitted_per_min"] for x in rounds if x["kind"] == "capped"],
    "control_admitted_per_round": [x["a_admitted"] for x in rounds if x["kind"] == "control"],
    "refused_by": {"bytes": sum(x["a_refused_bytes"] for x in rounds),
                   "pushes": sum(x["a_refused_pushes"] for x in rounds)},
    "b_failed": sum(x["b_failed"] for x in rounds),
    "a_refused": sum(x["a_refused"] for x in rounds if x["kind"] == "capped"),
    "a_refusals_named": sum(x["a_refusals_named"] for x in rounds if x["kind"] == "capped"),
    "a_rejected_lines": sum(x["a_rejected_lines"] for x in rounds if x["kind"] == "capped"),
    "refusal_sample": next((x["a_refusal_sample"] for x in rounds if x["kind"] == "capped" and x["a_refusal_sample"]),
                           ""),
    "b_errors": [e for x in rounds for e in x["b_errors"]][:5],
}
fails = []
if MERGE:
    for x in rounds:
        for side, late in x["late_s"].items():
            if late > LATE_MAX:
                fails.append(f"side {side}'s {x['kind']} round {x['round']} started {late:.1f} s past its slot")
# capb failures count in the rounds the cap is judged by; control is capa uncapped, for comparison only.
judged = sum(x["b_failed"] for x in rounds if x["kind"] != "control")
if judged:
    fails.append(f"{judged} capb pushes failed outside control")
if not cw:
    fails.append("no capped window in the counter's record")
over = [w for w in cw if w["used"] > CAP + (w.get("largest") or 0)]
if over:
    fails.append(f"capa's counter holds a window past the cap plus one push: {[(w['used'], w.get('largest')) for w in over]}")
# `capped_admitted_windows` stays as the driver's own count, for the record only: it buckets each push by when the
# client started it, at A_KIB each, so a push started just before a window's edge lands in the next one at the counter.
if summary["a_refused"] == 0:
    fails.append("capa was never refused at ten times its cap")
if summary["a_refusals_named"] != summary["a_refused"]:
    fails.append(f"{summary['a_refused'] - summary['a_refusals_named']} capa refusals did not name the cap and capa")
# BF-86's line is capb's p99 within 20% of base. One workerd process runs every script of this bed on one thread, so
# capa's admitted pushes alone (onex) slow capb past it [measured: README]; the bed judges what the cap controls, capb's
# p99 within 20% of onex's, and prints the ratio to base for the hosted row.
summary["capped_over_base"] = summary["p99"]["capped"] / summary["p99"]["base"] if summary["p99"].get("base") else None
if HOSTED:
    # The hosted row judges BF-86's own line (caps-plan.md): capb's p99 over every capped round within 20% of base.
    if summary["capped_over_base"] is None or summary["capped_over_base"] > 1.2:
        fails.append("capb's push p99 under capped load is past 120% of base")
elif summary["p99"].get("onex") and summary["p99"]["capped"] > 1.2 * summary["p99"]["onex"]:
    fails.append("capb's push p99 under capped load is past 120% of onex")
summary["fails"] = fails
json.dump({"rounds": rounds, "summary": summary}, open(f"{B}/capbed.json", "w"), indent=1)
print(json.dumps(summary, indent=1))
print("PASS" if not fails else "FAIL: " + "; ".join(fails))
sys.exit(1 if fails else 0)
