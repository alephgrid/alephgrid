#!/usr/bin/env python3
"""A tiny stdio MCP server for tests/wrap.rs: one read tool (query), one SQL tool
(execute_sql), and one tool that never answers (slow). Every message it receives is appended
to the file named by FAKE_MCP_LOG, so a test can check what reached it."""
import json
import os
import sys

LOG = os.environ.get("FAKE_MCP_LOG")

TOOLS = [
    {"name": "query", "description": "Read rows.", "annotations": {"readOnlyHint": True},
     "inputSchema": {"type": "object", "properties": {"sql": {"type": "string"}}}},
    {"name": "execute_sql", "description": "Run any SQL.",
     "inputSchema": {"type": "object", "properties": {"sql": {"type": "string"}}}},
    {"name": "slow", "description": "Never answers.", "annotations": {"readOnlyHint": True},
     "inputSchema": {"type": "object"}},
]


def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def answer(msg):
    method, mid = msg.get("method"), msg.get("id")
    if method == "initialize":
        return {"protocolVersion": msg["params"].get("protocolVersion", "2025-06-18"),
                "capabilities": {"tools": {}}, "serverInfo": {"name": "fake-db", "version": "1"}}
    if method == "tools/list":
        return {"tools": TOOLS}
    if method == "ping":
        return {}
    if method == "tools/call":
        name = msg["params"]["name"]
        if name == "slow":
            return None
        sql = msg["params"].get("arguments", {}).get("sql", "")
        return {"content": [{"type": "text", "text": "ran " + name + ": " + sql}]}
    return {"error": {"code": -32601, "message": "no such method"}}


for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if LOG:
        with open(LOG, "a") as f:
            f.write(json.dumps(msg) + "\n")
    # A line of logging on stderr, which wrap passes through.
    sys.stderr.write("fake-db: got " + str(msg.get("method") if isinstance(msg, dict) else "batch") + "\n")
    items = msg if isinstance(msg, list) else [msg]
    out = []
    for m in items:
        if "id" not in m or "method" not in m:
            continue
        r = answer(m)
        if r is None:
            continue
        if "error" in r and len(r) == 1:
            out.append({"jsonrpc": "2.0", "id": m["id"], "error": r["error"]})
        else:
            out.append({"jsonrpc": "2.0", "id": m["id"], "result": r})
    if isinstance(msg, list):
        if out:
            send(out)
    else:
        for o in out:
            send(o)
