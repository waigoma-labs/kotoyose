// フォルダピッカー用の DOM 非依存モデル。
// B21: クライアント側の roots 判定は持たず、サーバーの browse 状態と最近のフォルダ一覧のみを扱う。

import { t } from "../../../core/i18n.js";

const BROWSE_POLICY = Object.freeze({
  host: Object.freeze({ canBrowse: true, note: null }),
  child: Object.freeze({ canBrowse: true, note: null }),
  none: Object.freeze({ canBrowse: false, note: null }),
  child_unsupported: Object.freeze({ canBrowse: false, note: t("Update the Child to browse folders") }),
  child_offline: Object.freeze({ canBrowse: false, note: t("Child is offline") }),
});

// 未知の外部 place.browse 値は UI を落とさず安全側 (参照不可・理由文言は捏造しない) に倒す。
const DEFAULT_BROWSE = Object.freeze({ canBrowse: false, note: null });

const extractPath = (entry) => {
  const raw = typeof entry === "string" ? entry : entry?.path;
  return typeof raw === "string" && raw.trim() ? raw : null;
};

/**
 * フォルダピッカーの表示状態を生成する。
 * サーバーから返る place.browse に応じて参照可否と案内文言を決定する。
 */
export function folderMenu({ recent = [], place = null } = {}) {
  const seen = new Set();
  const recentPaths = [];
  for (const entry of Array.isArray(recent) ? recent : []) {
    const path = extractPath(entry);
    if (!path || seen.has(path)) continue;
    seen.add(path);
    recentPaths.push(path);
  }
  const policy = place && typeof place.browse === "string" && Object.hasOwn(BROWSE_POLICY, place.browse)
    ? BROWSE_POLICY[place.browse]
    : DEFAULT_BROWSE;
  return { recent: recentPaths, canBrowse: policy.canBrowse, note: policy.note };
}

export function folderChipLabel(path) {
  if (/^[A-Za-z]:[\\/]+$/.test(path)) return path;
  return path.split(/[\\/]+/).filter(Boolean).at(-1) ?? path;
}

/**
 * The parts of a path inside `<repo>/.worktrees/<name>` or `<repo>/.claude/worktrees/<name>`, or null for any other
 * path: the folder's name (`folder`), the worktree's `name` and directory (`dir`), the repository's path (`root`) and
 * the path below the worktree (`inside`, null at its top). Read from the path alone, so it works for a Child's folder too.
 */
export function worktreeOf(path) {
  const found = /^((.*[^\\/])[\\/]+(?:\.worktrees|\.claude[\\/]+worktrees)[\\/]+([^\\/]+))(?:[\\/]+(.*))?$/.exec(String(path ?? ""));
  if (!found) return null;
  const [, dir, root, name, below] = found;
  const inside = below?.replace(/[\\/]+$/, "") || null;
  return { folder: folderChipLabel(inside || root), name, dir, root, inside };
}

/**
 * Recent folders with a repository and its worktrees gathered into one row, in the order of each row's newest path.
 * A repository is told by its place and path, so a folder of it outside every worktree keeps a row of its own.
 * @param {{ place: string, path: string }[]} entries newest first
 * @returns {{ place: string, root: string, main: string|null,
 *   worktrees: ({ path: string } & ReturnType<typeof worktreeOf>)[] }[]} `root` is the repository's (or the plain
 *   folder's) path, `main` that path when it is one of the entries
 */
export function groupWorktrees(entries = []) {
  const keyOf = (place, path) => JSON.stringify([place, comparable(path)]);
  const read = entries.map(({ place, path }) => ({ place, path, worktree: worktreeOf(path) }));
  const repositories = new Set(read.filter(({ worktree }) => worktree).map(({ place, worktree }) => keyOf(place, worktree.root)));
  const rows = new Map();
  for (const { place, path, worktree } of read) {
    const root = worktree?.root ?? path;
    const repository = keyOf(place, root);
    const key = repositories.has(repository) ? repository : JSON.stringify([place, path]);
    if (!rows.has(key)) rows.set(key, { place, root, main: null, worktrees: [] });
    const row = rows.get(key);
    if (worktree) row.worktrees.push({ path, ...worktree });
    else row.main ??= path;
  }
  return [...rows.values()];
}

