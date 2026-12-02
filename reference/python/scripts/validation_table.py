"""Markdown validation table from controlled run directories (interactive workload, cache pairs, draft acceptance, checks).
Usage: validation_table.py <label>=<run_dir> ...   Every number is read from summary.json / requests.jsonl."""
import json, pathlib, sys

r1 = lambda x: "n/a" if x is None else f"{x:.1f}"
print("| run | client decode tok/s (200-token chat, n) | server decode tok/s | client/server | request tok/s | cold TTFT -> warm TTFT at largest level (cached/prompt tokens) | draft acceptance (server-reported) | checks passed/expected (math, json, code, tool-call) | cancel follow-up ok |")
print("|---|---|---|---|---|---|---|---|---|")
for a in sys.argv[1:]:
    label, d = a.split("=", 1); d = pathlib.Path(d)
    S = {s["workload"]: s for s in json.loads((d / "summary.json").read_text())}
    i = S["interactive"]; cd, sd = i["client_decode_tps"].get("mean"), i["server_decode_tps"].get("mean")
    rows = [json.loads(l) for l in (d / "requests.jsonl").read_text().splitlines()]
    lv = {}
    for x in rows:
        m = x["meta"] if isinstance(x["meta"], dict) else {}
        if x["workload"] == "context-scaling" and x["ok"] and m.get("group"): lv[m["group"]] = x
    top = sorted({g.split("/")[0] for g in lv}, key=lambda g: int(g[1:]))[-1]
    cold, warm = lv[f"{top}/cold"], lv[f"{top}/warm"]
    acc = i.get("native", {}).get("draft_acceptance_rate") if isinstance(i.get("native"), dict) else None
    if acc is None and i.get("draft_n", {}).get("n"): acc = i["draft_accepted"]["mean"] / i["draft_n"]["mean"]
    ck = " / ".join(f"{S[w]['check']['passed']}/{S[w]['check'].get('expected')}" for w in ("math", "structured", "coding", "tool-call") if w in S)
    cache = f"{r1(cold['ttft_ms'])} ms -> {r1(warm['ttft_ms'])} ms ({warm['cached_prompt_tokens'] if warm['cached_prompt_tokens'] is not None else 'cache info unavailable'}/{warm['prompt_tokens']})"
    print(f"| {label} | {r1(cd)} (n={i['client_decode_tps']['n']}) | {r1(sd)} | {'n/a' if not (cd and sd) else f'{cd/sd:.3f}'} | {r1(i['request_tps'].get('mean'))} | {cache} | {'n/a' if acc is None else f'{acc:.2f}'} | {ck} | {S['cancel'].get('post_cancel_followup_ok')} |")
