"""Grader correction from the Study work: the original grader marked `\\boxed{\\$694}` and `20\\text{ cups}` wrong.
Strip currency/units/thousands separators, compare numerically first, fall back to normalised string equality.
The Rust equivalent for live runs is src/grade.rs `extract_number`; this module re-scores STORED predictions offline.
  rescore.py preds.jsonl      (lines with {"pred": ..., "gold": ...}); prints correct/total.   Optional: --author-grader MODULE_DIR for answers_match fallback.
"""
import json, re, sys


def clean(p):
    if p is None: return None
    bs = chr(92)
    s = re.sub(r"\\text\{[^}]*\}", "", str(p))
    for t in (bs + "$", "$", bs + "%", "%", bs + ",", bs + "!", "{,}"): s = s.replace(t, "")
    s = s.replace(bs + " ", " ")
    s = re.sub(r"\\[dt]?frac\{(-?\d+)\}\{(\d+)\}", r"\1/\2", s)
    return s.replace(",", "").strip()


def num(s):
    try:
        if "/" in s: a, b = s.split("/"); return float(a) / float(b)
        return float(s)
    except Exception: return None


def match(pred, gold, fallback=None):
    c, g = clean(pred), clean(gold)
    if c is None or g is None: return False
    a, b = num(c), num(g)
    if a is not None and b is not None: return abs(a - b) < 1e-6 * max(1, abs(b))
    return c.replace(" ", "") == g.replace(" ", "") or bool(fallback and (fallback(c, g) or fallback(pred, gold)))


if __name__ == "__main__":
    rows = [json.loads(l) for l in open(sys.argv[1], encoding="utf8") if l.strip()]
    ok = sum(match(r["pred"], r["gold"]) for r in rows); print(f"{ok}/{len(rows)} correct")
