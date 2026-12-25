// Running one agent session through nexdra-host and presenting it. Used by `nexdra run` and by the REPL.

import { createInterface } from "node:readline";
import { hostProblem } from "./host.ts";
import { runLink, type Link, type ServeConnection } from "./serveclient.ts";
import type { ActivityMonitor } from "./activity.ts";
import { ActivityMonitor as AM } from "./activity.ts";
import { formatError, missingFinal, renderHostError, missingResultError, parseLine, renderApproval, renderEvent, renderPlan, renderResult, type HostLine } from "./render.ts";

export type SessionParams = {
  hostArgs: string[]; // arguments after `run`
  json: boolean;
  yes: boolean;
  /** Asks the person to approve a request; must resolve false when there is nobody to ask. */
  ask: (line: HostLine) => Promise<boolean | "session" | "gone">;
  /** Answers a question the model asked with ask_user; resolves to the chosen/typed answers, or [] for none. Absent: nobody is asked. */
  question?: (line: HostLine) => Promise<string[]>;
  /** Chat approval: shows the question as a chat message and resolves to the words the person types ("" for nothing). When set and the
   * host sent a `question`, the person's words go to the host as typed (`approval_reply`); this client never decides what they mean. */
  chat?: (question: string) => Promise<string>;
  /** Run this request on a long-lived `serve` connection (protocol V2) instead of a one-shot `run` process. */
  serve?: ServeConnection;
  stdout: NodeJS.WritableStream;
  stderr: NodeJS.WritableStream;
  /** Show a live "waiting" line after this many seconds without data. Undefined: never (no terminal, --json). */
  statusAfter?: number;
  /** Records what the host reports for this request (see activity.ts). */
  monitor?: ActivityMonitor;
  requestId?: string;
  /** Called with every parsed host line before it is handled (not in --json mode). The full-screen workspace uses it to
   * build structured messages; the classic output below is unchanged. Throwing from it is ignored. */
  onLine?: (line: HostLine) => void;
  /** Given a way to send the person's words to the running request. When set, host lines keep being read while `ask` waits. */
  onSay?: (say: (text: string) => void) => void;
};

/** `network show` reply -> seconds, or undefined when it cannot be read (the indicator then stays off). */
export function statusAfterSeconds(r: { ok: boolean; line: HostLine | null }): number | undefined {
  const n = (r.line?.settings as { status_after_s?: unknown } | undefined)?.status_after_s;
  return r.ok && typeof n === "number" && n >= 1 ? n : undefined;
}

export function waitingText(silentSeconds: number): string {
  return `Waiting for the model... last data ${silentSeconds}s ago (Ctrl-C cancels)`;
}

export type SessionOutcome = { code: number; result: HostLine | null };

