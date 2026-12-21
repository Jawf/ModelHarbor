import json, statistics, pathlib, sys
path=pathlib.Path(__file__).parent
d=json.loads((pathlib.Path(sys.argv[1]) if len(sys.argv)>1 else path/'results/rust-local.json').read_text())
rows=d['rows']
assert len(rows)==24 and d['cancelReleased'] and not sum(r['failures'] for r in rows)
print('Requests',sum(r['requests'] for r in rows))
for k in ['direct','proxy']:
 for stream in (False,True):
  for c in [1,32]:
   rs=[r for r in rows if r['path']==k and r['clients']==c and r['stream']==stream]
   assert len(rs)==3
   print('|',k,'|','SSE' if stream else 'JSON','|',c,'|',' | '.join(str(statistics.median(r[f] for r in rs)) for f in ('rps','first50','first95','first99','end50','end95','end99')),'|')
