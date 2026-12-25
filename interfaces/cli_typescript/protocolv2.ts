// Wire protocol V2 inbound parser. Mirrors runtime/request_manager/src/protocol_v2.rs and
// intelligence/nexdra_intel/protocol_v2.py; all three are checked against
// runtime/request_manager/tests/fixtures/protocol_v2.golden.json.

export type Inbound =
  | { type: "request"; id: string; args: string[] }
  | { type: "cancel"; target_id: string }
  | { type: "approval"; request_id: string; approval_id: number; approve: boolean; session: boolean }
  | { type: "question"; request_id: string; question_id: number; answers: string[] }
  | { type: "ping" }
  | { type: "shutdown" };

export const MAX_LINE = 1 << 20;
export const MAX_ARGS = 64;
export const MAX_ARG_LEN = 64 * 1024;

export const validRequestId = (id: unknown): id is string => typeof id === "string" && /^ureq_[A-Za-z0-9_-]{1,59}$/.test(id);
const isInt = (v: unknown): v is number => typeof v === "number" && Number.isInteger(v);

export function parseInbound(line: string): Inbound {
  if (line.length > MAX_LINE) throw new Error("line too long");
  let v: Record<string, unknown>;
  try {
    v = JSON.parse(line);
  } catch {
    throw new Error("not JSON");
  }
  if (!v || typeof v !== "object" || Array.isArray(v) || v.v !== 2) throw new Error('unsupported protocol version (expected "v": 2)');
  switch (v.type) {
    case "request": {
      if (!validRequestId(v.id)) throw new Error("invalid request id");
      if (!Array.isArray(v.args)) throw new Error("request needs args");
      if (v.args.length > MAX_ARGS) throw new Error("too many args");
      for (const a of v.args) {
        if (typeof a !== "string") throw new Error("args must be strings");
        if (Buffer.byteLength(a) > MAX_ARG_LEN) throw new Error("arg too long");
      }
      return { type: "request", id: v.id, args: v.args as string[] };
    }
    case "cancel":
      if (!validRequestId(v.target_id)) throw new Error("invalid target_id");
      return { type: "cancel", target_id: v.target_id };
    case "approval_response":
      if (!validRequestId(v.request_id)) throw new Error("invalid request_id");
      if (!isInt(v.id) || typeof v.approve !== "boolean") throw new Error("approval_response needs a numeric id and approve");
      return { type: "approval", request_id: v.request_id, approval_id: v.id, approve: v.approve, session: v.scope === "session" };
    case "approval_reply":
      if (!validRequestId(v.request_id)) throw new Error("invalid request_id");
      if (typeof v.text !== "string" || Buffer.byteLength(v.text) > 4096) throw new Error("approval_reply needs text of at most 4096 bytes");
      if (v.id !== undefined && !isInt(v.id)) throw new Error("approval_reply id must be a number");
      return { type: "reply", request_id: v.request_id, approval_id: v.id === undefined ? null : v.id, text: v.text };
    case "question_response": {
      if (!validRequestId(v.request_id)) throw new Error("invalid request_id");
      if (!isInt(v.id) || !Array.isArray(v.answers)) throw new Error("question_response needs a numeric id and answers");
      if (v.answers.length > 8) throw new Error("too many answers");
      for (const a of v.answers) {
        if (typeof a !== "string") throw new Error("answers must be strings");
        if (Buffer.byteLength(a) > 4096) throw new Error("answer too long");
      }
      return { type: "question", request_id: v.request_id, question_id: v.id, answers: v.answers as string[] };
    }
    case "ping":
      return { type: "ping" };
    case "shutdown":
      return { type: "shutdown" };
    default:
      throw new Error("unknown or missing type");
  }
}

/** The request line a client sends. */
export const requestLine = (id: string, args: string[]): string => JSON.stringify({ v: 2, type: "request", id, args });
export const cancelLine = (targetId: string): string => JSON.stringify({ v: 2, type: "cancel", target_id: targetId });
export const approvalLine = (requestId: string, id: number, approve: boolean, session = false): string => JSON.stringify({ v: 2, type: "approval_response", request_id: requestId, id, approve, ...(session ? { scope: "session" } : {}) });
/** The person's typed answer to a question asked in chat. The host alone decides whether the words mean yes or no. */
export const replyLine = (requestId: string, text: string, id?: number): string => JSON.stringify({ v: 2, type: "approval_reply", request_id: requestId, text, ...(id === undefined ? {} : { id }) });
export const questionLine = (requestId: string, id: number, answers: string[]): string => JSON.stringify({ v: 2, type: "question_response", request_id: requestId, id, answers });
