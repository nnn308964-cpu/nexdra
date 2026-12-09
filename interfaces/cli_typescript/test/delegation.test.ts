import { test } from "node:test";
import assert from "node:assert/strict";
import { applyDelegation, describeDelegation, recognizeDelegation } from "../delegation.ts";

const g = (s: string) => recognizeDelegation(s);

test("English grants name what is allowed and say it lasts for the session or needs no asking", () => {
  assert.deepEqual(g("You are allowed to create, edit, delete and run build commands inside this project for the entire session. Don't ask me every time."), { kind: "grant", categories: ["WRITE", "DELETE", "EXECUTE"], broad: false });
  assert.deepEqual(g("You may edit files in this project throughout the session without asking."), { kind: "grant", categories: ["WRITE"], broad: false });
  assert.deepEqual(g("You have permission to do whatever is necessary to complete this task during this session."), { kind: "grant", categories: ["READ", "WRITE", "EXECUTE"], broad: true });
});

test("Arabic grants are understood the same way", () => {
  assert.deepEqual(g("مسموح لك تنشئ وتعدل وتحذف الملفات وتشغل الاختبارات طول الجلسة، لا تسألني كل مرة"), { kind: "grant", categories: ["WRITE", "DELETE", "EXECUTE"], broad: false });
  assert.deepEqual(g("أسمح لك بتعديل الملفات في هذا المشروع بدون ما تسأل"), { kind: "grant", categories: ["WRITE"], broad: false });
  assert.deepEqual(g("لك الإذن بكل ما يلزم لإنجاز هذه المهمة طوال الجلسة"), { kind: "grant", categories: ["READ", "WRITE", "EXECUTE"], broad: true });
});

test("ambiguous or ordinary lines are not grants", () => {
  for (const s of [
    "Do what you think is appropriate.",
    "Please edit the login page",
    "Can you delete the old build folder?",
    "You are allowed to do that",
    "how do I run the tests for the whole session?",
    "اعمل اللي تشوفه مناسب",
    "عدل الملف من فضلك",
    "hi",
    "/allow WRITE",
    "You may edit files ```rm -rf /``` for the session",
  ]) assert.equal(g(s), null, s);
});

test("revoking: all powers, one category, or read-only", () => {
  assert.deepEqual(g("Stop all temporary powers."), { kind: "revoke", categories: "all" });
  assert.deepEqual(g("Withdraw permission to delete files"), { kind: "revoke", categories: ["DELETE"] });
  assert.deepEqual(g("You are only allowed to use reading tools."), { kind: "revoke", categories: ["WRITE", "DELETE", "EXECUTE"] });
  assert.deepEqual(g("الغي الصلاحيات"), { kind: "revoke", categories: "all" });
});

test("a delegation is bounded: only the four ordinary categories, per workspace, merged, and revocable", () => {
  const a = applyDelegation(undefined, { kind: "grant", categories: ["WRITE"], broad: false }, "/p", "t1")!;
  assert.deepEqual(a, { categories: ["WRITE"], workspace: "/p", since: "t1" });
  const b = applyDelegation(a, { kind: "grant", categories: ["EXECUTE", "READ"], broad: false }, "/p", "t2")!;
  assert.deepEqual(b.categories, ["READ", "WRITE", "EXECUTE"]);
  assert.equal(b.since, "t1");
  const other = applyDelegation(b, { kind: "grant", categories: ["READ"], broad: false }, "/other", "t3")!;
  assert.deepEqual(other.categories, ["READ"], "a grant for another folder does not carry the old one over");
  assert.deepEqual(applyDelegation(b, { kind: "revoke", categories: ["WRITE"] }, "/p")!.categories, ["READ", "EXECUTE"]);
  assert.equal(applyDelegation(b, { kind: "revoke", categories: "all" }, "/p"), undefined);
  const d = describeDelegation(["WRITE"], "/p").join("\n");
  assert.match(d, /this session only/);
  assert.match(d, /network access, installing, secrets/);
});
