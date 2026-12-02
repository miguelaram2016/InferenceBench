"""Generate docs/HISTORICAL-INVENTORY.md section from data/historical (counts only, no derived metrics)."""
import collections, glob, json, os
rows = []
for f in sorted(glob.glob("data/historical/*.jsonl")):
    kinds, src, tags = collections.Counter(), None, set()
    for l in open(f, encoding="utf8"):
        r = json.loads(l); kinds[r["kind"]] += 1; src = r["provenance"]["source_sha256"][:12]; tags.add(r["run"].get("tag") or "")
    rows.append((os.path.basename(f), sum(kinds.values()), src, ", ".join(f"{k}:{v}" for k, v in sorted(kinds.items()))))
print(f"| imported file | records | source sha256 (12) | kinds |\n|---|---|---|---|")
for r in rows: print("| {} | {} | {} | {} |".format(*r))
print(f"\nTotal: {len(rows)} files, {sum(r[1] for r in rows)} records.")
