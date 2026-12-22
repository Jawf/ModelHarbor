"""Exercise built-in adapters without contacting upstreams, on MH_TEST only."""
from workflow import call, pathlib, uuid, json, time

cookie = call('/admin/login', {'password':pathlib.Path('.local/admin').read_text().strip()})[1].getheader('Set-Cookie').split(';')[0]
def admin(path='data',body=None,code=200):
    return call('/admin/'+path,body,code,Cookie=cookie)[0]
def change(action,code=200,**fields):
    return admin('change',dict(action=action,**fields),code)

data=admin()
assert 'http://127.0.0.1:3419/v1' in data['bases']
assert len([b for b in data['bases'] if b.startswith('cpa://')])==8
change('provider',400,name='invalid',base='cpa://unknown')
for base in [b for b in data['bases'] if b.startswith('cpa://')]:
    tag=base[6:]
    name=tag+'-'+uuid.uuid4().hex[:8]
    pid=next((p['id'] for p in data['providers'] if p['base']==base),None) or change('provider',name=tag,base=base)['id']
    for a in data['accounts']:
        if a['enabled'] and a['provider']==pid:
            change('toggle_account',id=a['id'],enabled=False)
    form=dict(action='account',provider=pid,capacity=1,name=name)
    change(**form,secret='bad input',code=400)
    if tag=='qwen':
        admin('authorize',dict(op='start',**form),400)
        aid=change(**form,secret='test-access')['id']
    else:
        start=admin('authorize',dict(op='start',**form))
        assert start['url']=='https://example.org/'+tag
        poll=dict(op='poll',id=start['id'])
        for i in range(50):
            result=admin('authorize',poll)
            if not result.get('pending'):break
            time.sleep(.05)
        aid=result['id']
        admin('authorize',poll,410)
    assert next(a for a in admin()['accounts'] if a['id']==aid)['login_name']==tag+'@example.org'
    assert admin('discover',{'id':aid})['models']==['demo']
    change('route',alias=name,provider=pid,upstream='demo',priority=1)
    key=change('app',name=name,alias=name)['key']
    for stream in (True,False):
        result=call('/v1/chat/completions',dict(model=name,messages=[dict(role='user',content='test')],stream=stream),Authorization='Bearer '+key)[0]
        assert '[DONE]' in result if stream else result['choices'][0]['message']['content']=='ok'
    assert 'test-private' not in json.dumps(admin()) and 'test-refreshed' not in json.dumps(admin())
    if tag=='doubao':
        image=call('/v1/images/generations',dict(model=name,prompt='cat',n=1,size='1024x1024'),Authorization='Bearer '+key)[0]
        assert image['data']==[{'url':'http://127.0.0.1:3419/img/doubao.png'}]
        assert image['usage']=={'generated_images':1,'output_tokens':1327,'total_tokens':1327}
        print('PASS image',tag)
    print('PASS',tag)
