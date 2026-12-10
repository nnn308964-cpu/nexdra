// A small, safe Markdown renderer for chat text: fenced code, inline code, bold, italic, headings, lists, links to http(s), paragraphs.
// Everything is escaped FIRST; tags are only ever produced by this file, never copied from the text, so model output cannot inject HTML.
const ESC = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" };
export const escapeHtml = (s) => String(s).replace(/[&<>"']/g, (c) => ESC[c]);

function inline(raw) {
  let s = escapeHtml(raw);
  const codes = [];
  s = s.replace(/`([^`\n]+)`/g, (_, c) => (codes.push(c), `\u0000${codes.length - 1}\u0000`));
  s = s.replace(/\*\*([^*\n]+)\*\*/g, "<strong>$1</strong>");
  s = s.replace(/(^|[\s(])\*([^*\n]+)\*(?=$|[\s).,;:!?])/g, "$1<em>$2</em>");
  s = s.replace(/\bhttps?:\/\/[^\s<>&"')\]]+/g, (u) => `<a href="${u}" target="_blank" rel="noopener noreferrer">${u}</a>`);
  return s.replace(/\u0000(\d+)\u0000/g, (_, i) => `<code>${codes[Number(i)]}</code>`);
}

export function renderMarkdown(text) {
  const out = [];
  const parts = String(text).split(/```/);
  parts.forEach((part, i) => {
    if (i % 2 === 1) {
      // fenced code: the first line may name the language; the rest is shown exactly as written
      const nl = part.indexOf("\n");
      const lang = nl >= 0 ? part.slice(0, nl).trim().replace(/[^A-Za-z0-9_+-]/g, "").slice(0, 20) : "";
      const body = nl >= 0 ? part.slice(nl + 1) : part;
      out.push(`<pre dir="ltr"><code${lang ? ` data-lang="${lang}"` : ""}>${escapeHtml(body.replace(/\n$/, ""))}</code></pre>`);
      return;
    }
    let list = null;
    const close = () => {
      if (list) out.push(`</${list}>`);
      list = null;
    };
    let para = [];
    const flush = () => {
      if (para.length) out.push(`<p>${para.map(inline).join("<br>")}</p>`);
      para = [];
    };
    for (const line of part.split("\n")) {
      const h = /^(#{1,3})\s+(.+)$/.exec(line);
      const ul = /^\s*[-*]\s+(.+)$/.exec(line);
      const ol = /^\s*\d+[.)]\s+(.+)$/.exec(line);
      if (h) {
        flush(); close();
        out.push(`<h${h[1].length + 2}>${inline(h[2])}</h${h[1].length + 2}>`);
      } else if (ul || ol) {
        flush();
        const kind = ul ? "ul" : "ol";
        if (list !== kind) { close(); out.push(`<${kind}>`); list = kind; }
        out.push(`<li>${inline((ul || ol)[1])}</li>`);
      } else if (line.trim() === "") {
        flush(); close();
      } else {
        close();
        para.push(line);
      }
    }
    flush(); close();
  });
  return out.join("");
}
