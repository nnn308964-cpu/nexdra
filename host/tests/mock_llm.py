"""Standalone local mock of the Gemini REST API for end-to-end tests of the host. NOT a real provider and NOT a
language model: it follows fixed rules chosen by the model name in the URL. Usage: mock_llm.py LOGFILE
Prints the listening port on the first line of stdout. Each request is appended to LOGFILE as one JSON line."""
import json
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOG = sys.argv[1]
LOCK = threading.Lock()


def log(entry):
    with LOCK, open(LOG, "a") as f:
        f.write(json.dumps(entry) + "\n")


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def send_json(self, status, obj):
        b = json.dumps(obj).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(b)))
        self.end_headers()
        self.wfile.write(b)

    def sse(self, parts, delay=0.0):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        try:
            for p in parts:
                self.wfile.write(f"data: {json.dumps(p)}\n\n".encode())
                self.wfile.flush()
                if delay:
                    time.sleep(delay)
        except (BrokenPipeError, ConnectionResetError):
            pass
        self.close_connection = True

    def do_GET(self):
        log({"method": "GET", "path": self.path, "key": self.headers.get("x-goog-api-key", "")})
        if self.path.startswith("/v1beta/models"):
            return self.send_json(200, {"models": [
                {"name": "models/agent", "displayName": "Agent (mock)", "inputTokenLimit": 100000, "outputTokenLimit": 4096,
                 "supportedGenerationMethods": ["generateContent"]},
                {"name": "models/talk", "displayName": "Talk (mock)", "inputTokenLimit": 100000, "outputTokenLimit": 4096,
                 "supportedGenerationMethods": ["generateContent"]},
                {"name": "models/planner", "displayName": "Planner (mock)", "inputTokenLimit": 100000, "outputTokenLimit": 4096,
                 "supportedGenerationMethods": ["generateContent"]},
                {"name": "models/embed", "supportedGenerationMethods": ["embedContent"]}]})
        self.send_json(404, {"error": {"message": "not found"}})

    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        body = json.loads(self.rfile.read(n) or b"{}")
        key = self.headers.get("x-goog-api-key", "")
        model, _, action = self.path[len("/v1beta/models/"):].partition(":")
        log({"method": "POST", "path": self.path, "key": key, "model": model, "system": json.dumps(body.get("systemInstruction", {}))[:60000],
             "contents": [[c.get("role"), " ".join(str(p.get("text", "")) for p in c.get("parts", []) if "text" in p)] for c in body.get("contents", [])],
             "tools": [d.get("name") for t in body.get("tools", []) for d in t.get("functionDeclarations", [])]})
        if key != "test-key-123":
            return self.send_json(400, {"error": {"code": 400, "message": "API key not valid. Please pass a valid API key.", "status": "INVALID_ARGUMENT"}})
        if model == "hostile":  # well-formed JSON, wrong types: a tool name that is a number (a gateway bug)
            return self.sse([{"candidates": [{"content": {"role": "model", "parts": [{"functionCall": {"name": 3, "args": {}}}]}, "finishReason": "STOP"}], "usageMetadata": usage}])
        if model == "silent":
            time.sleep(30)  # accepts the request and never answers in time
        has_result = any("functionResponse" in p for c in body.get("contents", []) for p in c.get("parts", []))
        usage = {"promptTokenCount": 11, "candidatesTokenCount": 5}
        words = ["Hel", "lo ", "from ", "the ", "mock"]
        nres = sum(1 for c in body.get("contents", []) for p in c.get("parts", []) if "functionResponse" in p)
        if model == "multi" and nres < 2:
            call = {"functionCall": {"name": "write", "args": {"path": f"out{nres + 1}.txt", "operation": "create", "content": f"file-{nres + 1}"}}}
            return self.sse([{"candidates": [{"content": {"role": "model", "parts": [call]}, "finishReason": "STOP"}], "usageMetadata": usage}])
        if model == "multi":
            words = ["All ", "done."]
        if model == "planner" and nres == 0:
            plan = {"objective": "Create out.txt with a greeting", "steps": [{"id": "s1", "action": "write out.txt", "why": "the task asks for the file", "tool": "write", "expected_result": "out.txt exists with the text"}], "completion_criteria": "out.txt reads back with the greeting"}
            return self.sse([{"candidates": [{"content": {"role": "model", "parts": [{"functionCall": {"name": "plan", "args": plan}}]}, "finishReason": "STOP"}], "usageMetadata": usage}])
        if model == "planner" and nres == 1:
            call = {"functionCall": {"name": "write", "args": {"path": "out.txt", "operation": "create", "content": "from-planner"}}}
            return self.sse([{"candidates": [{"content": {"role": "model", "parts": [call]}, "finishReason": "STOP"}], "usageMetadata": usage}])
        if model == "planner":
            words = ["Planned ", "and ", "wrote."]
        if model == "agent" and not has_result:
            call = {"functionCall": {"name": "write", "args": {"path": "out.txt", "operation": "create", "content": "from-gemini"}}}
            return self.sse([{"candidates": [{"content": {"role": "model", "parts": [call]}, "finishReason": "STOP"}], "usageMetadata": usage}])
        if model == "agent":
            words = ["Wrote ", "out.txt."]
        if model == "stubborn":  # never plans, never stops asking to write
            call = {"functionCall": {"name": "write", "args": {"path": "out.txt", "operation": "create", "content": "x"}}}
            return self.sse([{"candidates": [{"content": {"role": "model", "parts": [call]}, "finishReason": "STOP"}], "usageMetadata": usage}])
        if model == "dropper" and "stream" in action.lower():
            # a stream that dies half way: some text, then the connection closes without a finish reason
            parts = [{"candidates": [{"content": {"role": "model", "parts": [{"text": w}]}}]} for w in words[:2]]
            return self.sse(parts)
        if "stream" not in action.lower():
            # an ordinary (non-streamed) request
            return self.send_json(200, {"candidates": [{"content": {"role": "model", "parts": [{"text": "".join(words)}]}, "finishReason": "STOP"}], "usageMetadata": usage})
        if model == "slow":
            words = ["tick "] * 100
        parts = [{"candidates": [{"content": {"role": "model", "parts": [{"text": w}]}}]} for w in words]
        parts.append({"candidates": [{"content": {"role": "model", "parts": [{"text": ""}]}, "finishReason": "STOP"}], "usageMetadata": usage})
        self.sse(parts, 0.3 if model == "slow" else 0.0)


srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
srv.daemon_threads = True
print(srv.server_address[1], flush=True)
srv.serve_forever()
