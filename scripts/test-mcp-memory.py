#!/usr/bin/env python3
"""Exercise a long-lived MCP with synthetic requests; no accounts or network."""
import json
import subprocess
import sys

with subprocess.Popen([sys.argv[1], 'mcp'], stdin=subprocess.PIPE,
                      stdout=subprocess.PIPE, text=True) as process:
    def rss():
        return int(subprocess.check_output(['ps', '-o', 'rss=', '-p', str(process.pid)], text=True))

    before = None
    for number in range(30000):
        process.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': number, 'method': 'ping'}) + '\n')
        process.stdin.flush()
        reply = json.loads(process.stdout.readline())
        assert reply['id'] == number and reply['result'] == {}, reply
        if number == 999:
            before = rss()
    after = rss()
    process.stdin.close()
    assert process.wait(timeout=10) == 0
    growth = after - before
    print(f'30000 replies; RSS warm={before} KiB final={after} KiB growth={growth} KiB')
    assert growth < 32 * 1024, 'MCP memory grew by more than 32 MiB after warm-up'
