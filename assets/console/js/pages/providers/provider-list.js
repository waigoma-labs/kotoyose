import { el, preservingFocus } from "../../core/dom.js";
import { counted, t } from "../../core/i18n.js";
import { keepScrollPosition } from "../../core/scroll-memory.js";
import { compactRow } from "../../components/list.js";
import { providerHash } from "../../components/provider-connections.js";
import { emptyState } from "../../components/states.js";
import { groupedProviders, providerStateLabel, providerTone } from "./providers-model.js";

let searchQuery = "";

export function providerList(selected) {
  const list = el("div", { class: "entity-list" });
  const search = el("input", {
    class: "input entity-search", type: "search", value: searchQuery, "aria-label": t("Search Providers"),
    placeholder: t("Search providers…"),
    oninput: () => { searchQuery = search.value; draw(); },
  });
  const node = el("nav", { class: "entity-list-pane", "aria-label": t("Providers list") }, search, list,
    el("a", { class: "btn btn-sm provider-add", href: "#/providers/custom/new" }, t("+ Custom provider")));
  const restoreScroll = keepScrollPosition(node, "list:providers");
  let entries = [];
  let shown;
  let groups = [];
  function draw() {
    const query = searchQuery.trim().toLowerCase();
    const visible = entries.filter((entry) => [entry.product, entry.vendor, ...entry.connections.map((conn) => conn.id)]
      .some((text) => text.toLowerCase().includes(query)));
    const nextGroups = groupedProviders(visible).map(({ key, label, entries: members }) => ({
      key, label,
      rows: members.map((entry) => ({
        id: entry.id, product: entry.product, vendor: entry.vendor,
        count: entry.connections.length, tone: providerTone(entry), state: providerStateLabel(entry),
      })),
    }));
    const signature = JSON.stringify(nextGroups);
    if (shown === signature) return;
    shown = signature;
    groups = nextGroups;
    const sections = groups.map(({ key, label, rows }) => {
      const links = rows.map(({ id, product, vendor, count, tone, state }) => compactRow({
        title: el("span", { class: "provider-title" }, product, vendor && el("span", { class: "provider-vendor" }, vendor)),
        href: providerHash(id), selected: id === selected, dot: { tone, label: state },
        aside: el("span", { "aria-label": counted(count, "connection") }, String(count)),
      }));
      return el("section", { class: `tag-group${key === "other" ? " provider-others" : ""}`, "aria-label": label },
        el("h3", { class: "sub-title group-title" }, label),
        el("div", { class: "rows" }, links));
    });
    preservingFocus(list, () => list.replaceChildren(...(sections.length ? sections : [emptyState(t("No matches."))])));
  }
  return {
    node,
    update(next) { entries = next; draw(); },
    /** Return the list to where it was before the page was drawn again; call once it is on the page. */
    restoreScroll,
    first: () => groups[0]?.rows[0]?.id,
    neighbour(id, direction) {
      const group = groups.find(({ rows }) => rows.some((row) => row.id === id));
      if (!group) return;
      const index = group.rows.findIndex((row) => row.id === id);
      return group.rows[index + direction]?.id;
    },
  };
}
