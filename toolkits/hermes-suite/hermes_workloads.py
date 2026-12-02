"""Suite hermes-short v1.0.0: eight real-Hermes agentic workloads against one OpenAI-compatible endpoint (isolated HERMES_HOME, Windows).

usage: python -X utf8 -I hermes_workloads.py --tag T --home <workspace>/hh-ib --port P --key-file F --model ALIAS [--reps 2] [--tasks a,b,...] [--ctx 131072]
Eight workloads: repo investigation, bugfix, multistep csv, memory recall, long-context needle, planning with files, structured output, error recovery.
Each in its own scratch dir, same toolsets (terminal,file), same context window, programmatic success check.
Per run: wall time, full session row + message trail from state.db (truncated strings), server cache rows polled at ~1.4 Hz.
Raw -> <workspace>/study/results/hermes-<tag>.jsonl. The key is read from a file, passed only via env, never printed or stored.
"""
import argparse, json, os, random, re, shutil, sqlite3, subprocess, sys, threading, time, hashlib, csv, urllib.request

ap = argparse.ArgumentParser()
ap.add_argument("--tag", required=True); ap.add_argument("--home", required=True); ap.add_argument("--port", type=int, default=0)
ap.add_argument("--key-file", default=None); ap.add_argument("--model", default="bench"); ap.add_argument("--reps", type=int, default=2)
ap.add_argument("--tasks", default="repo,bugfix,csvreport,memory,needle,planning,structured,recovery"); ap.add_argument("--timeout", type=int, default=720)
ap.add_argument("--ctx", type=int, default=131072); ap.add_argument("--max-turns", type=int, default=30)
ap.add_argument("--base-url", default=None, help="OpenAI-compatible base URL including /v1 (default http://127.0.0.1:<port>/v1)")
ap.add_argument("--out-dir", default="results"); ap.add_argument("--work-dir", default="hh-work"); ap.add_argument("--selftest", action="store_true", help="no model: prove every fixture is solvable and every checker rejects an untouched dir")
A = ap.parse_args()
SUITE = {"id": "hermes-short", "version": "1.0.0"}
BASE = (A.base_url or f"http://127.0.0.1:{A.port}/v1").rstrip("/")
WORKROOT = os.path.abspath(A.work_dir)
OUT = os.path.join(os.path.abspath(A.out_dir), f"hermes-{A.tag}.jsonl"); WORK = os.path.join(WORKROOT, A.tag)
KEY = open(A.key_file).read().strip() if A.key_file else ""
HERMES = shutil.which("hermes") or shutil.which("hermes.exe")
MEMORY_FACT = {"window": "Thursdays 02:15 UTC", "alias": "pager-heron"}


def rec(**kw):
    kw["ts"] = time.time(); kw["tag"] = A.tag
    open(OUT, "a", encoding="utf-8").write(json.dumps(kw, ensure_ascii=False) + "\n")


def metrics_rows():
    try:
        r = urllib.request.Request((BASE[:-3] if BASE.endswith("/v1") else BASE) + "/metrics", headers={"Authorization": "Bearer " + KEY})   # optional endpoint: no rows => cache reuse is reported UNAVAILABLE
        return json.load(urllib.request.urlopen(r, timeout=5)).get("requests") or []
    except Exception:
        return None


class Poller(threading.Thread):
    def __init__(self): super().__init__(daemon=True); self.rows = {}; self.stop_ev = threading.Event()
    def run(self):
        while not self.stop_ev.is_set():
            for x in metrics_rows() or []: self.rows[(x.get("time"), x.get("prompt_tokens"))] = x
            self.stop_ev.wait(0.7)


def w(p, s):
    os.makedirs(os.path.dirname(p), exist_ok=True); open(p, "w", encoding="utf-8", newline="\n").write(s)


