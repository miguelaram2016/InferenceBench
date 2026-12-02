"""Minimal stdlib Python reference client for comparing SSE-processing cost with the Rust runner (comparator only, not part of the product).
Does the same work as one `chat` workload: N streaming requests, bounded concurrency, parses SSE, counts content tokens, records TTFT/e2e.
  sse_client.py --port P --requests N --concurrency C --tokens T"""
import argparse, http.client, json, threading, time, queue

ap = argparse.ArgumentParser(); ap.add_argument("--port", type=int, required=True); ap.add_argument("--requests", type=int, default=1)
ap.add_argument("--concurrency", type=int, default=1); ap.add_argument("--tokens", type=int, default=64); a = ap.parse_args()
q = queue.Queue(); [q.put(i) for i in range(a.requests)]; out = []; lock = threading.Lock()

def one():
    while True:
        try: q.get_nowait()
        except queue.Empty: return
        c = http.client.HTTPConnection("127.0.0.1", a.port, timeout=120); t0 = time.perf_counter()
        c.request("POST", "/v1/chat/completions", json.dumps({"model": "mock", "messages": [{"role": "user", "content": "hi"}], "max_tokens": a.tokens, "stream": True, "stream_options": {"include_usage": True}}), {"Content-Type": "application/json"})
        r = c.getresponse(); ttft = None; toks = 0; usage = None
        while True:
            line = r.readline()
            if not line: break
            line = line.decode().strip()
            if not line.startswith("data:"): continue
            d = line[5:].strip()
            if d == "[DONE]": break
            j = json.loads(d)
            if j.get("usage"): usage = j["usage"]
            for ch in j.get("choices") or []:
                if (ch.get("delta") or {}).get("content"):
                    if ttft is None: ttft = time.perf_counter() - t0
                    toks += 1
        c.close()
        with lock: out.append({"ttft": ttft, "e2e": time.perf_counter() - t0, "tokens": (usage or {}).get("completion_tokens", toks)})

ts = [threading.Thread(target=one) for _ in range(a.concurrency)]; [t.start() for t in ts]; [t.join() for t in ts]
print(json.dumps({"requests": len(out), "tokens": sum(o["tokens"] for o in out)}))
