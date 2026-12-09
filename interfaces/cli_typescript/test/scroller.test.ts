import { test } from "node:test";
import assert from "node:assert/strict";
import { Scroller, FRAME_MS } from "../ui/scroll.ts";

function rig(max = 100, start = 0) {
  const st = { pos: start, max, draws: 0, t: 0, timers: 0, running: null as null | (() => void) };
  const s = new Scroller({
    get: () => st.pos,
    set: (n) => void (st.pos = n),
    max: () => st.max,
    draw: () => void st.draws++,
    now: () => st.t,
    every: (_ms, f) => {
      st.timers++;
      st.running = f;
      return () => void (st.running = null);
    },
  });
  /** Advances the clock frame by frame while the controller is moving. */
  const run = (ms: number) => {
    for (let i = 0; i < ms / FRAME_MS && st.running; i++) {
      st.t += FRAME_MS;
      st.running();
    }
  };
  return { st, s, run };
}

test("an event moves the target and the view eases toward it frame by frame, then stops (no timer left running)", () => {
  const { st, s, run } = rig();
  s.nudge(10);
  const seen: number[] = [st.pos];
  for (let i = 0; i < 12 && st.running; i++) {
    st.t += FRAME_MS;
    st.running();
    seen.push(st.pos);
  }
  assert.equal(st.pos, 10, "it arrives exactly");
  assert.ok(seen.slice(1).every((v, i) => v >= seen[i]), "never goes backwards: " + seen.join(","));
  assert.ok(new Set(seen).size > 4, "it passes through intermediate positions (smooth), not one jump: " + seen.join(","));
  assert.equal(s.moving, false);
  assert.equal(st.running, null, "a still screen runs no timer");
  run(200);
  assert.equal(st.pos, 10);
});

test("a fast swipe (events close together) gains speed, a pause resets it, and a single event does not", () => {
  const a = rig();
  a.s.nudge(1);
  a.run(400);
  assert.equal(a.st.pos, 1, "an isolated event moves exactly one line");
  const b = rig();
  for (let i = 0; i < 10; i++) {
    b.s.nudge(1);
    b.st.t += 30;
    b.st.running?.();
  }
  b.run(600);
  assert.ok(b.st.pos > 10 && b.st.pos <= 30, `a burst of 10 events goes further than 10 lines, but is bounded: ${b.st.pos}`);
  const c = rig();
  c.s.nudge(1);
  c.run(500);
  c.st.t += 1000;
  c.s.nudge(1);
  c.run(500);
  assert.equal(c.st.pos, 2, "after a pause there is no leftover speed");
});

test("it stops at both ends and never overshoots, even when the content shrinks mid-way", () => {
  const { st, s, run } = rig(20, 18);
  s.nudge(50);
  run(1000);
  assert.equal(st.pos, 20);
  s.nudge(-500);
  st.max = 20;
  run(1500);
  assert.equal(st.pos, 0);
  const r = rig(50, 0);
  r.s.nudge(40);
  r.run(100);
  r.st.max = 12; // the window got bigger: less to scroll
  r.run(1500);
  assert.ok(r.st.pos <= 12, "clamped to the new end: " + r.st.pos);
});

test("something else moving the view wins: jump, a new message resetting the position, or Home/End", () => {
  const { st, s, run } = rig();
  s.nudge(30);
  run(100);
  assert.ok(st.pos > 0 && st.pos < 30);
  st.pos = 0; // a new message arrived and the app scrolled to the bottom
  run(500);
  assert.equal(st.pos, 0, "the animation does not drag the view back to its old target");
  s.nudge(5);
  run(300);
  assert.equal(st.pos, 5, "and it works again from the new place");
  s.jump(40);
  assert.equal(st.pos, 40);
  assert.equal(st.running, null);
  s.jump(500);
  assert.equal(st.pos, 100, "a jump is clamped too");
});

test("frames are capped and redraws only happen when the shown line changes", () => {
  const { st, s, run } = rig();
  s.nudge(2);
  run(1000);
  assert.equal(st.pos, 2);
  assert.ok(st.draws <= 4, `two lines need at most a couple of redraws, got ${st.draws}`);
  assert.equal(st.timers, 1);
  assert.ok(FRAME_MS >= 33, "30 frames a second at most");
});
