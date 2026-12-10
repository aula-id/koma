#!/usr/bin/env python3
"""Test stand-in for `koma plan-mcp --sock <path>`: same hello, then a byte relay.
(Unit tests cannot exec the koma binary; the Rust shim has its own test.)"""
import json
import os
import socket
import sys
import threading

sock_path = sys.argv[sys.argv.index("--sock") + 1]
token = os.environ.get("KOMA_PLAN_MCP_TOKEN", "")
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(sock_path)
s.sendall((json.dumps({"koma_plan_mcp": 1, "token": token, "version": "test"}) + "\n").encode())
f = s.makefile("rb")
reply = json.loads(f.readline())
if not reply.get("ok"):
    sys.stderr.write("refused: %s\n" % reply.get("error"))
    sys.exit(1)


def pump_in():
    for line in sys.stdin.buffer:
        s.sendall(line)
    try:
        s.shutdown(socket.SHUT_WR)
    except OSError:
        pass


threading.Thread(target=pump_in, daemon=True).start()
while True:
    line = f.readline()
    if not line:
        break
    sys.stdout.buffer.write(line)
    sys.stdout.buffer.flush()
