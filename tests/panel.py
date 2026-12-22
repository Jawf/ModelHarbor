"""Panel API, published media routes and gateway 405 contracts on MH_TEST."""
from workflow import call, pathlib, uuid, json, time
import http.client as http
from concurrent.futures import ThreadPoolExecutor
import os

PASSWORD = pathlib.Path('.local/admin').read_text().strip()
TAG = uuid.uuid4().hex[:8]


def request(method, path, body=None, code=200, headers=None):
    c = http.HTTPConnection('127.0.0.1', 3418, timeout=20)
    data = None if body is None else json.dumps(body)
    h = {'Content-Type': 'application/json'}
    if headers:
        h.update(headers)
    c.request(method, path, data, h)
    r = c.getresponse()
    text = r.read().decode()
    c.close()
    assert r.status == code, (method, path, r.status, code, text[:300])
    return (json.loads(text or '{}'), r)


def sse_event(res):
    lines = []
    while True:
        line = res.readline()
        assert line, 'SSE stream closed early'
        text = line.decode().rstrip('\r\n')
        if text == '':
            return lines
        lines.append(text)


def main():
    # Panel auth contracts.
    e = call('/api/overview', code=401)[0]
    assert e == {'error': '未登录'}
    bad = call('/api/auth', {'password': PASSWORD + '-wrong'}, 401)[0]
    assert bad == {'error': '密码错误'}
    call('/api/auth', raw='{bad', code=401)
    call('/api/auth', code=405)
    body, resp = call('/api/auth', {'password': PASSWORD})
    assert body == {'ok': True}
    sc = resp.getheader('Set-Cookie')
    assert sc and 'ccpa_session=' in sc and 'HttpOnly' in sc
    assert 'Path=/' in sc and 'Max-Age=604800' in sc
    cookie = sc.split(';')[0]

    created = []
    orig_settings = call('/api/settings', Cookie=cookie)[0]
    orig_key = orig_settings.get('api_key', '')
    assert isinstance(orig_key, str)
    publish_snapshot = call('/api/publish', Cookie=cookie)[0]
    assert isinstance(publish_snapshot.get('models'), list)
    assert isinstance(publish_snapshot.get('usd_cny'), (int, float))
    assert isinstance(publish_snapshot.get('channel_stats'), dict)
    restore_publish = {
        'models': publish_snapshot['models'],
        'usd_cny': publish_snapshot['usd_cny'],
    }
    pub_changed = False
    settings_changed = False

    def overview_account(uid):
        ov = call('/api/overview', Cookie=cookie)[0]
        return ov, next((a for a in ov['accounts'] if a.get('uid') == uid), None)

    def wait_account(uid, pred, timeout=10):
        deadline = time.time() + timeout
        last = None
        while time.time() < deadline:
            ov, acc = overview_account(uid)
            last = acc
            if acc is not None and pred(acc):
                return ov, acc
            time.sleep(0.2)
        raise AssertionError(('account did not reach expected state', uid, last))

    try:
        # Overview is safe and bounded.
        ov = call('/api/overview', Cookie=cookie)[0]
        for key in [
            'accounts', 'account_total', 'provider_count', 'model_count', 'today',
            'today_by_model', 'usage_days', 'schedule', 'total_credits',
            'total_ide_credits', 'qwen_remaining', 'qoder_remaining',
            'qwenwork_remaining', 'usd_cny', 'gateway_url', 'listen', 'api_key',
            'data_dir', 'now',
        ]:
            assert key in ov, key
        assert isinstance(ov['accounts'], list)
        assert ov['account_total'] == len(ov['accounts'])
        assert isinstance(ov['provider_count'], dict)
        assert isinstance(ov['model_count'], dict)
        assert isinstance(ov['today_by_model'], list)
        assert isinstance(ov['usage_days'], dict) and 'd7' in ov['usage_days']
        assert isinstance(ov['schedule'], dict)
        raw_ov = json.dumps(ov)
        assert 'test-private' not in raw_ov and 'test-refreshed' not in raw_ov
        for acc in ov['accounts']:
            assert 'secret' not in acc and 'access_token' not in acc

        # Import validation and isolated accounts.
        call('/api/import', {}, 400, Cookie=cookie)
        call('/api/import', {'provider': 'doubao'}, 400, Cookie=cookie)
        e = call('/api/import', {'provider': 'no-such-' + TAG, 'credential': 'x'}, 400,
                 Cookie=cookie)[0]
        assert '未知平台' in e['error']
        call('/api/import', {'provider': 'doubao', 'credential': 'bad input'}, 400,
             Cookie=cookie)
        norm_uid = 'doubao+p' + TAG + '@example.org'
        r = call('/api/import', {'provider': 'doubao', 'credential': 'test-access-p' + TAG},
                 Cookie=cookie)[0]
        assert r['ok'] is True and r['uid'] == norm_uid
        created.append(('doubao', norm_uid))
        fail_uid = 'doubao+f' + TAG + '@example.org'
        r = call('/api/import', {'provider': 'doubao', 'credential': 'test-fail-f' + TAG},
                 Cookie=cookie)[0]
        assert r['ok'] is True and r['uid'] == fail_uid
        created.append(('doubao', fail_uid))
        exp_uid = 'doubao+expire-' + TAG + '@example.org'
        marker = '/tmp/mh-refresh-expire-' + TAG
        try:
            os.remove(marker)
        except OSError:
            pass
        r = call('/api/import',
                 {'provider': 'doubao', 'credential': 'test-access-expire-' + TAG},
                 Cookie=cookie)[0]
        assert r['ok'] is True and r['uid'] == exp_uid
        created.append(('doubao', exp_uid))

        # Concurrent requests share one serialized refresh for an expiring token.
        def checkin_expired(_):
            return call('/api/accounts/action',
                        {'provider': 'doubao', 'uid': exp_uid, 'action': 'checkin'},
                        Cookie=cookie)[0]
        with ThreadPoolExecutor(max_workers=5) as pool:
            results = list(pool.map(checkin_expired, range(5)))
        assert all(x['ok'] is True for x in results), results

        # Background maintenance fills quota and check-in, and auth failures flag relogin.
        _, acc = wait_account(norm_uid, lambda a: a.get('quota') and a.get('checkin_today'))
        q = acc['quota']
        assert q['used'] == 10 and q['limit'] == 100 and q['remaining'] == 90
        assert q['healthy'] is True and q['exceeded'] is False and q['unit'] == 'credits'
        ci = acc['checkin_today']
        assert ci['ok'] is True and ci.get('credits_earned') == 3
        assert acc['status'] == 'ok' and acc['disabled'] is False
        _, fail_acc = wait_account(fail_uid, lambda a: a.get('needs_relogin') and a['disabled'])
        assert fail_acc['status'] == 'disabled'

        # Account list never exposes secrets; actions cover normal and error paths.
        accs = call('/api/accounts', Cookie=cookie)[0]['accounts']
        assert any(a['uid'] == norm_uid for a in accs)
        raw_accs = json.dumps(accs)
        assert 'test-private' not in raw_accs and 'fail-private' not in raw_accs
        assert 'secret' not in raw_accs
        call('/api/accounts/action', {'provider': 'doubao', 'action': 'checkin'}, 400,
             Cookie=cookie)
        call('/api/accounts/action',
             {'provider': 'no-such-' + TAG, 'uid': norm_uid, 'action': 'checkin'}, 404,
             Cookie=cookie)
        call('/api/accounts/action',
             {'provider': 'doubao', 'uid': 'missing-' + TAG, 'action': 'checkin'}, 404,
             Cookie=cookie)
        call('/api/accounts/action',
             {'provider': 'doubao', 'uid': norm_uid, 'action': 'bogus'}, 400,
             Cookie=cookie)
        ci1 = call('/api/accounts/action',
                   {'provider': 'doubao', 'uid': norm_uid, 'action': 'checkin'},
                   Cookie=cookie)[0]
        assert ci1['ok'] is True and ci1.get('credits_earned') == 3 and ci1['message']
        ci2 = call('/api/accounts/action',
                   {'provider': 'doubao', 'uid': norm_uid, 'action': 'checkin'},
                   Cookie=cookie)[0]
        assert ci2['ok'] is True and ci2['message']
        q2 = call('/api/accounts/action',
                  {'provider': 'doubao', 'uid': norm_uid, 'action': 'quota'},
                  Cookie=cookie)[0]
        assert q2['remaining'] == 90 and q2['used'] == 10 and q2['limit'] == 100
        assert q2['healthy'] is True and q2['exceeded'] is False
        rt = call('/api/accounts/action',
                  {'provider': 'doubao', 'uid': norm_uid, 'action': 'refresh_token'},
                  Cookie=cookie)[0]
        assert rt['ok'] is True and isinstance(rt['changed'], bool)
        assert rt['expires_at'] == 4102444800
        call('/api/accounts/action',
             {'provider': 'doubao', 'uid': norm_uid, 'action': 'resume'}, 400,
             Cookie=cookie)
        # Failing credentials surface token/checkin errors and can be resumed.
        eq = call('/api/accounts/action',
                  {'provider': 'doubao', 'uid': fail_uid, 'action': 'quota'}, 500,
                  Cookie=cookie)[0]
        assert 'token 刷新失败' in eq['error']
        ert = call('/api/accounts/action',
                   {'provider': 'doubao', 'uid': fail_uid, 'action': 'refresh_token'}, 500,
                   Cookie=cookie)[0]
        assert '凭据刷新失败' in ert['error']
        eci = call('/api/accounts/action',
                   {'provider': 'doubao', 'uid': fail_uid, 'action': 'checkin'},
                   Cookie=cookie)[0]
        assert eci['ok'] is False and eci.get('credits_earned', 0) == 0 and eci['message']
        wait_account(fail_uid, lambda a: a.get('needs_relogin') and a['disabled'])
        rs = call('/api/accounts/action',
                  {'provider': 'doubao', 'uid': fail_uid, 'action': 'resume'},
                  Cookie=cookie)[0]
        assert rs == {'ok': True, 'needs_relogin': False}
        wait_account(fail_uid, lambda a: not a['needs_relogin'] and not a['disabled'])
        # Toggle both directions.
        t1 = call('/api/accounts/action',
                  {'provider': 'doubao', 'uid': norm_uid, 'action': 'toggle'},
                  Cookie=cookie)[0]
        assert t1 == {'ok': True, 'disabled': True}
        _, acc = overview_account(norm_uid)
        assert acc['disabled'] is True and acc['status'] == 'disabled'
        t2 = call('/api/accounts/action',
                  {'provider': 'doubao', 'uid': norm_uid, 'action': 'toggle'},
                  Cookie=cookie)[0]
        assert t2 == {'ok': True, 'disabled': False}
        _, acc = overview_account(norm_uid)
        assert acc['disabled'] is False and acc['status'] == 'ok'

        # Login start/poll success and validation.
        e = call('/api/login/start', {'provider': 'no-such-' + TAG}, 400, Cookie=cookie)[0]
        assert '未知平台' in e['error']
        e = call('/api/login/poll', {'id': 'missing-' + TAG}, 400, Cookie=cookie)[0]
        assert '登录会话不存在或已过期' in e['error']
        e = call('/api/login/start', {'provider': 'qwen'}, 400, Cookie=cookie)[0]
        assert 'Qwen 请使用令牌接入' in e['error']
        start = call('/api/login/start', {'provider': 'doubao', 'mode': 'legacy'},
                     Cookie=cookie)[0]
        assert start['url'] == 'https://example.org/doubao'
        assert start['provider'] == 'doubao' and start['user_code'] == ''
        assert start['id']
        polled = None
        for _ in range(50):
            polled = call('/api/login/poll', {'id': start['id']}, Cookie=cookie)[0]
            if polled.get('status') != 'pending':
                break
            time.sleep(0.1)
        assert polled and polled['status'] == 'ok', polled
        login_uid = polled['account']['uid']
        assert login_uid == 'doubao+legacy@example.org'
        created.append(('doubao', login_uid))
        again = call('/api/login/poll', {'id': start['id']}, Cookie=cookie)[0]
        assert again['status'] == 'ok' and again['account']['uid'] == login_uid

        # Settings validation, effective key switch and restore.
        call('/api/settings', {}, 400, Cookie=cookie)
        call('/api/settings', {'api_key': 123}, 400, Cookie=cookie)
        call('/api/settings', {'api_key': 'short'}, 400, Cookie=cookie)
        call('/api/settings', {'api_key': 'has space in it'}, 400, Cookie=cookie)
        temp_key = 'qa-temp-key-' + TAG
        settings_changed = True
        r = call('/api/settings', {'api_key': temp_key}, Cookie=cookie)[0]
        assert r == {'ok': True, 'auth_disabled': False}
        s2 = call('/api/settings', Cookie=cookie)[0]
        assert s2.get('api_key') == temp_key and 'auth_disabled' not in s2
        call('/v1/models', code=401)
        call('/v1/models', Authorization='Bearer ' + temp_key)
        if orig_key:
            call('/v1/models', Authorization='Bearer ' + orig_key, code=401)
        r = call('/api/settings', {'api_key': orig_key}, Cookie=cookie)[0]
        settings_changed = False
        assert r == {'ok': True, 'auth_disabled': orig_key == ''}
        s3 = call('/api/settings', Cookie=cookie)[0]
        assert s3.get('api_key', '') == orig_key
        assert s3.get('auth_disabled', False) is (orig_key == '')

        # SSE: connected banner and broadcast update.
        conn = http.HTTPConnection('127.0.0.1', 3418, timeout=10)
        conn.request('GET', '/api/stream/events', headers={'Cookie': cookie})
        res = conn.getresponse()
        assert res.status == 200
        assert 'text/event-stream' in (res.getheader('Content-Type') or '')
        assert res.getheader('Cache-Control') == 'no-cache'
        assert res.getheader('X-Accel-Buffering') == 'no'
        assert sse_event(res) == ['event: connected', 'data: ok']
        call('/api/publish', restore_publish, Cookie=cookie)
        assert sse_event(res) == ['event: update', 'data: refresh']
        res.close()
        conn.close()

        # Publish validation leaves stored models untouched.
        call('/api/publish', raw='{bad', code=400, Cookie=cookie)
        for payload in [
            {'models': [{'id': '', 'channels': [{'provider': 'doubao', 'model': 'demo'}]}]},
            {'models': [
                {'id': 'dup' + TAG, 'channels': [{'provider': 'doubao', 'model': 'demo'}]},
                {'id': 'DUP' + TAG, 'channels': [{'provider': 'doubao', 'model': 'demo'}]},
            ]},
            {'models': [{'id': 'emptyCh', 'channels': []}]},
            {'models': [{'id': 'noCh'}]},
            {'models': [{'id': 'noProv', 'channels': [{'model': 'demo'}]}]},
            {'models': [{'id': 'noModel', 'channels': [{'provider': 'doubao'}]}]},
            {'models': 'x'},
            {'models': [], 'usd_cny': 'x'},
        ]:
            call('/api/publish', payload, 400, Cookie=cookie)
        unchanged = call('/api/publish', Cookie=cookie)[0]
        assert unchanged['models'] == publish_snapshot['models']

        video_id = 'panel-video-' + TAG
        image_id = 'panel-image-' + TAG
        chat_id = 'panel-chat-' + TAG
        our_models = [
            {'id': chat_id, 'type': 'chat', 'strategy': 'weird',
             'channels': [{'provider': 'doubao', 'model': 'demo',
                           'accounts': [norm_uid, ' ' + norm_uid, '']}]},
            {'id': video_id, 'type': 'VIDEO', 'strategy': 'round_robin',
             'pricing': {'per_call': 0.5},
             'channels': [{'provider': 'doubao', 'model': 'demo',
                           'accounts': [norm_uid]}]},
            {'id': image_id, 'type': 'image',
             'channels': [{'provider': 'doubao', 'model': 'demo',
                           'accounts': [norm_uid]}]},
        ]
        pub_changed = True
        posted = call('/api/publish',
                      {'models': publish_snapshot['models'] + our_models, 'usd_cny': 2.5},
                      Cookie=cookie)[0]
        assert posted['ok'] is True and posted['count'] == len(publish_snapshot['models']) + 3
        pub = call('/api/publish', Cookie=cookie)[0]
        ids = [m['id'] for m in pub['models']]
        assert ids == sorted(ids, key=lambda x: (x.lower(), x))
        byid = {m['id']: m for m in pub['models']}
        chat_m = byid[chat_id]
        assert 'type' not in chat_m and chat_m['strategy'] == 'priority'
        assert chat_m['channels'][0]['accounts'] == [norm_uid]
        video_m = byid[video_id]
        assert video_m['type'] == 'video' and video_m['strategy'] == 'round_robin'
        assert video_m['pricing']['per_call'] == 0.5
        image_m = byid[image_id]
        assert image_m['type'] == 'image' and image_m.get('strategy') == 'priority'
        assert pub['usd_cny'] == 2.5

        auth = {}
        if orig_key:
            auth = {'Authorization': 'Bearer ' + orig_key}
        else:
            cur = call('/api/settings', Cookie=cookie)[0]
            if not cur.get('auth_disabled'):
                ac = call('/admin/login', {'password': PASSWORD})[1].getheader(
                    'Set-Cookie').split(';')[0]
                g = call('/admin/gateway', {'op': 'get'}, Cookie=ac)[0]
                auth = {'Authorization': 'Bearer ' + g['key']}

        models = call('/v1/models', **auth)[0]
        listed = {m['id'] for m in models['data']}
        assert {chat_id, image_id, video_id} <= listed
        got = call('/v1/models/' + chat_id, **auth)[0]
        assert got['id'] == chat_id
        call('/v1/models/missing-' + TAG, code=404, **auth)

        # Published kind guards on chat/image endpoints.
        e = call('/v1/chat/completions',
                 {'model': video_id, 'messages': [{'role': 'user', 'content': 'x'}]},
                 400, **auth)[0]
        assert '视频生成模型' in e['error']['message']
        e = call('/v1/chat/completions',
                 {'model': image_id, 'messages': [{'role': 'user', 'content': 'x'}]},
                 400, **auth)[0]
        assert '图片生成模型' in e['error']['message']
        assert '/v1/images/generations' in e['error']['message']
        e = call('/v1/images/generations', {'model': video_id, 'prompt': 'x'},
                 400, **auth)[0]
        assert '视频生成模型' in e['error']['message']
        assert '/api/v3/contents/generations/tasks' in e['error']['message']

        # Video creation validation and error branches.
        if orig_key:
            call('/v1/videos', {'model': video_id, 'prompt': 'x'}, 401)
            call('/v1/videos', {'model': video_id, 'prompt': 'x'}, 401,
                 Authorization='Bearer invalid-' + TAG)
        e = call('/v1/videos', raw='not json', code=400, **auth)[0]
        assert e['error']['code'] == 'invalid_json'
        e = call('/v1/videos', {'model': video_id}, 400, **auth)[0]
        assert e['error']['code'] == 'missing_prompt'
        e = call('/v1/videos',
                 {'model': video_id, 'prompt': 'x',
                  'content': [{'type': 'image_url', 'image_url': {'url': 'http://x'}}]},
                 400, **auth)[0]
        assert e['error']['code'] == 'unsupported'
        e = call('/v1/videos', {'model': 'missing-' + TAG, 'prompt': 'x'}, 400, **auth)[0]
        assert e['error']['code'] == 'model_not_found'
        e = call('/v1/videos', {'model': image_id, 'prompt': 'x'}, 400, **auth)[0]
        assert e['error']['code'] == 'wrong_endpoint'
        e = call('/api/v3/contents/generations/tasks',
                 {'model': video_id, 'prompt': ''}, 400, **auth)[0]
        assert e['error']['code'] == 'missing_prompt'
        e = call('/v1/videos/', code=400, **auth)[0]
        assert e['error']['code'] == 'invalid_task_id'
        e = call('/v1/videos/missing-' + TAG, code=404, **auth)[0]
        assert e['error']['code'] == 'task_not_found'
        e = call('/v1/videos/missing-' + TAG, {'x': 1}, code=405, **auth)[0]
        assert e['error']['code'] == 'method_not_allowed'

        # Video create + poll success path.
        created_video, vresp = call(
            '/v1/videos',
            {'model': video_id, 'prompt': '一只猫 --ratio 16:9 --duration 5'},
            **auth,
        )
        assert created_video['status'] == 'running'
        assert created_video['model'] == video_id and created_video['content'] is None
        vid = created_video['id']
        assert vid.startswith('cgt-')
        assert vresp.getheader('X-Request-Id') == vid
        view = None
        deadline = time.time() + 20
        while time.time() < deadline:
            view = call('/v1/videos/' + vid, **auth)[0]
            if view['status'] != 'running':
                break
            time.sleep(0.3)
        assert view and view['status'] == 'succeeded', view
        assert view['content'] == {'video_url': 'http://127.0.0.1:3419/img/doubao.png'}
        assert view['cover_url'] == '' and view['unwatermarked'] is True
        assert 'error' not in view
        view2 = call('/api/v3/contents/generations/tasks/' + vid, **auth)[0]
        assert view2['status'] == 'succeeded'
        hit = None
        for _ in range(30):
            logs = call('/api/requests?range=today&model=' + video_id,
                        Cookie=cookie)[0]
            hit = next((x for x in logs['entries'] if x['id'] == vid), None)
            if hit and hit.get('status') == 200:
                break
            time.sleep(0.2)
        assert hit and hit['protocol'] == 'video' and hit['unit'] == 'video'
        assert hit['ok'] is True and hit.get('calls') == 1

        # Models / live / requests / usage panel contracts.
        panel_models = call('/api/models', Cookie=cookie)[0]
        assert isinstance(panel_models, dict) and 'doubao' in panel_models
        refreshed = call('/api/models?refresh=1', Cookie=cookie)[0]
        assert isinstance(refreshed, dict)
        assert any(m.get('id') == 'demo' and m.get('credits') == '2x'
                   for m in refreshed.get('doubao', []))
        live = call('/api/live', Cookie=cookie)[0]
        assert isinstance(live.get('links'), list)
        reqs = call('/api/requests?range=weird&limit=0&offset=-3', Cookie=cookie)[0]
        assert reqs['query']['range'] == 'today'
        assert reqs['query']['limit'] == 50 and reqs['query']['offset'] == 0
        for key in ['total', 'ok', 'fail', 'avg_ms', 'p50_ms', 'p90_ms', 'p99_ms',
                    'max_ms', 'avg_first_ms', 'latency_by_model', 'gap_by_client',
                    'by_model', 'by_line', 'by_status', 'by_client',
                    'cost_by_model', 'usage_rows']:
            assert key in reqs['stats'], key
        ok_reqs = call('/api/requests?range=7d&status=ok&limit=1&offset=0',
                       Cookie=cookie)[0]
        assert ok_reqs['query']['range'] == '7d' and ok_reqs['query']['limit'] == 1
        assert len(ok_reqs['entries']) <= 1
        assert all(x['ok'] is True for x in ok_reqs['entries'])
        fail_reqs = call('/api/requests?range=all&status=fail&limit=5',
                         Cookie=cookie)[0]
        assert all(x['ok'] is False for x in fail_reqs['entries'])
        usage = call('/api/usage?days=abc&range=weird', Cookie=cookie)[0]
        assert usage['range'] == 'today' and len(usage['history']) == 7
        assert isinstance(usage['rows'], list) and isinstance(usage['totals'], dict)
        usage2 = call('/api/usage?days=3&range=7d', Cookie=cookie)[0]
        assert usage2['range'] == '7d' and len(usage2['history']) == 3
        assert isinstance(usage2['rows'], list)

        # Account deletion validation and idempotence.
        e = request('DELETE', '/api/accounts', {}, 400, headers={'Cookie': cookie})[0]
        assert e == {'error': 'provider/uid 必填'}
        r = request('DELETE', '/api/accounts',
                    {'provider': 'no-such-' + TAG, 'uid': norm_uid}, 200,
                    headers={'Cookie': cookie})[0]
        assert r == {'ok': True}
        r = request('DELETE', '/api/accounts',
                    {'provider': 'doubao', 'uid': 'missing-' + TAG}, 200,
                    headers={'Cookie': cookie})[0]
        assert r == {'ok': True}

        # Global 405 fallbacks keep JSON (and Anthropic) envelopes.
        e = call('/v1/chat/completions', code=405)[0]
        assert e['error'] == {'message': 'POST only', 'type': 'method_not_allowed',
                              'param': None, 'code': 'method_not_allowed'}
        e = call('/v1/models', {'x': 1}, 405)[0]
        assert e['error']['message'] == 'GET only'
        assert e['error']['type'] == 'method_not_allowed'
        e = call('/v1/messages', code=405)[0]
        assert e['type'] == 'error'
        assert e['error'] == {'type': 'invalid_request_error', 'message': 'POST only'}
        print('PASS panel auth, overview, accounts, login, settings, publish, SSE, media, 405')
    finally:
        if pub_changed:
            try:
                call('/api/publish', restore_publish, Cookie=cookie)
            except Exception:
                pass
        if settings_changed:
            try:
                call('/api/settings', {'api_key': orig_key}, Cookie=cookie)
            except Exception:
                pass
        for provider, uid in created:
            try:
                request('DELETE', '/api/accounts', {'provider': provider, 'uid': uid}, 200,
                        headers={'Cookie': cookie})
            except Exception:
                pass
        try:
            os.remove('/tmp/mh-refresh-expire-' + TAG)
        except OSError:
            pass


if __name__ == '__main__':
    main()
