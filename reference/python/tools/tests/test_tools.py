"""Guard and grader tests for tools/ (no model files, no network). Run: python -I tools/tests/test_tools.py"""
import os, sys, tempfile, pathlib
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "basalt_pack")); sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "grading"))
import pack_tool as pt, rescore as rs

d = pathlib.Path(tempfile.mkdtemp()); src = d / "src.bin"; src.write_bytes(b"x" * 10)

def must_fail(fn, *a):
    try: fn(*a)
    except SystemExit: return
    raise AssertionError("expected refusal")

must_fail(pt.guard_dst, str(src), str(d / "new.bin"), False)          # no --write
must_fail(pt.guard_dst, str(src), str(src), True)                      # dst is src (exists)
(d / "exists.bin").write_bytes(b"y"); must_fail(pt.guard_dst, str(src), str(d / "exists.bin"), True)  # never overwrite
assert pt.guard_dst(str(src), str(d / "fresh.bin"), True)
sig = pt.stat_sig(str(src)); assert sig[0] == 10
assert pt.pack_name("model.llm.layers.3.attn.wq_du.weight") == ("blk.3.attn_q.weight", "Q8")
assert pt.pack_name("model.llm.attn_res.output_query")[0] == "output_res_query.weight"
# grader regressions from the Study work
assert rs.match("\\boxed{\\$694}".replace("\\boxed{", "").rstrip("}"), "694")
assert rs.match("20\\text{ cups}", "20") and rs.match("1,234", "1234") and rs.match("\\frac{1}{2}", "0.5") and not rs.match("21", "20")
print("tools tests passed")
