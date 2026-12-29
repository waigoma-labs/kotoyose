// Pages other than Chat are loaded the first time they are opened, so that opening the Console on a slow line does not
// wait for them.

import { el } from "./dom.js";
import { t } from "./i18n.js";
import { forgetProgram } from "./service-worker.js";

const LOADING_AFTER_MS = 300;

/** A page renderer whose module `load()` brings in on first use; `name` is the renderer it exports. */
export function lazyPage(load, name) {
  let page = null;
  return async (main, context) => {
    if (!page) {
      const slow = setTimeout(() => {
        main.replaceChildren(el("p", { class: "loading", role: "status" }, t("Loading…")));
      }, LOADING_AFTER_MS);
      try {
        page = await load();
      } catch {
        if (context.isCurrent?.() === false) return undefined;
        // No connection, or the Host was updated and no longer has the files of this Console.
        main.replaceChildren(el("div", { role: "alert" },
          el("p", { class: "error" }, t("Could not load this page. Check the connection, then reload.")),
          el("button", { type: "button", class: "btn btn-sm", onclick: () => forgetProgram().then(() => location.reload()) }, t("Reload"))));
        return undefined;
      } finally {
        clearTimeout(slow);
      }
      if (context.isCurrent?.() === false) return undefined;
      main.replaceChildren();
    }
    return page[name](main, context);
  };
}

/** On a computer with a good line, bring in the other pages once the first one has settled. */
export function prefetchPages(load) {
  const { connection } = globalThis.navigator ?? {};
  if (!globalThis.requestIdleCallback || connection?.saveData || !globalThis.matchMedia?.("(pointer: fine)").matches) return;
  globalThis.requestIdleCallback(() => { load().catch(() => {}); }, { timeout: 10_000 });
}