/** True when a search reads as an absolute path ("/srv", "~/work", "C:\\work", "\\\\host\\share"), so it can be used as typed. */
export function looksLikePath(text) {
  return /^(?:\/|~(?:[\\/]|$)|[A-Za-z]:[\\/]|\\\\)/.test(String(text ?? "").trim());
}

/** Shorten a long path in the middle, keeping its start and its last folders. */
export function shortenPath(path, max = 38) {
  if (path.length <= max) return path;
  const tail = Math.ceil(max * 0.6);
  return `${path.slice(0, max - tail - 1)}…${path.slice(-tail)}`;
}

export const HOST = "host";

/** The machine a place runs on: "host" or "child:<name>" (a place without one is on the Host). */
export function machineOf(place) {
  return typeof place?.on === "string" && place.on.startsWith("child:") ? place.on : HOST;
}

const childName = (machine) => machine.slice("child:".length);

/**
 * The machines the folder popup lists: this machine first, then every enrolled Child (`/admin/children`, revoked
 * ones left out) and any Child a place names that the list lacks. `online` is false only when the Child is known to
 * be away; `places` are the catalog places on that machine.
 * @returns {{ id: string, label: string, online: boolean, places: object[] }[]}
 */
export function folderMachines(places = [], children = []) {
  const machines = new Map([[HOST, { id: HOST, label: t("This machine"), online: true, places: [] }]]);
  for (const child of children ?? []) {
    if (!child?.name || child.revoked === true || child.status === "revoked") continue;
    const online = child.connected === true || child.status === "online";
    machines.set(`child:${child.name}`, { id: `child:${child.name}`, label: child.name, online, places: [] });
  }
  for (const place of places ?? []) {
    const id = machineOf(place);
    if (!machines.has(id)) {
      machines.set(id, { id, label: childName(id), online: place.browse !== "child_offline", places: [] });
    }
    machines.get(id).places.push(place);
  }
  return [...machines.values()];
}

/** Where a repository keeps its worktrees, as paths below its root (the two places `worktreeOf` reads). */
const WORKTREE_CONTAINERS = [[".worktrees"], [".claude", "worktrees"]];

export function worktreeContainers(root) {
  return WORKTREE_CONTAINERS.map((parts) => parts.reduce(newFolderPath, root));
}

export function sameFolder(a, b) {
  return comparable(a) === comparable(b);
}

/**
 * The worktrees of the repository at `root` for the worktree popup, one row each: those among `recent` first, in its
 * order (newest first), then the other `listed` folders and the `current` one by name.
 * @param {{ root: string, recent?: string[], listed?: string[], current?: string, branches?: Map<string, string> }}
 *   sources folders; one inside a worktree stands for the worktree, and one of another repository is left out.
 *   `branches` holds the checked-out branch by the worktree's `comparable` folder
 * @returns {{ name: string, path: string, branch?: string }[]} `path` is the worktree's top folder; `branch` is left
 *   out when unknown or the same as `name`
 */
export function worktreeChoices({ root, recent = [], listed = [], current, branches = new Map() }) {
  const rows = new Map();
  const add = (paths) => paths.flatMap((path) => {
    const worktree = worktreeOf(path);
    if (!worktree || !sameFolder(worktree.root, root)) return [];
    const key = comparable(worktree.dir);
    if (rows.has(key)) return [];
    const branch = branches.get(key);
    rows.set(key, { name: worktree.name, path: worktree.dir, ...(branch && branch !== worktree.name && { branch }) });
    return [rows.get(key)];
  });
  const first = add(recent);
  const rest = add([...listed, current]).sort((a, b) => a.name.localeCompare(b.name) || a.path.localeCompare(b.path));
  return [...first, ...rest];
}

