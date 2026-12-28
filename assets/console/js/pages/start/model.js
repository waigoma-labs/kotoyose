// The first-run guide's decisions (pure): what is missing, and what to save for a tool or a folder.
import { canonicalProviderId } from "../../components/provider-names.js";

const SKIPPED_KEY = "kotoyose.start.skipped";
const NEXT_KEY = "kotoyose.start.next";
const GOING_KEY = "kotoyose.start.going";
const DRIVERS = { claude: "claude", codex: "codex" };
/** The place the guide makes: this machine, not isolated. */
export const HOST_PLACE = "host";

const ORDER = ["claude", "codex", "cursor", "antigravity", "grok"];
const usable = (conn) => conn?.state?.auth === "ok" || conn?.state?.auth === "expiring";

/** True on a Host nobody has set up yet: nothing to run a chat with. */
export const isFresh = (config) => Boolean(config?.connections) && !Object.keys(config.connections).length;

/** True when nothing was ever set up here: the first connection makes a place, so there are no conversations either. */
export const isUntouched = (config) => isFresh(config) && !Object.keys(config.places ?? {}).length;

/** Where a Host with nothing to run a chat on starts instead of the page asked for; `null` to stay. The guide goes on
 * until its last step, unless it was skipped or a folder was chosen. */
export const guideHash = (config, storage = globalThis.localStorage) => {
  if (guideSkipped(storage)) return null;
  const unfinished = guideGoing(storage) && !Object.values(config?.places ?? {}).some((place) => place?.cwd);
  return isFresh(config) || unfinished ? "#/start" : null;
};

/** The guide was opened on a new Host and neither finished nor skipped, in this browser. */
export function guideGoing(storage = globalThis.localStorage) {
  try { return storage?.getItem(GOING_KEY) === "1"; } catch { return false; }
}

export function setGuideGoing(going, storage = globalThis.localStorage) {
  try { storage?.setItem(GOING_KEY, going ? "1" : "0"); } catch { /* Only the way back to the guide is lost. */ }
}

export function guideSkipped(storage = globalThis.localStorage) {
  try { return storage?.getItem(SKIPPED_KEY) === "1"; } catch { return false; }
}

export function skipGuide(storage = globalThis.localStorage) {
  setGuideGoing(false, storage);
  try { storage?.setItem(SKIPPED_KEY, "1"); } catch { /* It is offered again next time. */ }
}

/** "What's next" shows on the Dashboard of the browser that went through the guide, until it is dismissed. */
export function nextStepsWanted(storage = globalThis.localStorage) {
  try { return storage?.getItem(NEXT_KEY) === "show"; } catch { return false; }
}

export function setNextSteps(value, storage = globalThis.localStorage) {
  try {
    if (value === "dismissed" || storage?.getItem(NEXT_KEY) === null) storage?.setItem(NEXT_KEY, value);
  } catch { /* Only a hint is lost. */ }
}

/** The step to look at now: the first one that is not done. */
export const currentStep = (done) => done.findIndex((value) => !value);

/** One row per tool: installed ones first, each with the connection on this machine that uses it. */
export function toolRows(tools, connections) {
  const found = Object.entries(tools ?? {}).sort(([a], [b]) => ORDER.indexOf(a) - ORDER.indexOf(b));
  return found.map(([provider, { installed, install, installing, install_error: installError }]) => {
    const own = (connections ?? []).filter((conn) =>
      canonicalProviderId(conn.provider) === provider && conn.on === "local" && conn.kind === "subscription");
    const connection = own.find(usable) ?? own[0] ?? null;
    return {
      provider, installed: Boolean(installed), install: install ?? null, installing: Boolean(installing) && !installed,
      installError: installed ? null : installError ?? null, connection, ready: usable(connection),
    };
  }).sort((a, b) => Number(b.installed || Boolean(b.connection)) - Number(a.installed || Boolean(a.connection)));
}

/** The model the first chat opens with: the first one that runs on a connection known to work. */
export function firstModel(catalog, connections) {
  const working = new Set((connections ?? []).filter(usable).map(({ id }) => id));
  return (catalog?.models ?? []).find((model) =>
    working.has(model.places?.[HOST_PLACE]?.connection))?.model_ref ?? null;
}

/** The connection for a tool with the login its CLI already has on this machine. */
export function connectionFor(provider, taken = []) {
  let name = `${provider}-sub`;
  for (let n = 2; taken.includes(name); n += 1) name = `${provider}-sub-${n}`;
  return {
    name,
    body: {
      driver: DRIVERS[provider] ?? "acp", provider, on: "local",
      // Without a directory Claude is run with a token of its own instead of the CLI's login.
      auth: { kind: "subscription", config_dir: provider === "claude" ? "~/.claude" : null, home: null },
      data_policy: "no_training", show_quota: true,
    },
  };
}

/** The host place that starts in `folder` and allows it, keeping what is already allowed; `null` only makes the place. */
export function placeFor(existing, folder) {
  const roots = existing?.roots ?? [];
  return {
    on: "host", isolation: existing?.isolation ?? "local",
    cwd: folder ?? existing?.cwd ?? null,
    roots: folder && !roots.includes(folder) ? [...roots, folder] : roots,
    description: existing?.description ?? null,
  };
}
