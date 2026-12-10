"""Nexdra interface client for Python (serve protocol v2). Standard library only.

Contract: protocols/serve-protocol.v2.md

    nx = NexdraClient(state_dir)
    nx.connect()
    run = nx.send("Inspect my project and explain its architecture.", workspace=".")
    for m in run.messages():
        if m["type"] == "delta":
            print(m["text"], end="")
    result = run.result()          # {"completion_state": "COMPLETED_VERIFIED", ...}
    nx.close()

The client has no model, tool, memory or permission logic. It relays the PERSON's answers to approval and question requests
(`Run.approve`, `Run.answer`); the host enforces them and a client cannot grant itself anything.
"""

import itertools
import json
import os
import queue
import subprocess
import threading
import time

CONTRACT_VERSION = 2

_END = object()


class NexdraError(Exception):
    pass


class Run:
    """One request in flight: its messages, its end, and the ways to answer or stop it."""

    def __init__(self, client, request_id):
        self._client = client
        self.id = request_id
        self._q = queue.Queue()
        self._result = None
        self._error = None
        self._done = threading.Event()

    # -- fed by the client's reader thread
    def _push(self, m):
        if m.get("type") == "result":
            self._result = m
        elif m.get("type") == "error" and self._error is None:
            self._error = str(m.get("message", "the request failed"))
        elif m.get("type") == "rejected" and self._error is None:
            self._error = "the host rejected the request: %s" % m.get("reason", "unknown")
        self._q.put(m)
        if m.get("type") == "request_done":
            self._finish()

    def _finish(self):
        if not self._done.is_set():
            self._done.set()
            self._q.put(_END)

    def messages(self, timeout=None):
        """Yields every message of the request until it is done."""
        while True:
            try:
                m = self._q.get(timeout=timeout)
            except queue.Empty:
                raise NexdraError("timed out waiting for the host")
            if m is _END:
                return
            yield m

    def result(self, timeout=None):
        """The final `result` message; raises NexdraError with the host's real message when the request failed."""
        if not self._done.wait(timeout):
            raise NexdraError("timed out waiting for the result")
        if self._result is None:
            raise NexdraError(self._error or "the request ended without a result")
        return self._result

    def cancel(self):
        self._client._write({"v": 2, "type": "cancel", "target_id": self.id})

    def approve(self, approval_id, approve, scope=None):
        """Relays the person's answer to an `approval_request` (scope "session" only when the host offered it)."""
        m = {"v": 2, "type": "approval_response", "request_id": self.id, "id": approval_id, "approve": bool(approve)}
        if scope == "session":
            m["scope"] = "session"
        self._client._write(m)

    def answer(self, question_id, answers):
        self._client._write({"v": 2, "type": "question_response", "request_id": self.id, "id": question_id, "answers": list(answers)})


class NexdraClient:
    def __init__(self, state_dir, host_path=None, host_args=None, env=None):
        self.state_dir = state_dir
        self.host_path = host_path or os.environ.get("NEXDRA_HOST_BIN") or "nexdra-host"
        self.host_args = list(host_args or [])
        self.env = env or {}
        self._proc = None
        self._open = {}
        self._lock = threading.Lock()
        self._seq = itertools.count(1)
        self.general = []

    @property
    def connected(self):
        return self._proc is not None and self._proc.poll() is None

    def connect(self):
        if self.connected:
            return
        env = dict(os.environ)
        env.update(self.env)
        try:
            self._proc = subprocess.Popen(
                [self.host_path, "serve", "--state", self.state_dir] + self.host_args,
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8", bufsize=1, env=env,
            )
        except OSError as e:
            raise NexdraError("cannot start %s: %s" % (self.host_path, e))
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        proc = self._proc
        for raw in proc.stdout:
            try:
                m = json.loads(raw)
            except ValueError:
                continue
            if not isinstance(m, dict) or not isinstance(m.get("type"), str):
                continue
            with self._lock:
                run = self._open.get(m.get("request_id"))
            if run is None:
                self.general.append(m)
                del self.general[:-200]
                continue
            run._push(m)
            if m["type"] == "request_done":
                with self._lock:
                    self._open.pop(m["request_id"], None)
        with self._lock:
            runs = list(self._open.values())
            self._open.clear()
        for run in runs:
            run._push({"type": "error", "message": "the nexdra host stopped"})
            run._finish()

    def request(self, args):
        """Starts a request with raw `nexdra-host run` arguments."""
        if not self.connected:
            raise NexdraError("not connected: call connect() first")
        rid = "ureq_%x_%x_%x" % (os.getpid(), int(time.time() * 1000), next(self._seq))
        run = Run(self, rid)
        with self._lock:
            self._open[rid] = run
        self._write({"v": 2, "type": "request", "id": rid, "args": list(args)})
        return run

    def send(self, prompt, workspace, resume=None, attachments=None, args=None):
        a = ["--prompt", prompt, "--workspace", workspace]
        if resume:
            a += ["--resume", resume]
        if attachments:
            a += ["--attachments", ",".join(attachments)]
        return self.request(a + list(args or []))

    def _write(self, obj):
        if self.connected:
            try:
                self._proc.stdin.write(json.dumps(obj) + "\n")
                self._proc.stdin.flush()
            except (OSError, ValueError):
                pass

    def close(self):
        if not self.connected:
            return
        self._write({"v": 2, "type": "shutdown"})
        try:
            self._proc.stdin.close()
        except OSError:
            pass
        try:
            self._proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            self._proc.kill()
