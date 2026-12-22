"""Loopback only. Run after workflow.py against the MH_TEST server."""
import time
from workflow import call, json, pathlib, uuid

cookie = call('/admin/login', {'password': pathlib.Path('.local/admin').read_text().strip()})[1].getheader('Set-Cookie').split(';')[0]
def admin(path='data', v=None, code=200):
    return call('/admin/'+path, v, code, Cookie=cookie)[0]

def check_identity(aid, expected):
    for _ in range(60):
        data=admin()
        a=next(a for a in data['accounts'] if a['id']==aid)
        assert 'upstream_id' not in a
        if a['login_name']==expected+'@example.org':
            return
        time.sleep(.1)
    raise AssertionError('upstream identity did not refresh')
def change(action, code=200, **args):
    return admin('change', dict(action=action, **args), code)

name = 'cn-'+uuid.uuid4().hex[:10]
base = 'qodercn://cn'
data = admin()
assert base in data['bases']
pid = next((p['id'] for p in data['providers'] if p['base']==base), None)
if pid is None:
    pid = change('provider', name='Qoder CN', base=base)['id']
for a in data['accounts']:
    if a['provider']==pid and a['enabled']:
        change('toggle_account', id=a['id'], enabled=False)
pat = 'test-domestic-pat'
for secret in ('global:'+pat, 'intl:'+pat, 'short', '{bad json', json.dumps(dict(region='global',pat=pat))):
    change('account', 400, name=name, provider=pid, capacity=1, secret=secret)
aid = change('account', name=name, provider=pid, capacity=1, secret='cn:'+pat,login_name='forged')['id']
check_identity(aid,'cn-pat-008')
assert pat not in json.dumps(admin())
catalog=admin('discover', {'id':aid})
assert catalog['models']==['auto','Test Model']
assert catalog['items'][0]['rate']=='1.5x' and catalog['items'][1]['rate']=='免费'
assert admin('catalog',{'id':aid}) == catalog
assert not catalog['failed'] and catalog['next'] > catalog['updated']
route_id=change('route', alias=name, upstream='Auto', provider=pid, priority=1)['id']
key = change('app', name=name, alias=name)['key']

def chat(text, code=200, **params):
    return call('/v1/chat/completions', dict(model=name, messages=[dict(role='user',content=text)], **params), code, Authorization='Bearer '+key)[0]

assert chat('nometer')['usage']==dict(cost_usd=0.002,credits=0.1)
stats=next(r for r in admin()['usage'] if r['model']==name)
assert stats['missing']==1 and stats['tokens'] is None and stats['credits']==0.1
estimated=chat('estimated')
assert estimated['usage']==dict(prompt_tokens=64,completion_tokens=2,total_tokens=66,
    estimated=True,cost_usd=0.002,credits=0.1)
stats=next(r for r in admin()['usage'] if r['model']==name)
assert stats['tokens']==66 and stats['estimated']==1 and stats['missing']==1
for text in ['test','delta','finalonly']:
    completion = chat(text)
    assert completion['choices'][0]['message']['content']=='你好'
    assert completion['usage']['total_tokens']==6
stream = chat('test',stream=True)
assert stream.endswith('data: [DONE]\n\n') and name in stream and '你' in stream and '好' in stream
chat('test',200,tools=[])
assert '结束' in chat('truncated',502)['error']['message']
for phrase,category in [('badmodel','模型 ID'),('unauthed','登录失效'),('networkissue','网络连接')]:
    message=chat(phrase,502)['error']['message']
    assert category in message and 'fixture-secret' not in message
for phrase in ('exhausted','cooling'):
    message=chat(phrase,429)['error']['message']
    assert '112' in message and 'fixture-secret' not in message
limited=next(a for a in admin()['accounts'] if a['id']==aid)
assert limited['enabled'] and limited['state']=='额度已达上限'
assert '112' in admin()['requests'][0]['detail']
board=admin('dashboard')
assert len(board['history'])==30 and board['last_error']['status']==429
assert '112' in board['last_error']['detail'] and board['history'][0]['input']>=4
assert board['history'][0]['credits']>=0.1 and board['history'][0]['cached']>=1
admin('quota',{'id':aid})
recovered=next(a for a in admin()['accounts'] if a['id']==aid)
assert recovered['state']=='可用' and recovered['quota']['remaining']==75 and 'userId' not in recovered['quota']
assert admin('dashboard')['tasks'][0]['task']=='配额巡检'
assert board['signals'][str(route_id)]['status']==429
chat('test')
healthy=admin('dashboard')
assert healthy['signals'][str(route_id)]['status']==200
assert healthy['last_error'] is None or healthy['last_error']['model']!=name
assert any(r['status']==429 and r['model']==name for r in admin()['requests'])
print('PASS dashboard diagnostics, 30-day trend, metering, quota sync and recovery')
change('rotate',id=aid,secret=pat)
assert admin('discover',{'id':aid})['models'][0]=='auto'
change('toggle_account',id=aid,enabled=True)
chat('quota',429)
chat('cooldown',503)
change('rotate',id=aid,secret=json.dumps(dict(region='cn',api_key=pat)))
assert admin('catalog',{'id':aid})['models']==[]
assert admin('discover', {'id':aid})['models'][0]=='auto'
change('toggle_account',id=aid,enabled=True)
chat('expired',502)
assert not next(a['enabled'] for a in admin()['accounts'] if a['id']==aid)
print('PASS Qoder CN import, discovery, alias, text, SSE, errors, cooldown, rotation, suspension')

# The login URL is a fixture. Never navigate to it.
def device(op, code=200, **fields):
    return admin('qodercn', dict(op=op, **fields), code)
def start():
    return device('start',action='account',provider=pid,name=name+'-device',capacity=1)
def finish(login):
    for _ in range(30):
        r = device('poll',id=login['id'])
        if not r.get('pending'):
            return r['id']
        time.sleep(.1)
    raise AssertionError('login stalled')

login = start()
assert device('poll',id=login['id'])['pending']
other = call('/admin/login', {'password':pathlib.Path('.local/admin').read_text().strip()})[1].getheader('Set-Cookie').split(';')[0]
call('/admin/qodercn',dict(op='poll',id=login['id']),410,Cookie=other)
device('cancel',id=login['id'])
device('poll',410,id=login['id'])
login = start()
assert set(login)=={'id','url'}
device_id = finish(login)
check_identity(device_id,"cn-browser-007")
device('poll',410,id=login['id'])
assert 'fixture-device-login' not in json.dumps(admin())
assert admin('discover',{'id':device_id})['models'][0]=='auto'
assert chat('device')['choices'][0]['message']['content']=='你好'
login=device('start',action='rotate',id=device_id)
assert finish(login)==device_id
assert not next(a['enabled'] for a in admin()['accounts'] if a['id']==device_id)
login=device('start',action='rotate',id=device_id)
change('rotate',id=device_id,secret=pat,login_name='forged')
check_identity(device_id,'cn-pat-008')
time.sleep(1)
device('poll',409,id=login['id'])
assert admin('discover',{'id':device_id})['models'][0]=='auto'
print('PASS device login, cancellation, session isolation, single use, refresh, chat, rotation race')
