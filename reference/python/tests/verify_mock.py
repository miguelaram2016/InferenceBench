import json
import pathlib
import sys
p = pathlib.Path(sys.argv[1])
summaries = json.loads((p/'summary.json').read_text())
rows = [json.loads(x) for x in (p/'requests.jsonl').read_text().splitlines()]
assert len(rows) == 19, len(rows)
assert len(summaries) == 2
for s, count in zip(summaries, (5, 12)):
    assert s['successful'] == count and s['failed'] == 0
    assert s['completion_tokens_successful'] == count*2
    assert s['check']['pass_rate_all_attempts'] == 1
    assert s['ttft_ms']['p50'] > 0 and s['ttft_ms']['n'] == count
    assert s['cache']['observations'] == count
    assert s['server_decode_tps']['n'] == 0  # mock reports no timings: unavailable, not zero
    assert s['error_rate'] == 0 and s['truncation_rate'] == 0
assert all(r['content_chunks'] == 2 and r['output'] == 'OK' for r in rows)
assert json.loads((p/'status.json').read_text())['status'] == 'complete'
prov = json.loads((p/'provenance.json').read_text())
assert prov['grader_version'] and prov['system']['os'] and prov['model']['file']['unavailable']
assert 'host_id' in prov['system'] and len(prov['system']['host_id']) == 12
print('Mock integration assertions passed; synthetic results only.')
