"""Exercise the running native app and its stdio consumers with isolated fixtures."""
import datetime
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tempfile
import time


def check(exe, root):
    env = dict(HOME=str(root), AIUSAGE_TEST_DIR=str(root), PATH='/usr/bin:/bin:/usr/sbin:/sbin',
               CFFIXED_USER_HOME=str(root), TMPDIR=str(root), LANG='en_US.UTF-8')
    status = root / 'status.json'
    app = subprocess.Popen([exe, '--e2e'], env=env)
    try:
        stamps = []
        deadline = time.monotonic() + 25
        while app.poll() is None and time.monotonic() < deadline:
            if status.exists():
                st = status.stat()
                assert st.st_mode & 0o777 == 0o600
                data = json.loads(status.read_bytes())
                assert data['schema_version'] == 1 and data['source'] == 'app'
                assert {'cpu','memory','disk','network','history'} <= data['system'].keys()
                assert '안녕하세요' not in str(data)
                if not stamps or stamps[-1] != st.st_mtime_ns:
                    stamps.append(st.st_mtime_ns)
            time.sleep(.025)
        assert app.wait(timeout=2) == 0
        gaps = [(b-a)/1e9 for a,b in zip(stamps,stamps[1:])]
        print('status writes', len(stamps), 'intervals (s)', [round(x,3) for x in gaps])
        assert len(gaps) >= 4 and .4 < statistics.median(gaps) < .6 and max(gaps) < 1
        for name in ['usage','settings','translation','cpu']:
            file = root / (name+'.png')
            assert file.read_bytes().startswith(b'\x89PNG')
            if os.environ.get('AIUSAGE_ARTIFACTS'):
                shutil.copy(file, os.environ['AIUSAGE_ARTIFACTS'])
        def run(*args, stdin=''):
            return subprocess.run([exe,*args], input=stdin, text=True, capture_output=True,
                                  env=env, timeout=15, check=True).stdout
        saved = json.loads(run('status','--json','--history'))
        assert saved['ai_usage'] == data['ai_usage']
        assert {row['provider'] for row in saved['ai_usage']} == {'claude','codex'}
        for row in saved['ai_usage']:
            datetime.datetime.fromisoformat(row['fetched_at'].replace('Z','+00:00'))
            assert {'weekly','session_5h'} <= {w['kind'] for w in row['windows']}
            for w in row['windows']:
                assert 0 <= w['remaining_percent'] <= 100
                datetime.datetime.fromisoformat(w['resets_at'].replace('Z','+00:00'))
        calls = [('initialize',{}),('tools/list',{})]+[('tools/call',{'name':tool,'arguments':args})
          for tool,args in [('get_status',{'include_history':True}), ('get_ai_usage',{}),
                            ('get_top_processes',{'by':'cpu','limit':2}),('get_status',{'include_history':'no'}),('invalid',{})]]
        req = ''.join(json.dumps(dict(jsonrpc='2.0',id=i,method=m,params=p))+'\n' for i,(m,p) in enumerate(calls))
        replies = [json.loads(line) for line in run('mcp',stdin=req).splitlines()]
        assert [r['id'] for r in replies] == list(range(len(calls)))
        assert replies[0]['result']['serverInfo']['name'] == 'ai-usage'
        assert {x['name'] for x in replies[1]['result']['tools']} == {'get_status','get_ai_usage','get_top_processes'}
        results = [json.loads(r['result']['content'][0]['text']) for r in replies[2:5]]
        assert results[0]['system']['history'] == saved['system']['history']
        assert results[1]['ai_usage'] == data['ai_usage']
        assert len(results[2]['processes']) <= 2
        assert replies[5]['result']['isError'] and replies[6]['error']['code'] == -32602
        print('status, MCP handshake, all three tools and invalid arguments passed')
    finally:
        if app.poll() is None:
            app.kill()
            app.wait()


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(prefix='ai_usage_e2e_') as directory:
        check(Path(sys.argv[1]).resolve(), Path(directory))
