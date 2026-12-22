"""Exercise an isolated development database and loopback provider only."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import http.client as http
import base64, json, pathlib, threading, time, uuid
from concurrent.futures import ThreadPoolExecutor

calls=[]
image_calls=[]
image_gets=[]
chat_bodies={}
image_bodies={}
counts={}
count_lock=threading.Lock()
empty_catalog=False
waiting=threading.Event()
release=threading.Event()
PNG_BYTES=b'\x89PNG\r\n\x1a\nfakepng-for-tests'
IMAGE_UA='Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36'
def next_count(key):
    with count_lock:
        counts[key]=counts.get(key,0)+1
        return counts[key]
def marker(v):
    for m in reversed(v.get('messages',[])):
        if m.get('role')!='user': continue
        c=m.get('content')
        if isinstance(c,str) and c.strip(): return c
        if isinstance(c,list):
            t=''.join(p.get('text','') for p in c if isinstance(p,dict) and p.get('type')=='text')
            if t.strip(): return t
    return ''
class Fixture(BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def send_json(self,code,obj):
        self.send_response(code)
        self.send_header('Content-Type','application/json')
        self.end_headers()
        self.wfile.write(json.dumps(obj).encode())
    def do_GET(self):
        if self.path.startswith('/img/'):
            image_gets.append((self.path,self.headers.get('User-Agent','')))
            if self.path in ('/img/good.png','/img/good2.png','/img/doubao.png'):
                self.send_response(200)
                self.send_header('Content-Type','image/png')
                self.end_headers()
                self.wfile.write(PNG_BYTES)
            else:
                self.send_response(404)
                self.end_headers()
            return
        assert self.path=='/v1/models'
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"data":[]}' if empty_catalog else b'{"data":[{"id":"model-x","price_factor":"0.5","context_length":32000}]}')
    def normal_chat(self,v):
        self.send_response(200)
        self.send_header('Content-Type','text/event-stream' if v.get('stream',False) else 'application/json')
        self.end_headers()
        if v.get('stream',False):
            self.wfile.write(b'data: {"choices":[{"delta":{"content":"ok"}}]}\n\ndata: {"choices":[],"usage":{"total_tokens":5,"prompt_tokens":3,"completion_tokens":2}}\n\ndata: [DONE]\n\n')
        else:
            self.wfile.write(b'{"choices":[{"message":{"content":"ok"}}],"usage":{"total_tokens":3,"prompt_tokens":2,"completion_tokens":1}}')
    def tool_chat(self,v):
        if not v.get('stream',False):
            self.send_json(200,{"id":"chatcmpl-9","object":"chat.completion","created":1,"model":"model-x","choices":[{"index":0,"message":{"role":"assistant","reasoning_content":"think","tool_calls":[{"id":"call_1","type":"function","function":{"name":"lookup","arguments":"{\"q\":1}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14,"prompt_tokens_details":{"cached_tokens":2}}})
            return
        self.send_response(200)
        self.send_header('Content-Type','text/event-stream')
        self.end_headers()
        chunks=[
            {"id":"chatcmpl-9","object":"chat.completion.chunk","created":1,"model":"model-x","choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"think"},"finish_reason":None}]},
            {"id":"chatcmpl-9","object":"chat.completion.chunk","created":1,"model":"model-x","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"lookup","arguments":"{\"q\":"}}]},"finish_reason":None}]},
            {"id":"chatcmpl-9","object":"chat.completion.chunk","created":1,"model":"model-x","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"1}"}}]},"finish_reason":None}]},
            {"id":"chatcmpl-9","object":"chat.completion.chunk","created":1,"model":"model-x","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]},
            {"id":"chatcmpl-9","object":"chat.completion.chunk","created":1,"model":"model-x","choices":[],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14,"prompt_tokens_details":{"cached_tokens":2}}},
        ]
        for c in chunks:
            self.wfile.write(('data: '+json.dumps(c)+'\n\n').encode())
        self.wfile.write(b'data: [DONE]\n\n')
    def handle_image(self,v,text):
        image_bodies[text]=v
        if text.startswith('img-failover') and next_count(text)==1:
            self.send_json(500,{"error":{"message":"image failed"}})
            return
        if text=='img-allfail':
            self.send_json(500,{"error":{"message":"image failed"}})
            return
        if text=='empty':
            self.send_json(200,{"data":[]})
            return
        if text=='b64':
            self.send_json(200,{"data":[{"b64_json":"QUJD"}]})
            return
        if text=='badimg':
            self.send_json(200,{"data":[{"url":"http://127.0.0.1:3419/img/missing.png"}]})
            return
        self.send_json(200,{"created":123,"revised_prompt":"revised","data":[{"url":"http://127.0.0.1:3419/img/good.png"},{"url":"http://127.0.0.1:3419/img/good2.png"}]})
    def do_POST(self):
        v=json.loads(self.rfile.read(int(self.headers['content-length'])))
        if self.path=='/v1/images/generations':
            image_calls.append(self.headers['Authorization'])
            assert str(image_calls[-1]).startswith('Bearer sample-')
            assert v['model']=='model-x'
            self.handle_image(v,v.get('prompt',''))
            return
        assert self.path=='/v1/chat/completions'
        text=marker(v)
        assert v['model']=='model-x'
        calls.append(self.headers['Authorization'])
        assert calls[-1].startswith('Bearer sample-')
        chat_bodies[text]=v
        if text=='wait':
            waiting.set()
            release.wait(5)
        if text=='cool':
            self.send_response(429)
            self.send_header('Retry-After','120')
            self.end_headers()
            return
        if text=='failover':
            if next_count(text)==1:
                self.send_json(500,{"error":{"message":"upstream failed"}})
            else:
                self.normal_chat(v)
            return
        if text=='embedded':
            if next_count(text)==1:
                self.send_response(200)
                self.send_header('Content-Type','text/event-stream')
                self.end_headers()
                self.wfile.write(b'data: {"error":{"message":"embedded error"}}\n\n')
            else:
                self.normal_chat(v)
            return
        if text=='embedded-json':
            if next_count(text)==1:
                self.send_json(200,{"error":{"message":"embedded error"}})
            else:
                self.normal_chat(v)
            return
        if text=='embedded-json-fail':
            self.send_json(200,{"error":{"message":"embedded error"}})
            return
        if text=='risk-fail':
            self.send_json(403,{"error":{"message":"illegal api invocation"}})
            return
        if text=='risk-recover':
            if next_count(text)<=2:
                self.send_json(403,{"error":{"message":"illegal api invocation"}})
            else:
                self.normal_chat(v)
            return
        if text=='channel-fail':
            self.send_json(500,{"error":{"message":"channel failed"}})
            return
        if text=='tool':
            self.tool_chat(v)
            return
        self.normal_chat(v)

def call(path,body=None,code=200,raw=None,timeout=15,**hdr):
    c=http.HTTPConnection('127.0.0.1',3418,timeout=timeout)
    data=raw.encode() if isinstance(raw,str) else raw
    if data is None and body is not None:
        data=json.dumps(body)
    c.request('POST' if data is not None else 'GET',path,data,{'Content-Type':'application/json',**hdr})
    r=c.getresponse()
    text=r.read().decode()
    c.close()
    assert r.status==code,(path,r.status,code,text[:300])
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
    assert resp['usage']=={'input_tokens':3,'output_tokens':2,'total_tokens':5}
    resp_stream=call('/v1/responses',{'model':name,'input':'hello','stream':True},200,**gateway_auth)[0]
    assert 'event: response.created' in resp_stream and 'event: response.output_text.delta' in resp_stream
    assert 'event: response.completed' in resp_stream and '[DONE]' not in resp_stream
    msg=call('/v1/messages',{'model':name,'max_tokens':32,'messages':[{'role':'user','content':'hello'}]},200,**gateway_auth)[0]
    assert msg['type']=='message' and msg['role']=='assistant' and msg['model']==name
    assert msg['content']==[{'type':'text','text':'ok'}] and msg['stop_reason']=='end_turn'
    assert msg['usage']['input_tokens']==3 and msg['usage']['output_tokens']==2
    msg_stream=call('/v1/messages',{'model':name,'max_tokens':32,'stream':True,'messages':[{'role':'user','content':'hello'}]},200,**{'x-api-key':gateway})[0]
    assert 'event: message_start' in msg_stream and 'event: content_block_delta' in msg_stream
    assert '"text":"ok"' in msg_stream and 'event: message_stop' in msg_stream
    err=call('/v1/messages',{'model':name,'messages':[]},400,**{'x-api-key':gateway})[0]
    assert err['type']=='error' and err['error']['type']=='invalid_request_error'
    prev=call('/v1/responses',{'model':name,'input':'hello','previous_response_id':'resp_x'},200,**gateway_auth)[0]
    assert prev['previous_response_id']=='resp_x' and prev['status']=='completed'
    print('PASS model detail, Responses and Messages JSON/SSE conversion')

    # ── Advanced: channel/account failover, first-frame errors, risk gate ──
    remote_secrets={}
    def latest_state(aid):
        return next(x['state'] for x in admin()['accounts'] if x['id']==aid)
    def fresh_accounts(tag,count=2):
        d=admin()
        for x in d['accounts']:
            if x['provider']==pid and x['enabled']:
                change('toggle_account',id=x['id'],enabled=False)
        out=[]
        for _ in range(count):
            key=uuid.uuid4().hex[:8]
            secret='sample-'+key
            aid=change('account',name=name+'-'+tag+'-'+key,provider=pid,capacity=1,secret=secret)['id']
            remote_secrets['Bearer '+secret]=aid
            out.append((aid,'Bearer '+secret))
        return out
    def remote_alias(tag,priority=1,upstream='model-x'):
        alias=name+'-'+tag
        change('route',alias=alias,upstream=upstream,provider=pid,priority=priority)
        key=change('app',name=alias,alias=alias)['key']
        return alias,{'Authorization':'Bearer '+key}

    start=len(calls)
    fa,fauth=remote_alias('fo')
    fresh_accounts('fo',2)
    body=call('/v1/chat/completions',{'model':fa,'stream':True,'messages':[{'role':'user','content':'failover'}]},200,**fauth)[0]
    assert 'ok' in body and '[DONE]' in body
    used=calls[start:]
    assert len(used)==2 and len(set(used))==2
    print('PASS account failover on upstream failure')

    start=len(calls)
    ea,eauth=remote_alias('emb')
    fresh_accounts('emb',2)
    text=call('/v1/responses',{'model':ea,'input':'embedded','stream':True},200,**eauth)[0]
    assert 'event: response.completed' in text and '"text":"ok"' in text
    used=calls[start:]
    assert len(used)==2 and len(set(used))==2
    assert latest_state(remote_secrets[used[0]])=='冷却中'
    print('PASS SSE first-frame embedded error replay and account switch')

    start=len(calls)
    ja,jauth=remote_alias('embj')
    fresh_accounts('embj',2)
    out=call('/v1/chat/completions',{'model':ja,'stream':False,'messages':[{'role':'user','content':'embedded-json'}]},200,**jauth)[0]
    assert out['choices'][0]['message']['content']=='ok'
    used=calls[start:]
    assert len(used)==2 and len(set(used))==2
    print('PASS JSON response embedded error and account switch')

    start=len(calls)
    ea2,eauth2=remote_alias('embjf')
    embf=fresh_accounts('embjf',2)
    err=call('/v1/chat/completions',{'model':ea2,'stream':False,'messages':[{'role':'user','content':'embedded-json-fail'}]},502,**eauth2)[0]
    assert err['error']['message']=='上游流内错误'
    used=calls[start:]
    assert len(used)==2 and len(set(used))==2
    assert all(latest_state(aid)=='冷却中' for aid,_ in embf)
    print('PASS embedded error exhausting accounts')

    start=len(calls)
    ra,rauth=remote_alias('risk')
    raccts=fresh_accounts('risk',2)
    t0=time.time()
    err=call('/v1/chat/completions',{'model':ra,'stream':False,'messages':[{'role':'user','content':'risk-fail'}]},502,**rauth)[0]
    elapsed=time.time()-t0
    assert elapsed>=2.9, elapsed
    assert err['error']['message']=='上游风控拦截，退避重试后仍失败'
    used=calls[start:]
    assert len(used)==4 and len(set(used))==2
    assert all(latest_state(aid)=='可用' for aid,_ in raccts)
    print('PASS risk gate whole-chain backoff retry once without punishing accounts')

    start=len(calls)
    rra,rrauth=remote_alias('riskok')
    rraccts=fresh_accounts('riskok',2)
    t0=time.time()
    out=call('/v1/chat/completions',{'model':rra,'stream':False,'messages':[{'role':'user','content':'risk-recover'}]},200,**rrauth)[0]
    elapsed=time.time()-t0
    assert elapsed>=2.9, elapsed
    assert out['choices'][0]['message']['content']=='ok'
    used=calls[start:]
    assert len(used)==3
    assert all(latest_state(aid)=='可用' for aid,_ in rraccts)
    print('PASS risk gate recovery on second chain pass')

    # ── Advanced: cross-channel failover (remote -> native qwen) ──
    d=admin()
    qprov=next((p for p in d['providers'] if p['base']=='cpa://qwen'),None)
    qpid=qprov['id'] if qprov else change('provider',name='qwen-'+uuid.uuid4().hex[:8],base='cpa://qwen')['id']
    for x in admin()['accounts']:
        if x['provider']==qpid and x['enabled']:
            change('toggle_account',id=x['id'],enabled=False)
    qacct=change('account',name=name+'-qwen-'+uuid.uuid4().hex[:6],provider=qpid,capacity=1,secret='test-access')['id']
    assert admin('discover',{'id':qacct})['models']==['demo']
    start=len(calls)
    ca=name+'-channel'
    fresh_accounts('chan',2)
    change('route',alias=ca,upstream='model-x',provider=pid,priority=1)
    change('route',alias=ca,upstream='demo',provider=qpid,priority=2)
    capp=change('app',name=ca,alias=ca)
    cauth={'Authorization':'Bearer '+capp['key']}
    resp=call('/v1/responses',{'model':ca,'input':'channel-fail'},200,**cauth)[0]
    assert resp['status']=='completed' and resp['output'][0]['content'][0]['text']=='ok'
    assert len(calls)-start==2
    latest=next(x for x in admin()['requests'] if x['model']==ca)
    assert latest['account_id']==qacct
    print('PASS cross-channel failover in priority order')

    ua=name+'-qonly'
    change('route',alias=ua,upstream='demo',provider=qpid,priority=1)
    uapp=change('app',name=ua,alias=ua)
    uauth={'Authorization':'Bearer '+uapp['key']}
    err=call('/v1/images/generations',{'model':ua,'prompt':'cat'},502,**uauth)[0]
    assert err['error']['code']=='image_failed' and err['error']['message']=='所选渠道均不支持图片生成（当前仅豆包 Seedream 提供）'
    print('PASS image route filtering rejects unsupported channels')

    # ── Advanced: image generation API ──
    fresh_accounts('img',2)
    ia=name+'-img'
    change('route',alias=ia,upstream='model-x',provider=pid,priority=1)
    iapp=change('app',name=ia,alias=ia)
    iauth={'Authorization':'Bearer '+iapp['key']}
    err=call('/v1/images/generations',{'model':ia,'prompt':'x'},401)[0]
    assert err['error']['message']=='需要应用密钥'
    err=call('/v1/images/generations',code=401)[0]
    assert err['error']['message']=='需要应用密钥'
    err=call('/v1/images/generations',code=405,**iauth)[0]
    assert err['error']['code']=='method_not_allowed'
    err=call('/v1/images/generations',code=400,raw='not-json',**iauth)[0]
    assert err['error']['code']=='invalid_json'
    err=call('/v1/images/generations',[],400,**iauth)[0]
    assert err['error']['code']=='invalid_json'
    err=call('/v1/images/generations',{'model':ia,'prompt':'  '},400,**iauth)[0]
    assert err['error']['code']=='missing_prompt' and err['error']['message']=='缺少 prompt'
    err=call('/v1/images/generations',{'model':ia,'prompt':'x','n':'two'},400,**iauth)[0]
    assert err['error']['code']=='invalid_json'
    err=call('/v1/images/generations',{'model':name+'-missing','prompt':'x'},400,**gateway_auth)[0]
    assert err['error']['code']=='model_not_found'
    err=call('/v1/images/generations',{'model':name,'prompt':'x'},403,**iauth)[0]
    assert err['error']['code']=='forbidden' and err['error']['message']=='模型未授权'
    out=call('/v1/images/generations',{'model':ia,'prompt':'img','n':1,'size':'1024x1024','ratio':'1:1'},200,**iauth)[0]
    assert isinstance(out['created'],int) and out['data']==[{'url':'http://127.0.0.1:3419/img/good.png'}]
    assert out['usage']=={'generated_images':1,'output_tokens':1327,'total_tokens':1327}
    body=image_bodies['img']
    assert body['n']==1 and body['size']=='1024x1024' and body['ratio']=='1:1' and body['model']=='model-x' and body['prompt']=='img'
    out=call('/api/v3/images/generations',{'model':ia,'prompt':'img','n':0},200,**iauth)[0]
    assert len(out['data'])==2 and out['usage']=={'generated_images':2,'output_tokens':2654,'total_tokens':2654}
    out=call('/v1/images/generations',{'model':ia,'prompt':'img','response_format':'b64_json'},200,**iauth)[0]
    assert len(out['data'])==2 and all('b64_json' in x and 'url' not in x for x in out['data'])
    assert base64.b64decode(out['data'][0]['b64_json'])==PNG_BYTES
    assert any(path=='/img/good.png' and ua==IMAGE_UA for path,ua in image_gets)
    out=call('/v1/images/generations',{'model':ia,'prompt':'b64','response_format':'b64_json'},200,**iauth)[0]
    assert out['data']==[{'b64_json':'QUJD'}] and out['usage']['generated_images']==1
    out=call('/v1/images/generations',{'model':ia,'prompt':'badimg','response_format':'b64_json'},200,**iauth)[0]
    assert out['data']==[{'url':'http://127.0.0.1:3419/img/missing.png'}]
    start=len(image_calls)
    out=call('/v1/images/generations',{'model':ia,'prompt':'img-failover'},200,**iauth)[0]
    assert len(out['data'])==2
    used=image_calls[start:]
    assert len(used)==2 and len(set(used))==2
    start=len(image_calls)
    err=call('/v1/images/generations',{'model':ia,'prompt':'empty'},502,**iauth)[0]
    assert err['error']['code']=='image_failed' and err['error']['message']=='上游未返回图片'
    assert len(image_calls)-start==2
    start=len(image_calls)
    err=call('/v1/images/generations',{'model':ia,'prompt':'img-allfail'},502,**iauth)[0]
    assert err['error']['code']=='image_failed' and err['error']['message']=='上游图片生成失败'
    assert len(image_calls)-start==2
    print('PASS image validation, b64 conversion/fallback, failover and usage')

    # ── Advanced: translator tool/reasoning/history/multimodal ──
    fresh_accounts('tool',2)
    ta=name+'-tool'
    change('route',alias=ta,upstream='model-x',provider=pid,priority=1)
    tapp=change('app',name=ta,alias=ta)
    tauth={'Authorization':'Bearer '+tapp['key']}
    tool_def=[{'name':'lookup','description':'look up','input_schema':{'type':'object','properties':{'q':{'type':'integer'}},'required':['q']}}]
    r=call('/v1/messages',{'model':ta,'max_tokens':64,'tools':tool_def,'messages':[{'role':'user','content':'tool'}]},200,**tauth)[0]
    assert r['stop_reason']=='tool_use' and r['model']==ta
    types=[b['type'] for b in r['content']]
    assert 'thinking' in types and 'tool_use' in types
    tu=next(b for b in r['content'] if b['type']=='tool_use')
    assert tu['name']=='lookup' and tu['input']=={'q':1}
    assert r['usage']=={'input_tokens':8,'output_tokens':4,'cache_read_input_tokens':2}
    r=call('/v1/responses',{'model':ta,'input':'tool','tools':[{'type':'function','name':'lookup','parameters':{'type':'object','properties':{'q':{'type':'integer'}}}}]},200,**tauth)[0]
    assert r['status']=='completed'
    out_types=[i['type'] for i in r['output']]
    assert 'reasoning' in out_types and 'function_call' in out_types
    fc=next(i for i in r['output'] if i['type']=='function_call')
    assert fc['name']=='lookup' and fc['call_id']=='call_1' and json.loads(fc['arguments'])=={'q':1}
    assert r['usage']=={'input_tokens':10,'input_tokens_details':{'cached_tokens':2},'output_tokens':4,'total_tokens':14}
    stream=call('/v1/responses',{'model':ta,'input':'tool','stream':True,'tools':[{'type':'function','name':'lookup','parameters':{'type':'object'}}]},200,**tauth)[0]
    assert 'event: response.created' in stream and 'event: response.reasoning_summary_text.delta' in stream
    assert 'event: response.function_call_arguments.delta' in stream and 'event: response.function_call_arguments.done' in stream
    assert 'event: response.completed' in stream and '[DONE]' not in stream
    assert '"name":"lookup"' in stream and '"call_id":"call_1"' in stream and '"total_tokens":14' in stream
    stream=call('/v1/messages',{'model':ta,'max_tokens':64,'stream':True,'tools':tool_def,'messages':[{'role':'user','content':'tool'}]},200,**tauth)[0]
    assert 'event: message_start' in stream and '"type":"thinking"' in stream
    assert '"type":"tool_use"' in stream and 'input_json_delta' in stream
    assert '"stop_reason":"tool_use"' in stream and 'event: message_stop' in stream
    history=[{'role':'user','content':'history'},{'role':'assistant','content':[{'type':'thinking','thinking':'plan'},{'type':'tool_use','id':'tu1','name':'lookup','input':{'q':1}}]},{'role':'user','content':[{'type':'tool_result','tool_use_id':'tu1','content':'out'}]}]
    r=call('/v1/messages',{'model':ta,'max_tokens':64,'tools':tool_def,'thinking':{'type':'enabled','budget_tokens':2048},'messages':history},200,**tauth)[0]
    assert r['content']==[{'type':'text','text':'ok'}]
    sent=chat_bodies['history']
    assert sent['stream'] is True and sent['stream_options']['include_usage'] is True
    assert sent['reasoning_effort']=='medium'
    assistant=next(m for m in sent['messages'] if m.get('role')=='assistant')
    assert assistant['reasoning_content']=='plan'
    tc=assistant['tool_calls'][0]
    assert tc['id']=='tu1' and tc['function']['name']=='lookup' and json.loads(tc['function']['arguments'])=={'q':1}
    tool_msg=next(m for m in sent['messages'] if m.get('role')=='tool')
    assert tool_msg['tool_call_id']=='tu1' and tool_msg['content']=='out'
    r=call('/v1/responses',{'model':ta,'input':[{'role':'user','content':[{'type':'input_text','text':'multimodal'},{'type':'input_image','image_url':'data:image/png;base64,AAAA','detail':'high'},{'type':'input_file','filename':'a.txt','file_data':'data:text/plain;base64,QkM='},{'type':'input_audio','input_audio':{'data':'QUJD','format':'wav'}},{'type':'input_video','video_url':'https://example.org/v.mp4'}]}]},200,**tauth)[0]
    parts=chat_bodies['multimodal']['messages'][0]['content']
    assert any(p.get('type')=='text' and p.get('text')=='multimodal' for p in parts)
    assert any(p.get('type')=='image_url' and p['image_url']['url']=='data:image/png;base64,AAAA' and p['image_url'].get('detail')=='high' for p in parts)
    assert any(p.get('type')=='file' and p['file'].get('filename')=='a.txt' for p in parts)
    assert any(p.get('type')=='input_audio' and p['input_audio'].get('format')=='wav' for p in parts)
    assert any(p.get('type')=='video_url' and p['video_url'].get('url')=='https://example.org/v.mp4' for p in parts)
    r=call('/v1/messages',{'model':ta,'max_tokens':64,'messages':[{'role':'user','content':[{'type':'text','text':'claude-media'},{'type':'image','source':{'type':'base64','media_type':'image/png','data':'AAAA'}},{'type':'document','source':{'type':'base64','media_type':'text/plain','data':'QkM='},'filename':'b.txt'}]}]},200,**tauth)[0]
    parts=chat_bodies['claude-media']['messages'][0]['content']
    assert any(p.get('type')=='image_url' and p['image_url']['url']=='data:image/png;base64,AAAA' for p in parts)
    assert any(p.get('type')=='file' and p['file'].get('filename')=='b.txt' and p['file']['file_data']=='data:text/plain;base64,QkM=' for p in parts)
    print('PASS translator tools, reasoning, usage, history and multimodal conversion')

    call('/admin/logout',{},204,Cookie=cookie)
    call('/admin/data',code=401,Cookie=cookie)
    print('PASS: auth, discover, publication, scoped key, JSON, SSE, balancing, drain, capacity, cooldown, usage, revoke, logout')

if __name__ == '__main__':
    with ThreadingHTTPServer(('127.0.0.1',3419),Fixture) as server:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        try:run()
        finally:server.shutdown()
