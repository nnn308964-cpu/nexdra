"""Wire protocol V2 inbound parser (several requests in flight, each with its own id).

Mirrors runtime/request_manager/src/protocol_v2.rs and interfaces/cli_typescript/protocolv2.ts; all three are checked
against runtime/request_manager/tests/fixtures/protocol_v2.golden.json. Raises ValueError for anything refused.
"""
import json
import re

MAX_LINE = 1 << 20
MAX_ARGS = 64
MAX_ARG_LEN = 64 * 1024
_ID = re.compile(r"^ureq_[A-Za-z0-9_-]{1,59}$")


def valid_request_id(rid):
    return isinstance(rid, str) and len(rid) <= 64 and _ID.match(rid) is not None


def _int(v):
    return v if isinstance(v, int) and not isinstance(v, bool) else None


def parse_inbound(line):
    if len(line) > MAX_LINE:
        raise ValueError("line too long")
    try:
        v = json.loads(line)
    except ValueError:
        raise ValueError("not JSON")
    if not isinstance(v, dict) or _int(v.get("v")) != 2:
        raise ValueError('unsupported protocol version (expected "v": 2)')
    t = v.get("type")
    if t == "request":
        rid = v.get("id")
        if not valid_request_id(rid):
            raise ValueError("invalid request id")
        args = v.get("args")
        if not isinstance(args, list):
            raise ValueError("request needs args")
        if len(args) > MAX_ARGS:
            raise ValueError("too many args")
        for a in args:
            if not isinstance(a, str):
                raise ValueError("args must be strings")
            if len(a.encode()) > MAX_ARG_LEN:
                raise ValueError("arg too long")
        return {"type": "request", "id": rid, "args": args}
    if t == "cancel":
        if not valid_request_id(v.get("target_id")):
            raise ValueError("invalid target_id")
        return {"type": "cancel", "target_id": v["target_id"]}
    if t == "approval_response":
        if not valid_request_id(v.get("request_id")):
            raise ValueError("invalid request_id")
        aid = _int(v.get("id"))
        if aid is None or not isinstance(v.get("approve"), bool):
            raise ValueError("approval_response needs a numeric id and approve")
        return {"type": "approval", "request_id": v["request_id"], "approval_id": aid, "approve": v["approve"], "session": v.get("scope") == "session"}
    if t == "question_response":
        if not valid_request_id(v.get("request_id")):
            raise ValueError("invalid request_id")
        qid = _int(v.get("id"))
        ans = v.get("answers")
        if qid is None or not isinstance(ans, list):
            raise ValueError("question_response needs a numeric id and answers")
        if len(ans) > 8:
            raise ValueError("too many answers")
        for a in ans:
            if not isinstance(a, str):
                raise ValueError("answers must be strings")
            if len(a.encode()) > 4096:
                raise ValueError("answer too long")
        return {"type": "question", "request_id": v["request_id"], "question_id": qid, "answers": ans}
    if t == "ping":
        return {"type": "ping"}
    if t == "shutdown":
        return {"type": "shutdown"}
    raise ValueError("unknown or missing type")
