"""Local mock of OpenAI-style and Anthropic-style HTTP APIs. Real sockets and a real HTTP stack,
but NOT a real provider: it only proves our adapters speak the documented wire shapes we coded."""
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Mock:
    def __init__(self):
        self.requests = []  # (method, path, headers dict, body obj)
        self.stream_started = threading.Event()
        self.stream_finished = threading.Event()
        outer = self

        class H(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *a):
                pass

            def _send(self, status, obj=None, raw=None, ctype="application/json"):
                body = raw if raw is not None else json.dumps(obj).encode()
                self.send_response(status)
                self.send_header("Content-Type", ctype)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                try:
                    self.wfile.write(body)
                except (BrokenPipeError, ConnectionResetError):
                    pass

            def _sse(self, chunks, delay=0.0, event_names=False):
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Connection", "close")
                self.end_headers()
                outer.stream_started.set()
                try:
                    for ev, data in chunks:
                        pre = f"event: {ev}\n" if event_names and ev else ""
                        self.wfile.write(f"{pre}data: {data}\n\n".encode())
                        self.wfile.flush()
                        if delay:
                            time.sleep(delay)
                except (BrokenPipeError, ConnectionResetError):
                    pass
                finally:
                    outer.stream_finished.set()
                self.close_connection = True

            def do_GET(self):
                outer.requests.append(("GET", self.path, dict(self.headers), None))
                if self.path.startswith("/v1beta/models"):
                    return self._send(200, {"models": [
                        {"name": "models/gem-a", "displayName": "Gem A", "inputTokenLimit": 1000000, "outputTokenLimit": 8192,
                         "supportedGenerationMethods": ["generateContent", "countTokens"]},
                        {"name": "models/embed-a", "supportedGenerationMethods": ["embedContent"]}]})
                if self.path == "/api/v1/models":
                    return self._send(200, {"data": [
                        {"id": "vendor/tool-model", "name": "Tool Model", "context_length": 128000,
                         "top_provider": {"max_completion_tokens": 4096},
                         "architecture": {"input_modalities": ["text", "image"]},
                         "supported_parameters": ["tools", "temperature", "structured_outputs"]},
                        {"id": "vendor/plain-model", "supported_parameters": ["temperature"],
                         "architecture": {"input_modalities": ["text"]}},
                        {"id": "vendor/unknown-model"}]})
                if self.path.split("?")[0] == "/v1/models":
                    if "anthropic-version" in self.headers:
                        return self._send(200, {"data": [{"id": "anthropic-model-x", "display_name": "Anthropic Model X"}]})
                    return self._send(200, {"data": [{"id": "gpt-x"}, {"id": "qwen-x"}]})
                self._send(404, {"error": "not found"})

            def do_POST(self):
                n = int(self.headers.get("Content-Length") or 0)
                body = json.loads(self.rfile.read(n) or b"{}")
                outer.requests.append(("POST", self.path, dict(self.headers), body))
                model = body.get("model", "")
                if self.path.startswith("/v1beta/models/"):
                    gmodel, _, action = self.path[len("/v1beta/models/"):].partition(":")
                    return self.gemini(body, gmodel, action.split("?")[0])
                if model == "auth-fail":
                    key = (self.headers.get("Authorization") or "").replace("Bearer ", "") or self.headers.get("x-api-key", "")
                    return self._send(401, {"error": {"message": f"bad key {key}"}})
                if model == "rate":
                    return self._send(429, {"error": {"message": "slow down"}})
                if model == "boom":
                    return self._send(500, {"error": {"message": "internal"}})
                if model == "ctx":
                    return self._send(400, {"error": {"message": "context_length_exceeded: too many tokens"}})
                if model == "garbage":
                    return self._send(200, raw=b"not json at all")
                if model == "hang":
                    time.sleep(3)
                    return self._send(200, {})
                if self.path in ("/v1/chat/completions", "/api/v1/chat/completions"):
                    if model == "payment":
                        return self._send(402, {"error": {"message": "insufficient credits"}})
                    if model == "limited":
                        self.send_response(429)
                        self.send_header("Retry-After", "7")
                        self.send_header("Content-Length", "2")
                        self.end_headers()
                        self.wfile.write(b"{}")
                        return
                    return self.openai(body, model)
                if self.path == "/v1/messages":
                    return self.anthropic(body, model)
                self._send(404, {"error": "not found"})

            # ---------------------------------------------------------- OpenAI shape
            def openai(self, body, model):
                stream = body.get("stream")
                if model == "tool":
                    call = lambda i, args: {"index": i, "id": f"call_{i}", "type": "function",
                                            "function": {"name": "get_time", "arguments": args}}
                    if not stream:
                        return self._send(200, {"model": model, "choices": [{"finish_reason": "tool_calls", "message": {
                            "content": None, "tool_calls": [call(0, '{"tz":"UTC"}')]}}],
                            "usage": {"prompt_tokens": 7, "completion_tokens": 3}})
                    chunks = [("", json.dumps({"choices": [{"delta": {"tool_calls": [
                        {"index": 0, "id": "call_0", "function": {"name": "get_time", "arguments": '{"tz":'}}]}}]})),
                        ("", json.dumps({"choices": [{"delta": {"tool_calls": [
                            {"index": 0, "function": {"arguments": '"UTC"}'}}]}, "finish_reason": "tool_calls"}]})),
                        ("", json.dumps({"choices": [], "usage": {"prompt_tokens": 7, "completion_tokens": 3}})),
                        ("", "[DONE]")]
                    return self._sse(chunks)
                if model.startswith("cf-"):
                    return self.cloudflare_like(body, model, stream)
                if model == "embedded-429":
                    return self._send(200, {"error": {"code": 429, "message": "rate limited upstream", "metadata": {}}})
                if model == "embedded-key":
                    key = (self.headers.get("Authorization") or "").replace("Bearer ", "")
                    return self._send(200, {"error": {"code": 401, "message": f"bad key {key}"}})
                if model == "embedded-str":
                    return self._send(200, {"error": "something went wrong"})
                if model == "mid-error":
                    chunks = [("", json.dumps({"choices": [{"delta": {"content": "Hel"}}]})),
                              ("", json.dumps({"error": {"code": 502, "message": "upstream dropped"}, "choices": [{"delta": {"content": ""}, "finish_reason": "error"}]}))]
                    if stream:
                        return self._sse(chunks)
                    return self._send(200, {"choices": [{"finish_reason": "error", "message": {"content": ""}}]})
                if stream:
                    delay = {"slow": 0.2, "stall": 5.0}.get(model, 0.0)
                    words = ["a "] * 50 if model == "slow" else (["a ", "b "] if model == "stall" else ["Hel", "lo ", "wor", "ld"])
                    chunks = [("", json.dumps({"choices": [{"delta": {"content": w}}]})) for w in words]
                    chunks.append(("", json.dumps({"choices": [{"delta": {}, "finish_reason": "stop"}]})))
                    chunks.append(("", json.dumps({"choices": [], "usage": {"prompt_tokens": 5, "completion_tokens": 4}})))
                    chunks.append(("", "[DONE]"))
                    return self._sse(chunks, delay)
                self._send(200, {"model": model, "choices": [{"finish_reason": "stop", "message": {"content": "Hello world"}}],
                                 "usage": {"prompt_tokens": 5, "completion_tokens": 4}})

            def cloudflare_like(self, body, model, stream):
                """Hostile but plausible gateway payloads (tool-call arguments that are not JSON text, wrong content
                types, ...). The historical v0.6.6 failure was `arguments` arriving as a non-string while streaming."""
                kind = model[3:]
                args = {"args-int": 5, "args-dict": {"path": "README.md"}, "args-list": ["x"], "args-text": '{"path":"README.md"}'}.get(kind)
                if kind in ("content-int", "content-obj"):
                    content = 42 if kind == "content-int" else {"a": 1}
                    if stream:
                        return self._sse([("", json.dumps({"choices": [{"delta": {"content": content}}]})), ("", "[DONE]")])
                    return self._send(200, {"model": model, "choices": [{"finish_reason": "stop", "message": {"content": content}}]})
                if kind == "choices-dict":
                    return self._send(200, {"choices": {"message": {"content": "x"}}}) if not stream else self._sse([("", json.dumps({"choices": {"delta": {}}})), ("", "[DONE]")])
                call = {"index": 0, "id": "c1", "type": "function", "function": {"name": "read", "arguments": args}}
                if stream:
                    return self._sse([("", json.dumps({"choices": [{"delta": {"tool_calls": [call]}, "finish_reason": "tool_calls"}]})), ("", "[DONE]")])
                return self._send(200, {"model": model, "choices": [{"finish_reason": "tool_calls", "message": {"content": None, "tool_calls": [call]}}]})

            # ---------------------------------------------------------- Gemini shape
            def gemini(self, body, model, action):
                key = self.headers.get("x-goog-api-key", "")
                if model == "auth-fail":
                    return self._send(400, {"error": {"code": 400, "message": f"API key not valid. Please pass a valid API key. ({key})",
                                                      "status": "INVALID_ARGUMENT"}})
                if model == "rate":
                    return self._send(429, {"error": {"code": 429, "status": "RESOURCE_EXHAUSTED", "message": "quota"}})
                if model == "boom":
                    return self._send(500, {"error": {"message": "internal"}})
                if model == "ctx":
                    return self._send(400, {"error": {"message": "input token count exceeds the maximum context window"}})
                if model == "garbage":
                    return self._send(200, raw=b"not json at all")
                if model == "hang":
                    time.sleep(3)
                    return self._send(200, {})
                if model == "safety":
                    return self._send(200, {"candidates": [{"finishReason": "SAFETY"}]})
                if model == "blocked":
                    return self._send(200, {"promptFeedback": {"blockReason": "OTHER"}})
                usage = {"promptTokenCount": 5, "candidatesTokenCount": 4}
                has_result = any("functionResponse" in p for c in body.get("contents", []) for p in c.get("parts", []))
                if model == "tool" and not has_result:
                    part = {"functionCall": {"name": "get_time", "args": {"tz": "UTC"}}, "thoughtSignature": "sig-abc"}
                    cand = {"content": {"role": "model", "parts": [part]}, "finishReason": "STOP"}
                    if action == "generateContent":
                        return self._send(200, {"candidates": [cand], "usageMetadata": {"promptTokenCount": 7, "candidatesTokenCount": 3}})
                    return self._sse([("", json.dumps({"candidates": [cand], "usageMetadata": {"promptTokenCount": 7, "candidatesTokenCount": 3}}))])
                if action == "generateContent":
                    return self._send(200, {"modelVersion": model, "candidates": [{"content": {"role": "model", "parts": [
                        {"text": "internal thought", "thought": True}, {"text": "Hello world"}]}, "finishReason": "STOP"}], "usageMetadata": usage})
                delay = {"slow": 0.2, "stall": 5.0}.get(model, 0.0)
                words = ["a "] * 50 if model == "slow" else (["a ", "b "] if model == "stall" else ["Hel", "lo ", "wor", "ld"])
                chunks = [("", json.dumps({"candidates": [{"content": {"role": "model", "parts": [{"text": w}]}}]})) for w in words]
                chunks.append(("", json.dumps({"candidates": [{"content": {"role": "model", "parts": [{"text": ""}]}, "finishReason": "STOP"}],
                                              "usageMetadata": usage})))
                if model == "truncated":
                    chunks = chunks[:2]
                return self._sse(chunks, delay)

            # ---------------------------------------------------------- Anthropic shape
            def anthropic(self, body, model):
                stream = body.get("stream")
                if model == "tool":
                    if not stream:
                        return self._send(200, {"model": model, "stop_reason": "tool_use", "content": [
                            {"type": "text", "text": "checking"},
                            {"type": "tool_use", "id": "tu_1", "name": "get_time", "input": {"tz": "UTC"}}],
                            "usage": {"input_tokens": 7, "output_tokens": 3}})
                    ev = [("message_start", {"type": "message_start", "message": {"usage": {"input_tokens": 7}}}),
                          ("content_block_start", {"type": "content_block_start", "index": 0,
                                                   "content_block": {"type": "tool_use", "id": "tu_1", "name": "get_time"}}),
                          ("content_block_delta", {"type": "content_block_delta", "index": 0,
                                                   "delta": {"type": "input_json_delta", "partial_json": '{"tz":'}}),
                          ("content_block_delta", {"type": "content_block_delta", "index": 0,
                                                   "delta": {"type": "input_json_delta", "partial_json": '"UTC"}'}}),
                          ("message_delta", {"type": "message_delta", "delta": {"stop_reason": "tool_use"},
                                             "usage": {"output_tokens": 3}}),
                          ("message_stop", {"type": "message_stop"})]
                    return self._sse([(e, json.dumps(d)) for e, d in ev], event_names=True)
                if stream:
                    delay = {"slow": 0.2, "stall": 5.0}.get(model, 0.0)
                    words = ["a "] * 50 if model == "slow" else (["a ", "b "] if model == "stall" else ["Hel", "lo ", "wor", "ld"])
                    ev = [("message_start", {"type": "message_start", "message": {"usage": {"input_tokens": 5}}})]
                    ev += [("content_block_delta", {"type": "content_block_delta", "index": 0,
                                                    "delta": {"type": "text_delta", "text": w}}) for w in words]
                    ev += [("message_delta", {"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                                              "usage": {"output_tokens": 4}}),
                           ("message_stop", {"type": "message_stop"})]
                    return self._sse([(e, json.dumps(d)) for e, d in ev], delay, event_names=True)
                self._send(200, {"model": model, "stop_reason": "end_turn", "content": [{"type": "text", "text": "Hello world"}],
                                 "usage": {"input_tokens": 5, "output_tokens": 4}})

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.server.daemon_threads = True
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    @property
    def url(self):
        return f"http://127.0.0.1:{self.port}"

    def stop(self):
        self.server.shutdown()
        self.server.server_close()