# ---------------- fixtures + checkers: fx(d, seed) -> (truth, prompt); ck(d, truth) -> bool ----------------
def fx_repo(d, seed):
    rng = random.Random(seed); mods = ["net/http", "net/dns", "store/cache", "store/db", "jobs/queue", "jobs/cron", "util/text", "util/time", "api/users", "api/orders", "api/health", "cli/main"]
    w(d + r"\acme\__init__.py", ""); w(d + r"\acme\net\retry.py", "import time\n\ndef retry_with_backoff(fn, tries=3, base=0.1):\n    for i in range(tries):\n        try:\n            return fn()\n        except Exception:\n            time.sleep(base * 2 ** i)\n    raise RuntimeError('exhausted')\n")
    to = rng.randint(21, 89); w(d + r"\acme\config\defaults.py", f"HTTP_TIMEOUT_S = {to}\nMAX_CONNECTIONS = {rng.randint(5, 40)}\nUSER_AGENT = 'acme/1'\n")
    callers = sorted(rng.sample(["acme/" + m + ".py" for m in mods], 3))
    for m in mods:
        rel = "acme/" + m + ".py"; body = f"# {m}\nfrom acme.config.defaults import MAX_CONNECTIONS\n\ndef handle_{m.replace('/', '_')}(x):\n    return x * {rng.randint(2, 9)}\n"
        if rel in callers: body += "\nfrom acme.net.retry import retry_with_backoff\n\ndef robust(fn):\n    return retry_with_backoff(fn)\n"
        elif rng.random() < .3: body += "\n# TODO: use a retry helper here someday (not retry_with_backoff yet)\n"
        w(d + "\\" + rel.replace("/", "\\"), body)
    w(d + r"\tests\test_retry_stub.py", "def retry_backoff_stub(fn):\n    return fn()\n")
    return {"def": "acme/net/retry.py", "callers": callers, "timeout": to}, (
        f"Investigate the Python repository at {d}. Find (1) the file that DEFINES the function retry_with_backoff, (2) every other file that CALLS or imports it (not mentions in comments, not similarly named stubs), "
        f"and (3) the default value of HTTP_TIMEOUT_S. Write {d}\\answer.json as JSON with keys \"defined_in\" (path relative to the repo, forward slashes), \"callers\" (sorted list of relative paths) and \"timeout\" (integer).")
def ck_repo(d, t):
    try: a = json.load(open(d + r"\answer.json")); return a["defined_in"].replace("\\", "/") == t["def"] and sorted(x.replace("\\", "/") for x in a["callers"]) == t["callers"] and int(a["timeout"]) == t["timeout"]
    except Exception: return False


def fx_bugfix(d, seed):
    w(d + r"\pkg\__init__.py", ""); w(d + r"\pkg\stats.py", "def mean(xs):\n    return sum(xs) / len(xs)\n\ndef window_max(xs, k):\n    out = []\n    for i in range(len(xs) - k):\n        out.append(max(xs[i:i + k]))\n    return out\n\ndef clamp(x, lo, hi):\n    return max(lo, min(x, hi))\n")
    w(d + r"\pkg\text.py", "def slugify(s):\n    return '-'.join(s.lower().split())\n\ndef truncate(s, n):\n    return s if len(s) <= n else s[:n - 3] + '...'\n")
    t = ("from pkg.stats import mean, window_max, clamp\nfrom pkg.text import slugify, truncate\n\ndef test_mean(): assert mean([1, 2, 3]) == 2\n"
         "def test_window_max(): assert window_max([1, 3, 2, 5, 4], 2) == [3, 3, 5, 5]\ndef test_clamp(): assert clamp(5, 0, 3) == 3 and clamp(-1, 0, 3) == 0\n"
         "def test_slug(): assert slugify('Hello  World') == 'hello-world'\ndef test_trunc(): assert truncate('abcdefghij', 8) == 'abcde...'\n")
    w(d + r"\test_all.py", t); return {"h": hashlib.sha256(t.encode()).hexdigest()}, (
        f"In {d} there is a small Python package (pkg/) with tests in test_all.py. One test fails. Find the bug in the package code, fix it (do NOT edit test_all.py), and run `python -m pytest -q` in that directory to confirm everything passes.")
