#!/usr/bin/env python3
"""Start a built alephgrid.exe on an empty data folder, import a small CSV over HTTP, read it
back, and stop the server with Ctrl-Break (the `windows` job in .circleci/config.yml).

    python tools/windows_smoke.py target/debug/alephgrid.exe

The program may be a command with arguments, such as the npm launcher under node.
"""

import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
import urllib.request


def main(command):
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as root:
        data = os.path.join(root, "data folder")
        for expected in ([], ["Pune", "Oslo"]):  # the second start finds the first one's data
            run(command, data, expected)
    print("smoke test passed")


def run(command, data, already):
    server = subprocess.Popen(
        [*command, "--data-dir", data, "--port", "0", "--no-browser", "--unsafe-trust-loopback"],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8", errors="replace",
        creationflags=subprocess.CREATE_NEW_PROCESS_GROUP,
    )
    lines = []
    reader = threading.Thread(target=lambda: lines.extend(iter(server.stdout.readline, "")), daemon=True)
    reader.start()
    try:
        def address():
            if server.poll() is not None:
                raise SystemExit(f"the server stopped at start with exit code {server.returncode:#x}")
            return next((m.group(1) for l in list(lines) if (m := re.search(r"running → (http://[^/\s]+)", l))), None)

        base = wait(address, "the address")
        wait(lambda: ok(base + "/healthz"), "/healthz")

        def call(method, path, body=None, kind="application/json"):
            r = urllib.request.Request(base + path, data=body, method=method, headers={"Content-Type": kind})
            with urllib.request.urlopen(r, timeout=60) as reply:
                return reply.read().decode("utf-8")

        if not already:
            wb = json.loads(call("POST", "/api/workbooks", b'{"name":"smoke"}'))["id"]
            call("POST", f"/api/workbooks/{wb}/import?filename=cities.csv", b"city,people\r\nPune,7\r\nOslo,1\r\n", "text/csv")
            with open(os.path.join(os.path.dirname(data), "id"), "w") as f:
                f.write(wb)
        with open(os.path.join(os.path.dirname(data), "id")) as f:
            wb = f.read()
        spec = urllib.parse.quote(json.dumps({"table": "cities"}))
        text = call("GET", f"/api/workbooks/{wb}/export?spec={spec}&format=csv")
        assert "Pune,7" in text and "Oslo,1" in text, text
        assert "<html" in call("GET", "/").lower(), "the client is not in the program"
        os.kill(server.pid, signal.CTRL_BREAK_EVENT)
        code = server.wait(30)
        reader.join(5)
        assert code == 0, f"exit code {code}"
        assert any("stopped cleanly" in l for l in lines), "no clean stop in the log"
    except BaseException:
        print("".join(lines))
        raise
    finally:
        server.kill()


def ok(url):
    try:
        with urllib.request.urlopen(url, timeout=5) as r:
            return r.status == 200
    except OSError:
        return False


def wait(what, name):
    end = time.monotonic() + 60
    while time.monotonic() < end:
        if v := what():
            return v
        time.sleep(0.2)
    raise SystemExit(f"timed out waiting for {name}")


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    program, *arguments = sys.argv[1:]
    main([os.path.abspath(program) if os.path.exists(program) else program, *arguments])
