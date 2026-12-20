// Permission questions are asked IN THE CHAT. The host writes the question (what, on what, why, the risk, "reply yes or no"); this module shows it
// as a chat message and returns the person's own words. There is no menu, picker or card: the host alone decides whether the words mean yes or no.
// Closing the input (end of file) or pressing Ctrl-C answers "no": silence never approves.
import { readLine, type Terminal } from "./tui.ts";

export function chatAsker(term: Terminal, write: (text: string) => void): (question: string) => Promise<string> {
  return async (question) => {
    write(`\n${question}`);
    const r = await readLine(term, { prompt: "you> ", commands: [] });
    return r.kind === "line" ? r.text : "no";
  };
}
