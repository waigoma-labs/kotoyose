// The Agents button in the Console header: opens the side pane on Agents (or closes it) and shows the running count.
// It is a plain control; the page root owns what a click does, so this module needs neither the pane nor the panel.

import { el } from "../../core/dom.js";
import { agentsButtonLabel } from "./agents-model.js";

export function mountAgentsToggle({ onToggle }) {
  const countBadge = el("span", { class: "chat-agents-count mono", hidden: true });
  const node = el("button", {
    type: "button", class: "btn btn-sm chat-agents-toggle", "aria-controls": "chat-side-pane", "aria-expanded": "false",
    "aria-label": "Agents", onclick: () => onToggle(node),
  }, "Agents", countBadge);
  return {
    node,
    /** `badge` is `panelBadge(...)`: the count shows as a badge and, with the approval state, in the accessible name. */
    update(badge) {
      countBadge.textContent = badge.count > 0 ? String(badge.count) : "";
      countBadge.hidden = badge.count <= 0;
      node.className = badge.tone === "attention" ? "btn btn-sm chat-agents-toggle is-attention" : "btn btn-sm chat-agents-toggle";
      node.setAttribute("aria-label", agentsButtonLabel(badge));
    },
    /** Whether the side pane is showing Agents right now. */
    setShowing: (showing) => node.setAttribute("aria-expanded", String(Boolean(showing))),
  };
}
