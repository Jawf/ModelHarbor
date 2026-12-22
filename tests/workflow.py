"""Exercise an isolated development database and loopback provider only."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import http.client as http
import json, pathlib, threading, time, uuid
from concurrent.futures import ThreadPoolExecutor

calls=[]
empty_catalog=False
waiting=threading.Event()
release=threading.Event()
class Fixture(BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def do_GET(self):
        assert self.path=='/v1/models'
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"data":[]}' if empty_catalog else b'{"data":[{"id":"model-x","price_factor":"0.5","context_length":32000}]}')
    def do_POST(self):
        assert self.path=='/v1/chat/completions'
        v=json.loads(self.rfile.read(int(self.headers['content-length'])))
        assert v['model']=='model-x'
        calls.append(self.headers['Authorization'])
        assert calls[-1] in ['Bearer sample-A','Bearer sample-B']
        text=v['messages'][0]['content']
        if text=='wait':
            waiting.set()
            release.wait(5)
        if text=='cool':
            self.send_response(429)
            self.send_header('Retry-After','120')
            self.end_headers()
            return
        self.send_response(200)
        self.send_header('Content-Type','text/event-stream' if v.get('stream',False) else 'application/json')
        self.end_headers()
        if v.get('stream',False):
            self.wfile.write(b'data: {"choices":[{"delta":{"content":"ok"}}]}\n\ndata: {"choices":[],"usage":{"total_tokens":5,"prompt_tokens":3,"completion_tokens":2}}\n\ndata: [DONE]\n\n')
        else:
            self.wfile.write(b'{"choices":[{"message":{"content":"ok"}}],"usage":{"total_tokens":3,"prompt_tokens":2,"completion_tokens":1}}')

def call(path,body=None,code=200,**hdr):
    c=http.HTTPConnection('127.0.0.1',3418,timeout=9)
    c.request('POST' if body is not None else 'GET',path,json.dumps(body) if body is not None else None,{'Content-Type':'application/json',**hdr})
    r=c.getresponse()
    text=r.read().decode()
    c.close()
    assert r.status==code,(path,r.status,code)
    return (text if text.startswith('data:') or text.startswith('event:') else json.loads(text or '{}')),r

def run():
    name='qa-'+uuid.uuid4().hex[:10]
    call('/admin/data',code=401)
    cookie=call('/admin/login',{'password':pathlib.Path('.local/admin').read_text().strip()})[1].getheader('Set-Cookie').split(';')[0]
    def admin(path='data',v=None):
        return call('/admin/'+path,v,Cookie=cookie)[0]
    def change(action,**kwargs):
        return admin('change',dict(action=action,**kwargs))
    d=admin()
    base='http://127.0.0.1:3419/v1'
    pid=next((p['id'] for p in d['providers'] if p['base']==base),None) or change('provider',name='QA',base=base)['id']
    for a in d['accounts']:
        if a['provider']==pid and a['enabled']:change('toggle_account',id=a['id'],enabled=False)
    a,b=[change('account',name=name+k,provider=pid,capacity=1,secret='sample-'+k)['id'] for k in ['A','B']]
    global empty_catalog
    result=admin('discover',{'id':a})
    assert result['models']==['model-x'] and result['items'][0]['rate']=='0.5x'
    empty_catalog=True
    call('/admin/discover',{'id':a},502,Cookie=cookie)
    cached=admin('catalog',{'id':a})
    assert cached['failed'] and cached['items']==result['items'] and cached['updated']==result['updated']
    empty_catalog=False
    change('route',alias=name,upstream='model-x',provider=pid,priority=1)
    def publish(rows, code=200, priority=7):
        return call('/admin/publish', dict(account=a, priority=priority, routes=rows), code, Cookie=cookie)[0]
    batch = [dict(upstream=name+'-up-'+i,alias=name+'-'+i) for i in ('1','2')]
    publish([],400)
    publish(batch,400,0)
    publish([batch[0], batch[0]],400)
    publish([batch[0], dict(upstream='x',alias='大'*43)],400)
    large=[dict(upstream='model-'+str(i),alias=name+'-big-'+str(i)) for i in range(999)]
    publish(large+batch,400)
    publish(large+[dict(upstream='x',alias=name)],409)
    assert not any(r['alias'].startswith(name+'-') for r in admin()['routes'])
    assert publish(batch)=={'count':2}
    publish(batch,409)
    snapshot=admin()
    added=[r for r in snapshot['routes'] if r['alias'].startswith(name+'-')]
    assert len(added)==2 and all(r['provider']==pid and r['priority']==7 and r['enabled'] for r in added)
    assert {r['id'] for r in added} <= {e['resource'] for e in snapshot['events'] if e['action']=='route'}
    print('PASS batch validation, 1000-row conflict rollback, publication, audit and replay')
    app=change('app',name=name,alias=name)
    auth={'Authorization':'Bearer '+app['key']}
    assert call('/v1/models',**auth)[0]['data'][0]['id']==name
    def chat(text='hello',stream=False,code=200,alias=name):
        return call('/v1/chat/completions',{'model':alias,'stream':stream,'messages':[{'role':'user','content':text}]},code,**auth)[0]
    call('/admin/trend?hours=1',code=401)
    call('/admin/trend?hours=2',code=400,Cookie=cookie)
    def metrics():
        trend=admin('trend?hours=24')
        return [sum((x or {}).get(k) or 0 for x in trend['points'][96:]) for k in ('calls','finished','ok','tokens','measured','plain_count')]
    before=metrics()
    chat(alias='unassigned',code=403)
    assert chat()['model']==name
    stream=chat(stream=True)
    assert name in stream and '[DONE]' in stream and len(set(calls))==2
    change('toggle_account',id=b,enabled=False)
    with ThreadPoolExecutor(1) as ex:
        f=ex.submit(chat,'wait')
        assert waiting.wait(3)
        assert [n-m for n,m in zip(metrics(),before)]==[3,2,2,8,1,1]
        chat(code=503)
        change('toggle_account',id=a,enabled=False)
        release.set()
        assert f.result()['model']==name
    chat(code=503)
    change('toggle_account',id=a,enabled=True)
    chat('cool',code=429)
    chat(code=503)
    change('toggle_account',id=b,enabled=True)
    chat()
    assert calls[-1]=='Bearer sample-B'
    change('revoke',id=app['id'])
    call('/v1/models',code=401,**auth)
    d=admin()
    assert 'sample-A' not in str(d) and app['key'] not in str(d)
    entries=[x for x in d['requests'] if x['app']==name]
    assert [n-m for n,m in zip(metrics(),before)]==[8,8,4,14,1,3]
    for hours,count in [(1,60),(6,72),(24,96),(168,84)]:
        trend=admin('trend?hours='+str(hours))
        assert len(trend['points'])==2*count and trend['step']*count==hours*3600000
    print('PASS trend windows, TTFT, token sum and in-flight exclusion')
    assert len(entries)==8 and sum(x['tokens'] or 0 for x in entries)==14
    assert all(x['active']==0 for x in d['accounts'])
    call('/admin/gateway',{'op':'get'},401)
    gateway=admin('gateway',{'op':'get'})
    if not gateway['enabled']:
        gateway=admin('gateway',{'op':'reset'})
    token=gateway['key']
    assert token not in str(admin()) and admin('gateway',{'op':'get'})['key']==token
    gateway_auth={'Authorization':'Bearer '+token}
    visible={r['id'] for r in call('/v1/models',**gateway_auth)[0]['data']}
    assert visible=={r['alias'] for r in admin()['routes'] if r['enabled']}
    call('/v1/chat/completions',{'model':name,'messages':[{'role':'user','content':'hello'}]},200,**gateway_auth)
    call('/v1/chat/completions',{'model':'unpublished','messages':[]},403,**gateway_auth)
    replacement=admin('gateway',{'op':'reset'})['key']
    call('/v1/models',code=401,**gateway_auth)
    gid=next(x['id'] for x in admin()['apps'] if x['gateway'])
    change('revoke',id=gid)
    assert admin('gateway',{'op':'get'})=={'enabled':False}
    call('/v1/models',code=401,Authorization='Bearer '+replacement)
    admin('gateway',{'op':'reset'})
    print('PASS gateway isolation, model visibility, reset and persistent revocation')
    gateway=admin('gateway',{'op':'get'})['key']
    gateway_auth={'Authorization':'Bearer '+gateway}
    assert call('/v1/models/'+name,**gateway_auth)[0]=={'id':name,'object':'model','owned_by':'modelharbor','created':0}
    call('/v1/models/'+name+'-missing',code=404,**gateway_auth)
    resp=call('/v1/responses',{'model':name,'input':'hello'},200,**gateway_auth)[0]
    assert resp['object']=='response' and resp['status']=='completed' and resp['model']==name
    assert resp['output'][0]['content'][0]['text']=='ok'
    assert resp['usage']=={'input_tokens':2,'input_tokens_details':{'cached_tokens':0},'output_tokens':1,'output_tokens_details':{'reasoning_tokens':0},'total_tokens':3}
    resp_stream=call('/v1/responses',{'model':name,'input':'hello','stream':True},200,**gateway_auth)[0]
    assert 'event: response.created' in resp_stream and 'event: response.output_text.delta' in resp_stream
    assert 'event: response.completed' in resp_stream and '[DONE]' not in resp_stream
    msg=call('/v1/messages',{'model':name,'max_tokens':32,'messages':[{'role':'user','content':'hello'}]},200,**gateway_auth)[0]
    assert msg['type']=='message' and msg['role']=='assistant' and msg['model']==name
    assert msg['content']==[{'type':'text','text':'ok'}] and msg['stop_reason']=='end_turn'
    assert msg['usage']['input_tokens']==2 and msg['usage']['output_tokens']==1
    msg_stream=call('/v1/messages',{'model':name,'max_tokens':32,'stream':True,'messages':[{'role':'user','content':'hello'}]},200,**{'x-api-key':gateway})[0]
    assert 'event: message_start' in msg_stream and 'event: content_block_delta' in msg_stream
    assert '"text":"ok"' in msg_stream and 'event: message_stop' in msg_stream
    err=call('/v1/messages',{'model':name,'messages':[]},400,**{'x-api-key':gateway})[0]
    assert err['type']=='error' and err['error']['type']=='invalid_request_error'
    call('/v1/responses',{'model':name,'input':'hello','previous_response_id':'resp_x'},400,**gateway_auth)
    print('PASS model detail, Responses and Messages JSON/SSE conversion')
    call('/admin/logout',{},204,Cookie=cookie)
    call('/admin/data',code=401,Cookie=cookie)
    print('PASS: auth, discover, publication, scoped key, JSON, SSE, balancing, drain, capacity, cooldown, usage, revoke, logout')

if __name__ == '__main__':
    with ThreadingHTTPServer(('127.0.0.1',3419),Fixture) as server:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        try:run()
        finally:server.shutdown()