// Paths are compared as written: separators unified, a trailing one dropped, drive letters case-folded.
export function comparable(path) {
  const unified = String(path ?? "").trim().replace(/\\/g, "/").replace(/\/+$/, "") || "/";
  return /^[A-Za-z]:/.test(unified) ? unified.toLowerCase() : unified;
}

const holds = (root, target) => {
  const base = comparable(root);
  return target === base || target.startsWith(base === "/" ? "/" : `${base}/`);
};

/** Whether `path` is one of `roots` or below one. A hint for the page: the server checks the folder itself. */
export function folderInside(path, roots = []) {
  const target = comparable(path);
  return roots.some((root) => holds(root, target));
}

/**
 * The place on `machine` whose roots hold `path` (the deepest root wins), or null. This only decides whether the
 * popup offers to add a place; the server still checks the folder against the place when the session uses it.
 */
export function placeForFolder(places = [], machine, path) {
  const target = comparable(path);
  let best = null;
  let depth = -1;
  for (const place of places ?? []) {
    if (machineOf(place) !== machine) continue;
    for (const root of place.roots ?? []) {
      const { length } = comparable(root);
      if (holds(root, target) && length > depth) {
        best = place;
        depth = length;
      }
    }
  }
  return best;
}

/**
 * The name of the place to use a repository's folder in when it was not opened itself: `own` (where its worktrees
 * are) wins a tie. Null when no place on that machine holds it.
 */
export function placeHolding(places, own, path) {
  const first = places.find(({ name }) => name === own);
  return placeForFolder([first, ...places.filter((place) => place !== first)], machineOf(first), path)?.name ?? null;
}

/**
 * A place name for a folder: its last segment as a slug the server accepts (letters, digits, "-", "_", "."), made
 * unique among `taken` with "-2", "-3", …
 */
export function placeNameFor(path, taken = []) {
  const last = folderChipLabel(String(path ?? "").trim()).replace(/[:\\/]+$/, "");
  const slug = last.normalize("NFKD").replace(/[̀-ͯ]/g, "").toLowerCase()
    .replace(/[^a-z0-9._-]+/g, "-").replace(/\.{2,}/g, ".").replace(/^[-.]+|[-.]+$/g, "") || "folder";
  const names = new Set(taken);
  if (!names.has(slug)) return slug;
  for (let n = 2; ; n += 1) if (!names.has(`${slug}-${n}`)) return `${slug}-${n}`;
}

/**
 * The muted line beside a recent folder: where it sits under its place's root ("src/app", or the place's name for the
 * root itself), else the path shortened.
 */
export function folderDetail(place, path) {
  const target = comparable(path);
  const roots = (place?.roots?.length ? place.roots : [place?.cwd]).filter(Boolean)
    .map((root) => ({ root, base: comparable(root) }))
    .sort((a, b) => b.base.length - a.base.length);
  for (const { base } of roots) {
    if (target === base) return place.name;
    const prefix = base === "/" ? "/" : `${base}/`;
    if (target.startsWith(prefix)) {
      // The tail as written, without the parts the root already says.
      const written = String(path).trim().replace(/\\/g, "/").replace(/\/+$/, "");
      return written.slice(written.length - (target.length - prefix.length));
    }
  }
  return shortenPath(String(path ?? ""), 32);
}

/** The path of a new folder named `name` inside `current`, keeping the separator style of `current`. */
export function newFolderPath(current, name) {
  const separator = /\\/.test(current) ? "\\" : "/";
  return /[/\\]$/.test(current) ? current + name : current + separator + name;
}

/**
 * Create a folder in `current` and choose it for the chat at once. `create(path)` resolves to the created path; a
 * refusal from it, or from `choose`, rejects so the caller can keep its field open with the reason.
 * @returns {Promise<string|null>} the chosen path, or null when the name is empty
 */
export async function createAndChooseFolder({ current, name, create, choose }) {
  const trimmed = String(name ?? "").trim();
  if (!trimmed) return null;
  const { path } = await create(newFolderPath(current, trimmed));
  await choose(path);
  return path;
}
