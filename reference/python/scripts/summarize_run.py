"""Compact human view of one run directory (summary.json + requests.jsonl). Numbers are read, not computed here."""
import json, sys, pathlib
d = pathlib.Path(sys.argv[1])
r1 = lambda x: None if x is None else round(x, 1)
for s in json.loads((d / "summary.json").read_text()):
    g = lambda k, f="mean": s[k].get(f) if isinstance(s.get(k), dict) else None
    print(f"{s['workload']:16} ok {s['successful']}/{s['requests']} canc {s['cancelled']} trunc {s['truncation_rate']} chk {s['check']['passed']}/{s['check'].get('expected')} "
          f"ttft_p50 {r1(g('ttft_ms','p50'))} first_tok_p50 {r1(g('first_token_ms','p50'))} cdec {r1(g('client_decode_tps'))}(n={s['client_decode_tps']['n']}) "
          f"sdec {r1(g('server_decode_tps'))} spre {r1(g('server_prefill_tps'))} reqtps {r1(g('request_tps'))} pcf {s.get('post_cancel_followup_ok')}")
for l in (d / "requests.jsonl").read_text().splitlines():
    x = json.loads(l)
    if x["workload"] in ("context-scaling", "reasoning") or x.get("error"):
        print(" ", x["workload"], x["meta"].get("group") if isinstance(x["meta"], dict) else None, "ptok", x["prompt_tokens"], "cached", x["cached_prompt_tokens"],
              "ttft", r1(x["ttft_ms"]), "chk", x["check_pass"], "reasoning_chars", x["reasoning_chars"], "finish", x["finish_reason"], "err", x["error"])
print((d / "status.json").read_text())