export async function runSession(p: SessionParams): Promise<SessionOutcome> {
  // On a serve connection `--state` belongs to the connection, not to a request.
  const reqArgs = p.serve ? p.hostArgs.filter((a, i, all) => a !== "--state" && all[i - 1] !== "--state") : p.hostArgs;
  const link: Link = p.serve ? p.serve.submit(reqArgs) : runLink(reqArgs);
  const rl = link.lines;
  let result: HostLine | null = null;
  let errored = false;
  let cancelled = false;
  let streamed = false;
  let shownText = "";
  let atLineStart = true;
  // Live status: after `statusAfter` seconds of silence one line is rewritten every second; any output clears it.
  let lastData = Date.now();
  let statusShown = false;
  let paused = false;
  /** The chat question still waiting for words; cleared by any host line other than a notice about it. */
  let chatAsk: { id: number; question: string } | undefined;
  const mon = p.monitor;
  const rid = p.requestId ?? "ureq_0000";
  mon?.begin(rid);
  const showChanges = () => {
    if (!mon || !mon.live || p.json) return;
    for (const c of mon.takeChanges()) {
      const text = mon.format(c);
      if (text === null) continue;
      if (!atLineStart) p.stdout.write("\n");
      atLineStart = true;
      p.stderr.write(text + "\n");
    }
  };
  const clearStatus = () => {
    if (statusShown) {
      p.stderr.write("\r\x1b[2K");
      statusShown = false;
    }
  };
  const ticker =
    p.statusAfter !== undefined && !p.json
      ? setInterval(() => {
          const silent = Math.floor((Date.now() - lastData) / 1000);
          if (paused || silent < (p.statusAfter as number)) return;
          if (!statusShown && !atLineStart) {
            p.stdout.write("\n"); // never write over streamed text
            atLineStart = true;
          }
          p.stderr.write(`\r\x1b[2K${waitingText(silent)}`);
          statusShown = true;
        }, 1000)
      : null;
  ticker?.unref();

  const onSigint = () => {
    if (cancelled) {
      link.kill();
      return;
    }
    cancelled = true;
    p.stderr.write("\ncancelling... (Ctrl-C again to kill)\n");
    link.cancel();
  };
  process.on("SIGINT", onSigint);
  p.onSay?.((text) => link.reply(text));
  let asking: Promise<void> = Promise.resolve(); // one permission card at a time; a second request waits for the first

  try {
    for await (const raw of rl) {
      const line = parseLine(raw);
      if (!line) continue;
      if (p.json) p.stdout.write(raw + "\n");
      else if (p.onLine) {
        try {
          p.onLine(line);
        } catch {
          /* a presenter bug must not stop the request */
        }
      }
      if (line.type !== "result") lastData = Date.now();
      mon?.ingest(rid, line);
      showChanges();
      if (line.type !== "progress") clearStatus();
      if (line.type !== "approval_request" && line.type !== "approval_notice") chatAsk = undefined;
      switch (line.type) {
        case "progress":
          break; // a heartbeat: data is arriving; it only resets the silence clock
        case "notice":
          if (!p.json) {
            if (!atLineStart) p.stdout.write("\n");
            atLineStart = true;
            p.stderr.write(`${String(line.text ?? "")}\n`);
          }
          break;
        case "delta": {
          if (p.json) break;
          const t = String(line.text ?? "");
          if (t) {
            p.stdout.write(t);
            streamed = true;
            shownText += t;
            atLineStart = t.endsWith("\n");
          }
          break;
        }
        case "delta_reset":
          shownText = "";
          if (!p.json && streamed) {
            p.stdout.write("\n[the provider restarted its answer; what follows replaces the text above]\n");
            atLineStart = true;
          }
          break;
        case "approval_request": {
          if (!p.json && !atLineStart) p.stdout.write("\n");
          atLineStart = true;
          if (p.chat && !p.yes && !p.json && typeof line.question === "string") {
            paused = true;
            mon?.approvalAsked(rid, line);
            chatAsk = { id: Number(line.id), question: String(line.question) };
            link.reply(await p.chat(chatAsk.question), chatAsk.id);
            paused = false;
            lastData = Date.now();
            break;
          }
          const settle = async () => {
              let answer: boolean | "session" | "gone";
              paused = true;
              mon?.approvalAsked(rid, line);
              showChanges();
              if (p.yes) answer = true;
              else {
                if (!p.json) p.stderr.write(renderApproval(line) + "\n");
                answer = await p.ask(line);
              }
              paused = false;
              lastData = Date.now();
              const ok = answer !== false;
              mon?.approvalAnswered(rid, line, ok);
              showChanges();
              if (answer === "gone") return; // settled or withdrawn by what the person typed: nothing left to send
              link.approval(Number(line.id), ok, answer === "session");
              if (!p.json) p.stderr.write(answer === "session" ? "  -> approved for this session\n" : ok ? "  -> approved\n" : "  -> declined\n");
          };
          // With a way to talk (onSay) the host's lines must keep arriving while the person decides.
          if (p.onSay) asking = asking.then(settle).catch(() => {});
          else await settle();
          break;
        }
        case "approval_notice": {
          // The host did not take the words as an answer (or no question was waiting). Say so; if the question is still open, ask again.
          if (!p.json) p.stderr.write(`  ${String(line.message ?? "")}\n`);
          if (p.chat && chatAsk) {
            paused = true;
            link.reply(await p.chat(chatAsk.question), chatAsk.id);
            paused = false;
          }
          break;
        }
        case "notification": {
          // A notification from the model: shown on its own line, and the terminal bell is rung so a person who
          // looked away notices. The text is the model's own words, printed as data (control characters removed).
          const clean = (x: unknown) => String(x ?? "").replace(/[\u0000-\u0008\u000b-\u001f\u007f-\u009f]/g, "");
          if (!p.json) {
            if (!atLineStart) p.stdout.write("\n");
            p.stdout.write(`\u0007\u25cf notification: ${clean(line.title)}${line.body ? " \u2014 " + clean(line.body) : ""}\n`);
            atLineStart = true;
          }
          break;
        }
        case "question_request": {
          if (!p.json && !atLineStart) p.stdout.write("\n");
          atLineStart = true;
          paused = true;
          let answers: string[] = [];
          if (p.question && !p.yes) {
            try {
              answers = await p.question(line);
            } catch {
              answers = [];
            }
          }
          paused = false;
          lastData = Date.now();
          // Always answer (an empty answer tells the model nobody replied) so the host never waits for a timeout.
          link.question(Number(line.id), answers);
          break;
        }
        case "plan":
          if (!p.json) {
            if (!atLineStart) p.stdout.write("\n");
            atLineStart = true;
            p.stderr.write(renderPlan(line) + "\n");
          }
          break;
        case "warning":
          if (!p.json) p.stderr.write(`warning: ${String(line.message)}\n`);
          break;
        case "error":
          errored = true;
          if (!p.json) p.stderr.write(renderHostError(String(line.message)) + "\n");
          break;
        case "result":
          result = line;
          break;
        default: {
          if (p.json) break;
          const r = mon?.live ? null : renderEvent(line); // live activity lines replace the plain event lines
          if (r) {
            if (!atLineStart) p.stdout.write("\n");
            atLineStart = true;
            p.stderr.write(r + "\n");
          }
        }
      }
    }
  } finally {
    process.off("SIGINT", onSigint);
    if (ticker) clearInterval(ticker);
    clearStatus();
    if (mon) {
      mon.finish(rid, cancelled ? "cancelled" : result && result.outcome === "completed" ? "completed" : "failed");
      showChanges();
    }
  }
  const code: number = await link.exitCode();
  // Completion guard (delivery side): a request never ends silently. No result line and no error line = the runtime died.
  if (!result && !errored && !cancelled) {
    const msg = missingResultError(code, link.stderrTail?.() ?? "", hostProblem());
    if (!p.json) {
      if (!atLineStart) p.stdout.write("\n");
      p.stderr.write(msg + "\n");
      atLineStart = true;
    }
    try { p.onLine?.({ type: "error", message: msg, synthesized: true } as HostLine); } catch { /* presenter bug */ }
    errored = true;
  }
  if (result && !p.json && result.outcome === "completed" && !String(result.final_text ?? "").trim() && !shownText.trim()) {
    p.stderr.write(formatError({ what: "the request finished but no answer text was returned", code: "RUN-002", done: "the runtime reported the request as completed", next: "ask again, or run with --developer to see the model replies" }) + "\n");
  }
  if (result && !p.json) {
    if (!atLineStart) p.stdout.write("\n");
    // Streamed text was already shown as it arrived; do not print the answer twice.
    const text = renderResult(result);
    if (!streamed) p.stdout.write(text + "\n");
    else {
      const cut = text.indexOf("\n\n") >= 0 ? text.indexOf("\n\n") : text.length;
      const extra = missingFinal(shownText, String(result.final_text ?? ""));
      p.stdout.write(text.slice(0, cut) + "\n" + (extra ? extra + "\n" : ""));
    }
  }
  if (errored || code !== 0) return { code: code || 1, result };
  return { code: result && result.outcome === "completed" ? 0 : 3, result };
}
