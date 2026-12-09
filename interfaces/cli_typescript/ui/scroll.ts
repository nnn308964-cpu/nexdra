// Smooth scrolling: wheel events, swipes and page keys all feed ONE controller that moves the view toward a target a little each frame.
//
// Why: a terminal reports a swipe as many separate events (Termux: one per row of finger movement) and a mouse wheel as one event per
// notch. Applying each event at once makes the text jump and, on a phone, stutter. Here an event only moves the TARGET; the view eases
// toward it (exponential smoothing, about 80 ms), consecutive events in a fast swipe gain speed (up to 3x, gone after a short pause), the
// movement stops at the ends, and the frame rate is capped (30 per second) and only runs while something is moving, so a still screen costs
// nothing (matters on a weak phone). Anything else that changes the position (a new message jumping to the bottom, Home/End) wins: the
// controller notices and adopts the new position instead of fighting it.

export type ScrollerIO = {
  get: () => number;
  set: (n: number) => void;
  /** The largest valid position (re-read on every step: content grows and the window resizes). */
  max: () => number;
  draw: () => void;
  now?: () => number;
  /** Starts a repeating timer; returns a function that stops it. Replaced in tests. */
  every?: (ms: number, f: () => void) => () => void;
};

export const FRAME_MS = 33;
const EASE_MS = 80;
const BURST_GAP_MS = 70;
const PAUSE_MS = 200;
const MAX_BOOST = 3;

export class Scroller {
  private pos = 0;
  private target = 0;
  private shown = 0;
  private lastEvent = -1e9;
  private streak = 0;
  private lastTick = 0;
  private stop: (() => void) | null = null;
  private readonly io: Required<ScrollerIO>;

  constructor(io: ScrollerIO) {
    this.io = {
      now: Date.now,
      every: (ms, f) => {
        const t = setInterval(f, ms);
        t.unref?.();
        return () => clearInterval(t);
      },
      ...io,
    };
  }

  get moving(): boolean {
    return this.stop !== null;
  }

  private clamp(n: number): number {
    return Math.max(0, Math.min(n, this.io.max()));
  }

  /** Adopts the real position when something else moved the view. */
  private sync(): void {
    const cur = this.io.get();
    if (!this.moving || cur !== this.shown) {
      this.pos = this.target = this.shown = cur;
    }
  }

  /** Moves the target by `lines` (positive = further from the start of the range the caller defines). `boost` lets a burst accelerate. */
  nudge(lines: number, boost = true): void {
    this.sync();
    const t = this.io.now();
    const gap = t - this.lastEvent;
    this.lastEvent = t;
    if (!boost || gap > PAUSE_MS) this.streak = 0;
    else if (gap < BURST_GAP_MS) this.streak = Math.min(this.streak + 1, 2 * (MAX_BOOST - 1) * 2);
    const mult = boost ? 1 + Math.min(this.streak / 4, MAX_BOOST - 1) : 1;
    this.target = this.clamp(this.target + lines * mult);
    this.start();
  }

  /** Moves at once, no easing (Home, End, a new message). */
  jump(n: number): void {
    this.cancel();
    const v = this.clamp(n);
    this.pos = this.target = this.shown = v;
    this.io.set(v);
    this.io.draw();
  }

  cancel(): void {
    this.stop?.();
    this.stop = null;
  }

  private start(): void {
    if (this.stop) return;
    this.lastTick = this.io.now();
    this.stop = this.io.every(FRAME_MS, () => this.step(this.io.now()));
    this.step(this.lastTick); // the first frame is not delayed
  }

  /** One animation frame at time `t`. Public so tests can drive it with their own clock. */
  step(t: number): void {
    const cur = this.io.get();
    if (cur !== this.shown) {
      // someone else moved the view: stop animating toward the old target
      this.pos = this.target = this.shown = cur;
      this.cancel();
      return;
    }
    const dt = Math.max(1, Math.min(t - this.lastTick, 100));
    this.lastTick = t;
    this.target = this.clamp(this.target);
    this.pos += (this.target - this.pos) * (1 - Math.exp(-dt / EASE_MS));
    if (Math.abs(this.target - this.pos) < 0.45) this.pos = this.target;
    const next = Math.round(this.pos);
    if (next !== this.shown) {
      this.shown = next;
      this.io.set(next);
      this.io.draw();
    }
    if (this.pos === this.target) this.cancel();
  }
}
