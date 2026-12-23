#!/usr/bin/python3
"""Observe a single isolated AIUsage process. Never restart a crashing app."""
import datetime as dt
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import statistics
import subprocess
import sys
import tempfile
import time


def now():
    return dt.datetime.now().astimezone().isoformat(timespec='seconds')


def check(exe, out, seconds):
    out.mkdir(mode=0o700, parents=True, exist_ok=True)
    if (out / "state.json").exists() or (out / "app.log").exists():
        raise FileExistsError(out)
    def save(data):
        tmp = out / 'state.tmp'
        tmp.write_text(json.dumps(data, indent=2))
        tmp.replace(out / 'state.json')
    state = dict(start=now(), sha256=hashlib.sha256(exe.read_bytes()).hexdigest(),
                 supervisor=os.getpid(), seconds=seconds, status='HOLD', samples=[])
    def stop(*_):
        raise InterruptedError("measurement interrupted")
    signal.signal(signal.SIGTERM, stop)
    with tempfile.TemporaryDirectory(prefix='ai_usage_soak_') as directory:
        env = dict(HOME=directory, CFFIXED_USER_HOME=directory, AIUSAGE_TEST_DIR=directory,
                   TMPDIR=directory, PATH='/usr/bin:/bin:/usr/sbin:/sbin', LANG='en_US.UTF-8')
        with (out / 'app.log').open('xb') as log:
            proc = subprocess.Popen([exe,'--soak'],env=env,stdout=log,stderr=log)
            state['pid'] = proc.pid
            start = time.monotonic()
            save(state)
            try:
                next_read = 10
                while True:
                    try:
                        proc.wait(timeout=max(0,start+next_read-time.monotonic()))
                        raise RuntimeError('app exited unexpectedly: '+str(proc.returncode))
                    except subprocess.TimeoutExpired:
                        pass
                    elapsed = time.monotonic() - start
                    stamp = Path(directory,'status.json')
                    assert time.time()-stamp.stat().st_mtime < 5, 'status is stale'
                    snapshot = json.loads(stamp.read_bytes())
                    assert snapshot['schema_version'] == 1 and len(snapshot['ai_usage']) == 2
                    pid = str(proc.pid)
                    cpu = float(subprocess.check_output(['/bin/ps','-o','%cpu=','-p',pid],text=True).strip().replace(',','.'))
                    footprint = subprocess.check_output(['/usr/bin/footprint',pid],text=True,timeout=45)
                    value,unit = re.search(r'phys_footprint:\s+([\d.]+)\s+([KMG]B)',footprint).groups()
                    sample = dict(at=now(),elapsed=round(elapsed,2),cpu=cpu,
                                  mb=float(value)*{'MB':1,'KB':1/1024,'GB':1024}[unit])
                    state['samples'].append(sample)
                    save(state)
                    if len(state['samples']) == 1 or elapsed >= seconds:
                        result = subprocess.run(['/usr/bin/leaks',pid],text=True,stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT,timeout=90)
                        (out / ('end.log' if elapsed>=seconds else 'start.log')).write_text(result.stdout)
                        match = re.search(r': (\d+) leaks? for ',result.stdout)
                        sample['leaks'] = int(match[1]) if match else None
                        sample['restricted'] = 'not debuggable' in result.stdout
                        save(state)
                    if elapsed >= seconds:
                        break
                    next_read = min(seconds, 60 if next_read==10 else 300 if next_read==60 else next_read+300)
                rows=state['samples']
                state['median_cpu']=statistics.median(r['cpu'] for r in rows)
                state['peak_mb']=max(r['mb'] for r in rows)
                state['exit_during_test']=proc.poll()
                if len(rows)>=24:
                    state['last_minus_first_hour_mb']=statistics.median(r['mb'] for r in rows[-12:])-statistics.median(r['mb'] for r in rows[:12])
                state['status']='REVIEW' if elapsed>=86400 and proc.poll() is None else 'HOLD'
            except BaseException as error:
                state['error']=str(error)
                raise
            finally:
                state['end']=now()
                save(state)
                if proc.poll() is None:
                    proc.terminate()
                    try:
                        proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait()


if __name__ == '__main__':
    check(Path(sys.argv[1]).resolve(),Path(sys.argv[2]).resolve(),86400)
