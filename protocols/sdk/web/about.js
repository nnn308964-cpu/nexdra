// About, privacy and licences. Static text only (no network, no storage); every sentence is a translated string.
import { el, openDialog } from "./ui.js";

export function createAbout({ L, version }) {
  const sec = (h, ...body) => el("section", { class: "about-sec" }, el("h3", { text: L(h) }), ...body);
  const p = (k) => el("p", { text: L(k) });
  return { open() {
    openDialog({ title: L("aboutTitle"), wide: true, body: [el("div", { class: "about" },
      sec("aboutWhatH", p("aboutWhat"), version() ? el("p", { class: "mono", text: "Nexdra Core " + version() }) : null),
      sec("aboutStoredH", el("ul", {}, el("li", { text: L("aboutStored1") }), el("li", { text: L("aboutStored2") }), el("li", { text: L("aboutStored3") }))),
      sec("aboutHostH", p("aboutHost")), sec("aboutProvH", p("aboutProv")), sec("aboutAiH", p("aboutAi")),
      sec("aboutLicH", p("aboutLic")), sec("aboutA11yH", p("aboutA11y")),
      el("p", { class: "note", text: L("aboutNote") }))],
      actions: [{ label: L("close"), kind: "primary", onclick: (d) => d.close() }] });
  } };
}
