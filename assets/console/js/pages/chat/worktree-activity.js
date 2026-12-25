// Which worktree the agent of a conversation works in, read from its tool calls (pure). The conversation's folder stays
// where it is when an agent moves with `cd`, so the selection alone does not tell.
import { comparable, worktreeContainers } from "./selection/folder-model.js";
import { normalizeToolEvent, stripShellWrapper, trajectoryRowCategory } from "./tool-event.js";

/** Looking into a worktree is not working in it. */
const LOOKING_KINDS = new Set(["read", "search", "fetch", "think"]);
const NAME = /^[^\s/"'`;|&()<>$*?[\]{},:]+/;

/** The worktrees of `prefixes` that `text` names, in the order they appear: `{ dir, at }`. */
function mentions(text, prefixes) {
  const found = [];
  for (const prefix of prefixes) {
    for (let at = text.indexOf(prefix); at !== -1; at = text.indexOf(prefix, at + prefix.length)) {
      const name = NAME.exec(text.slice(at + prefix.length))?.[0];
      if (name) found.push({ dir: prefix + name, at });
    }
  }
  return found.sort((a, b) => a.at - b.at);
}

const only = (found) => new Set(found.map(({ dir }) => dir)).size === 1 ? found[0].dir : null;

/** A command works where it first changes to; without a `cd`, in the one worktree it names. */
function commandWorktree(command, prefixes) {
  const found = mentions(command, prefixes);
  const entered = found.find(({ at }) => /(?:^|[\s;&|(])(?:cd|pushd|Set-Location|git\s+-C)\s+["']?$/i.test(command.slice(0, at)));
  return entered?.dir ?? only(found);
}

function callWorktree(event, prefixes, removed) {
  const { input, toolKind } = event;
  if (!input || LOOKING_KINDS.has(toolKind)) return null;
  const fields = typeof input === "object" ? input : { command: input };
  const command = [].concat(fields.command ?? fields.cmd ?? []).filter((part) => typeof part === "string").join(" ");
  if (command) {
    const text = comparableText(stripShellWrapper(command), prefixes);
    const gone = /\bworktree\s+remove\b/.exec(text);
    if (gone) {
      for (const { dir, at } of mentions(text, prefixes)) if (at > gone.index) removed.add(dir);
    } else if (!/\bworktree\s+add\b/.test(text)) {
      const dir = commandWorktree(text, prefixes);
      if (dir) return dir;
    }
  }
  const path = [fields.file_path, fields.path, fields.notebook_path, fields.cwd, fields.workdir]
    .find((value) => typeof value === "string" && value);
  return path ? only(mentions(comparable(path), prefixes)) : null;
}

/** `comparable` for a whole command: only a Windows repository has separators and letter case to unify. */
function comparableText(text, prefixes) {
  return /^[a-z]:/.test(prefixes[0]) ? text.replace(/\\/g, "/").toLowerCase() : text;
}

/**
 * The worktree of the repository at `root` that the newest telling tool call works in: its folder, or null.
 * A worktree that a later command removed is passed over.
 * @param {{ events?: object[] }[]} turnSummaries oldest first, as the session events give them
 */
export function workingWorktree(turnSummaries, root) {
  if (!root) return null;
  const prefixes = worktreeContainers(root).map((path) => `${comparable(path)}/`);
  const removed = new Set();
  for (const { events = [] } of [...(turnSummaries ?? [])].reverse()) {
    for (let index = events.length - 1; index >= 0; index -= 1) {
      const event = normalizeToolEvent(events[index]);
      if (trajectoryRowCategory(event.eventKind) !== "tool") continue;
      const dir = callWorktree(event, prefixes, removed);
      if (dir && !removed.has(dir)) return dir;
    }
  }
  return null;
}