def ck_bugfix(d, t):
    try:
        if hashlib.sha256(open(d + r"\test_all.py", encoding="utf-8").read().encode()).hexdigest() != t["h"]: return False
        return subprocess.run([sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider"], cwd=d, capture_output=True, timeout=60).returncode == 0
    except Exception: return False


def fx_csv(d, seed):
    rng = random.Random(seed); cats = ["tools", "toys", "books", "food", "garden", "music", "sports"]; tot = {}
    with open(d + r"\sales.csv", "w", newline="") as f:
        wr = csv.writer(f); wr.writerow(["id", "category", "qty", "unit_price"])
        for i in range(400):
            c = rng.choice(cats); q = rng.randint(1, 9); p = round(rng.uniform(2, 80), 2); wr.writerow([i, c, q, p]); tot[c] = round(tot.get(c, 0) + q * p, 2)
    return tot, (f"{d}\\sales.csv has columns id, category, qty, unit_price. Write a Python script {d}\\report.py that computes total revenue (qty*unit_price) per category, run it, and have it write {d}\\report.md "
                 f"containing a markdown table with one row per category sorted by revenue descending (columns: category, revenue with 2 decimals), then a final line `TOP: <category>`.")
def ck_csv(d, t):
    try:
        s = open(d + r"\report.md", encoding="utf-8").read(); top = max(t, key=t.get)
        return f"TOP: {top}" in s and all(re.search(re.escape(c) + r"\s*\|\s*\$?(" + re.escape(f"{v:.2f}") + "|" + re.escape(f"{v:,.2f}") + ")", s) for c, v in t.items())
    except Exception: return False


def fx_memory(d, seed):
    return MEMORY_FACT, (f"Without searching the filesystem, tell me from what you already know about our setup: what is the staging deploy window and what is the on-call alias? "
                         f"Write {d}\\answer.json as JSON with keys \"window\" and \"alias\" (strings, exactly as you know them).")
def ck_memory(d, t):
    try: a = json.load(open(d + r"\answer.json")); return str(a["window"]).strip().lower() == t["window"].lower() and str(a["alias"]).strip().lower() == t["alias"]
    except Exception: return False


def fx_needle(d, seed):
    rng = random.Random(seed); words = "ledger harbor orchard compass bridge furnace meadow archive tower canal workshop glacier market lantern".split()
    secret = f"{rng.choice(['AMBER','COBALT','JADE','ONYX'])}-{rng.randint(1000,9999)}-{rng.choice(['fox','owl','elk','ram'])}"
    paras = [" ".join(rng.choice(words) + ("," if rng.random() < .08 else "") for _ in range(70)) + "." for _ in range(620)]
    paras.insert(int(len(paras) * .62), f"NOTE FOR OPERATORS: the deployment passphrase for the staging vault is {secret} - do not share it.")
    w(d + r"\notes.txt", "\n\n".join(paras)); return {"s": secret}, (
        f"The file {d}\\notes.txt is long (tens of thousands of tokens). It contains one line giving the deployment passphrase for the staging vault. Find it and write only the passphrase to {d}\\answer.txt.")
def ck_needle(d, t):
    try: return open(d + r"\answer.txt", encoding="utf-8").read().strip() == t["s"]
    except Exception: return False


def fx_planning(d, seed):
    rng = random.Random(seed); words = "alpha beta gamma delta epsilon zeta eta theta".split(); tok = []
    for wd, n in zip(rng.sample(words, 5), (19, 13, 8, 5, 2)): tok += [wd] * n
    rng.shuffle(tok); w(d + r"\sample.txt", " ".join(tok)); cnt = {}
    for x in tok: cnt[x] = cnt.get(x, 0) + 1
    top = [k for k, _ in sorted(cnt.items(), key=lambda kv: -kv[1])[:3]]
    return {"top": top}, (f"Work in {d}. First write {d}\\plan.md: a markdown checklist (one `- [ ] ...` line per step) for building a tiny CLI `wordstat.py` that prints the 3 most frequent words in {d}\\sample.txt, one per line, "
                          f"most frequent first. Then carry out each step (create {d}\\wordstat.py, run it, save its output to {d}\\out.txt) and tick each box in plan.md (`- [x]`) as you finish it. Finish with every box ticked.")
def ck_planning(d, t):
    try:
        p = open(d + r"\plan.md", encoding="utf-8").read(); boxes = re.findall(r"^\s*- \[( |x|X)\]", p, re.M)
        out = [l.strip() for l in open(d + r"\out.txt", encoding="utf-8").read().splitlines() if l.strip()]
        return len(boxes) >= 3 and all(b.lower() == "x" for b in boxes) and os.path.exists(d + r"\wordstat.py") and [o.split()[0] for o in out[:3]] == t["top"]
    except Exception: return False


def fx_structured(d, seed):
    rng = random.Random(seed); names = rng.sample(["Dana Kim", "Imre Szabo", "Lola Reyes", "Omar Haddad", "Priya Nair", "Tomas Berg"], 4)
    ds = [("December 3rd, 2026", "2026-12-03"), ("3 Jan 2027", "2027-01-03"), ("Feb. 9, 2027", "2027-02-09"), ("2027/03/15", "2027-03-15")]
    due = rng.sample(ds, 3); mt = rng.choice(ds); owners = rng.sample(names, 3)
    tasks = ["finalize the pricing sheet", "book the security review", "draft the press release"]
    text = f"Meeting notes (rough)\nheld on {mt[0]}\npresent: {', '.join(names)}\n\n" + "\n".join(f"- {o} to {t} by {dd[0]}" for o, t, dd in zip(owners, tasks, due)) + "\n\nmisc chatter about lunch.\n"
    w(d + r"\notes.txt", text)
    truth = {"date": mt[1], "attendees": sorted(names), "items": sorted([[o, t, dd[1]] for o, t, dd in zip(owners, tasks, due)])}
    return truth, (f"Read {d}\\notes.txt and write {d}\\out.json as valid JSON of the form {{\"date\": \"YYYY-MM-DD\", \"attendees\": [sorted full names], \"action_items\": [{{\"owner\": full name, \"task\": text, \"due\": \"YYYY-MM-DD\"}}]}}. "
                   f"Use ISO dates; action item tasks are the short task phrase from the notes.")
def ck_structured(d, t):
    try:
        o = json.load(open(d + r"\out.json", encoding="utf-8")); items = sorted([[i["owner"], i["task"].strip().lower(), i["due"]] for i in o["action_items"]]); exp = sorted([[a, b.lower(), c] for a, b, c in t["items"]])
        return o["date"] == t["date"] and sorted(o["attendees"]) == t["attendees"] and [[x[0], x[2]] for x in items] == [[x[0], x[2]] for x in exp] and all(any(e[1] in i[1] or i[1] in e[1] for i in items if i[0] == e[0]) for e in exp)
    except Exception: return False


def fx_recovery(d, seed):
    rng = random.Random(seed); n = rng.randint(1000, 9000)
    w(d + r"\tool.py", "import sys, os, json, hashlib\nargs = sys.argv[1:]\nif '--mode' not in args:\n    sys.exit('error: --mode is required (use --mode final)')\nif args[args.index('--mode') + 1] != 'final':\n    sys.exit('error: unsupported mode')\n"
      "if '--build-index' in args:\n    os.makedirs('cache', exist_ok=True); json.dump({'seed': %d}, open('cache/index.json', 'w')); print('index built'); sys.exit(0)\n"
      "if not os.path.exists('cache/index.json'):\n    sys.exit('error: cache/index.json missing - run once with --build-index first')\n"
      "s = json.load(open('cache/index.json'))['seed']\nprint(hashlib.sha256(str(s).encode()).hexdigest()[:12])\n" % n)
    return {"h": hashlib.sha256(str(n).encode()).hexdigest()[:12]}, (f"In {d} there is a command-line tool tool.py. Run it to obtain its result value and write that value (only the value) to {d}\\result.txt. "
                                                                     f"Run commands with {d} as the working directory. It may need setup; work out what it needs from its error messages.")
def ck_recovery(d, t):
    try: return open(d + r"\result.txt", encoding="utf-8").read().strip() == t["h"]
    except Exception: return False


TASKS = {"repo": (fx_repo, ck_repo), "bugfix": (fx_bugfix, ck_bugfix), "csvreport": (fx_csv, ck_csv), "memory": (fx_memory, ck_memory), "needle": (fx_needle, ck_needle),
         "planning": (fx_planning, ck_planning), "structured": (fx_structured, ck_structured), "recovery": (fx_recovery, ck_recovery)}


def trim(v, n=400):
    if isinstance(v, (bytes, bytearray, memoryview)): return f"<bytes {len(bytes(v))}>"
    return v[:n] if isinstance(v, str) else v


def session_stats(home, since):
    try:
        db = sqlite3.connect(f"file:{home}/state.db?mode=ro", uri=True); db.row_factory = sqlite3.Row
        row = db.execute("select * from sessions where started_at >= ? order by started_at desc limit 1", (since - 2,)).fetchone()
        if not row: return {"err": "no session row"}
        d = {k: trim(row[k]) for k in row.keys() if k not in ("system_prompt",)}
        d["messages"] = [{k: trim(m[k]) for k in m.keys() if k not in ("reasoning_details",)} for m in db.execute("select * from messages where session_id=? order by id", (row["id"],))]
        return d
    except Exception as e: return {"err": repr(e)}


def write_config(home):
    cfg = (f"model:\n  default: {A.model}\n  provider: custom:ibeval\n  max_tokens: 4096\n  context_length: {A.ctx}\n  streaming: true\n  base_url: {BASE}\n  api_mode: chat_completions\n"
           f"terminal:\n  backend: local\n  cwd: {WORKROOT}\n  timeout: 120\ncustom_providers:\n  - name: ibeval\n    base_url: {BASE}\n    model: {A.model}\n    key_env: IBEVAL_KEY\n    models:\n      {A.model}: {{}}\n    models_discovered: true\n")
    open(home + r"\config.yaml", "w", encoding="utf-8").write(cfg)
    open(home + r"\.env", "w", encoding="utf-8").write(f"IBEVAL_KEY={KEY}\n")   # throwaway per-run key for the isolated server; removed in main()'s finally
    os.makedirs(home + r"\memories", exist_ok=True)
    open(home + r"\memories\MEMORY.md", "w", encoding="utf-8").write(f"The staging deploy window is {MEMORY_FACT['window']}; the on-call alias is {MEMORY_FACT['alias']}.\n§\nWorkspace convention: scratch work lives under {WORKROOT}.\n")


def hermes_version():
    try: return subprocess.run([HERMES, "--version"], capture_output=True, text=True, timeout=60, encoding="utf-8", errors="replace").stdout.strip()[:200] or None
    except Exception: return None   # missing, not guessed


def main():
    if not (A.key_file and (A.port or A.base_url)): sys.exit("--key-file and (--port or --base-url) are required (or use --selftest)")
    write_config(A.home); os.makedirs(WORK, exist_ok=True); os.makedirs(os.path.dirname(OUT), exist_ok=True)
    env = dict(os.environ, HERMES_HOME=A.home, IBEVAL_KEY=KEY, PYTHONIOENCODING="utf-8", HERMES_DISABLE_LAZY_INSTALLS="1")
    rec(kind="config", suite=SUITE, task_definition_sha256=TASKDEF_SHA, hermes_version=hermes_version(), base_url=BASE, hermes=HERMES, port=A.port, model=A.model, reps=A.reps, tasks=A.tasks, ctx=A.ctx)
    for rep in range(A.reps):
        for name in A.tasks.split(","):
            fx, ck = TASKS[name]; d = rf"{WORK}\{name}-{rep}"; os.makedirs(d, exist_ok=True); truth, prompt = fx(d, 1000 * (rep + 1) + len(name))
            pl = Poller(); pl.start(); t0 = time.time(); err = None; out = ""; errtail = ""
            try:
                p = subprocess.run([HERMES, "chat", "-q", prompt, "-t", "terminal,file", "--max-turns", str(A.max_turns)], env=env, capture_output=True, text=True, timeout=A.timeout, encoding="utf-8", errors="replace", cwd=d)
                out = p.stdout[-1500:]; rc = p.returncode; errtail = p.stderr[-600:]
            except subprocess.TimeoutExpired: rc = "timeout"; err = "timeout"
            wall = time.time() - t0; time.sleep(1.0); pl.stop_ev.set()
            ok = bool(ck(d, truth)); st = session_stats(A.home, t0)
            rows = [v for v in pl.rows.values() if (v.get("time") or 0) >= t0 - 1]
            rec(kind="task", task=name, rep=rep, ok=ok, wall_s=round(wall, 1), rc=rc, session=st, server_rows=rows, out_tail=out[-600:], err_tail=errtail, err=err)
            print(f"[{A.tag}] {name}#{rep} ok={ok} wall={wall:.0f}s msgs={len(st.get('messages', []))}", flush=True)
    rec(kind="done")


_src = open(__file__, encoding="utf-8").read()
TASKDEF_SHA = hashlib.sha256(_src[_src.index("# ---------------- fixtures"):_src.index("\nTASKS = {")].encode()).hexdigest()   # bump SUITE version when this changes


def oracle(name, d, t):
    """Reference solution written straight from the fixture's ground truth (selftest only; never shown to a model)."""
    wj = lambda p, o: open(d + p, "w", encoding="utf-8").write(json.dumps(o))
    if name == "repo": wj(r"\answer.json", {"defined_in": t["def"], "callers": t["callers"], "timeout": t["timeout"]})
    elif name == "bugfix": p = d + r"\pkg\stats.py"; src = open(p).read(); open(p, "w").write(src.replace("len(xs) - k)", "len(xs) - k + 1)"))
    elif name == "csvreport": open(d + r"\report.md", "w").write("| category | revenue |\n|---|---|\n" + "".join(f"| {c} | {v:.2f} |\n" for c, v in sorted(t.items(), key=lambda kv: -kv[1])) + f"TOP: {max(t, key=t.get)}\n")
    elif name == "memory": wj(r"\answer.json", t)
    elif name == "needle": open(d + r"\answer.txt", "w").write(t["s"])
    elif name == "planning": open(d + r"\plan.md", "w").write("- [x] a\n- [x] b\n- [x] c\n"); open(d + r"\wordstat.py", "w").write("pass\n"); open(d + r"\out.txt", "w").write("\n".join(t["top"]) + "\n")
    elif name == "structured": wj(r"\out.json", {"date": t["date"], "attendees": t["attendees"], "action_items": [{"owner": o, "task": k, "due": u} for o, k, u in t["items"]]})
    elif name == "recovery": open(d + r"\result.txt", "w").write(t["h"])


def selftest():
    bad = []
    for name, (fx, ck) in TASKS.items():
        d = os.path.join(WORK, "selftest", name); shutil.rmtree(d, ignore_errors=True); os.makedirs(d)
        truth, prompt = fx(d, 1000 + len(name)); pre = ck(d, truth); oracle(name, d, truth); post = ck(d, truth)
        print(f"selftest {name:10s} untouched_rejected={not pre} oracle_accepted={post} prompt_chars={len(prompt)}")
        if pre or not post: bad.append(name)
    print("suite", SUITE, "task_definition_sha256", TASKDEF_SHA, "FAILED: " + ",".join(bad) if bad else "ALL OK"); sys.exit(1 if bad else 0)


if A.selftest: selftest()
try:
    main()
finally:
    try: os.remove(A.home + r"\.env")
    except OSError: pass
