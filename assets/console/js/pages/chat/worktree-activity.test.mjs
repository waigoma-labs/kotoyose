import assert from "node:assert/strict";
import test from "node:test";

import { workingWorktree } from "./worktree-activity.js";

const root = "/work/app";
const wt = (name) => `${root}/.worktrees/${name}`;
const call = (input, tool_kind = "execute") => ({ kind: "tool_call", payload: { type: "tool_call", id: "c", tool_kind, input } });
const turns = (...calls) => calls.map((event) => ({ events: [event] }));
const run = (command) => call({ command });

test("the newest call that works in a worktree names it", () => {
  assert.equal(workingWorktree(turns(run(`cd ${wt("a")} && make`), run(`cd ${wt("b")}; ls`)), root), wt("b"));
  assert.equal(workingWorktree(turns(run(`cd ${wt("a")} && make`), run("ls")), root), wt("a"), "a call elsewhere changes nothing");
  assert.equal(workingWorktree(turns(call({ file_path: `${wt("a")}/src/x.js` }, "edit")), root), wt("a"));
  assert.equal(workingWorktree(turns(call({ command: "make", cwd: `${wt("a")}/web` })), root), wt("a"));
  assert.equal(workingWorktree(turns(run(`cd ${root}/.claude/worktrees/c && ls`)), root), `${root}/.claude/worktrees/c`);
  assert.equal(workingWorktree(turns(call(`git -C ${wt("a")} status`)), root), wt("a"));
});

test("a call that only looks at worktrees, or names several, does not count", () => {
  assert.equal(workingWorktree(turns(call({ file_path: `${wt("a")}/x` }, "read")), root), null);
  assert.equal(workingWorktree(turns(run(`du -sh ${wt("a")} ${wt("b")}`)), root), null);
  assert.equal(workingWorktree(turns(run(`cd ${wt("a")} && diff x ${wt("b")}/x`)), root), wt("a"), "the one it entered");
  assert.equal(workingWorktree(turns(run(`ls ${root}/.worktrees/$name ${root}/.worktrees/*`)), root), null);
  assert.equal(workingWorktree(turns(run(`cd /other/.worktrees/a && ls`)), root), null);
  assert.equal(workingWorktree([], root), null);
  assert.equal(workingWorktree(turns(run("ls")), null), null);
});

test("a removed worktree is passed over", () => {
  assert.equal(workingWorktree(turns(
    run(`cd ${wt("a")} && make`), run(`cd ${wt("b")} && make`), run(`cd ${root} && git worktree remove --force ${wt("b")}`),
  ), root), wt("a"));
});

test("a Windows folder is told however it is spelled", () => {
  const events = turns(call({ command: 'cd "c:\\Work\\App\\.worktrees\\One\\src"; dir' }));
  assert.equal(workingWorktree(events, "C:\\work\\app"), "c:/work/app/.worktrees/one");
});
