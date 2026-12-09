// `/scroll test`: shows what the terminal really sends when the person swipes, so a scrolling problem on a particular phone or terminal can be
// understood instead of guessed. It only counts the raw input; it changes nothing.

export class ScrollProbe {
  chunks = 0;
  wheel = 0;
  arrows = 0;
  page = 0;
  taps = 0;
  other = 0;
  samples: string[] = [];

  feed(text: string): void {
    this.chunks++;
    if (this.samples.length < 12) this.samples.push(Array.from(Buffer.from(text, "utf8").subarray(0, 24)).map((b) => b.toString(16).padStart(2, "0")).join(" "));
    let rest = text;
    const take = (re: RegExp, f: (n: number) => void) => {
      const m = rest.match(re);
      if (m) {
        f(m.length);
        rest = rest.replace(re, "");
      }
    };
    take(/\x1b\[<6[45];\d+;\d+M/g, (n) => (this.wheel += n)); // SGR wheel
    take(/\x1b\[<\d+;\d+;\d+[Mm]/g, (n) => (this.taps += n)); // SGR click, release, move
    take(/\x1b\[M[`a]../gs, (n) => (this.wheel += n)); // X10 wheel
    take(/\x1b\[9[67];\d+;\d+M/g, (n) => (this.wheel += n)); // urxvt wheel
    take(/\x1b\[M.../gs, (n) => (this.taps += n)); // X10 click
    take(/\x1b(?:\[|O)[AB]/g, (n) => (this.arrows += n));
    take(/\x1b\[[56]~/g, (n) => (this.page += n));
    if (rest.length > 0) this.other++;
  }

  report(mouseReporting: boolean, termux: boolean): string[] {
    const out = [
      `Mouse reporting requested from the terminal: ${mouseReporting ? "yes" : "no"}${termux ? " (Termux detected)" : ""}`,
      "",
      `Reads received:        ${this.chunks}`,
      `Wheel / swipe events:  ${this.wheel}`,
      `Arrow keys:            ${this.arrows}`,
      `Page keys:             ${this.page}`,
      `Taps / clicks:         ${this.taps}`,
      `Other input:           ${this.other}`,
      "",
    ];
    if (this.chunks === 0) out.push("VERDICT: nothing arrived. You did not touch the screen, or the terminal sends nothing for a swipe. Try the Page keys (Termux extra keys) or NEXDRA_MOUSE=1.");
    else if (this.wheel > 0) out.push("VERDICT: wheel events arrive, so swiping should scroll the conversation. If it still does not, the conversation is shorter than the screen.");
    else if (this.arrows > 0) out.push(`VERDICT: the terminal turns a swipe into arrow keys (${this.arrows}). ${mouseReporting ? "Mouse reporting is on but the terminal ignores it." : "Mouse reporting is off: start with NEXDRA_MOUSE=1."} Nexdra treats three or more arrows in one read as scrolling, but single arrows still walk the history.`);
    else if (this.taps > 0) out.push("VERDICT: only taps arrive: the terminal reports touches but not swipes as a wheel. Use the Page keys or two-finger gestures if your terminal has them.");
    else out.push("VERDICT: input arrived but it is not a swipe. Send the sample bytes below to the developer.");
    out.push("", "First reads (hex):", ...this.samples.map((s, i) => `  ${String(i + 1).padStart(2)}: ${s}`));
    return out;
  }
}
