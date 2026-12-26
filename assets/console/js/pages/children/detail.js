// Children: the detail shown in the side peek (status, platform, providers, workspace policy, actions).

import { el } from "../../core/dom.js";
import { confirmButton } from "../../components/confirm.js";
import { formSection } from "../../components/form.js";
import { workspacePolicyFields, workspaceWarnings } from "../../components/child-workspace.js";
import { appUpdate } from "./app-update-model.js";
import { autoConnections, autoPlaceName, dismissedItems, noteLabel, showsRemovedList, visibleNotes } from "./auto-model.js";

export const childState = (child) => child.state || child.child_state;

export function childPlatform(child) {
  return child.info?.platform || "";
}

export function mcpNames(child) {
  return (child.mcp || []).map((item) => (typeof item === "string" ? item : item.name || "")).filter(Boolean);
}

function providerNames(child) {
  return (child.info?.providers || []).map((provider) =>
    typeof provider === "string" ? provider : provider.name || provider.id || provider.provider || "Unknown");
}

function section(title, ...content) {
  return formSection({ title, fields: content });
}

function kv(rows) {
  return el("dl", { class: "kv" }, rows.filter(([, value]) => value).flatMap(([label, value]) =>
    [el("dt", {}, label), el("dd", {}, value)]));
}

function chips(values) {
  return el("div", { class: "chips" }, values.map((value) => el("span", { class: "chip" }, value)));
}

function actions(child, { api, back }) {
  const revoked = child.revoked === true;
  const status = el("p", { class: "error", role: "alert" });
  const note = el("p", { class: "hint", role: "status" });
  const controls = [];
  if (!revoked) {
    const push = el("button", { class: "btn", type: "button", disabled: !child.connected }, "Push declarations");
    push.addEventListener("click", async (event) => {
      const button = event?.currentTarget || push;
      button.disabled = true;
      status.textContent = "";
      note.textContent = "";
      try {
        await api.pushChildDeclarations(child.name);
        note.textContent = "Declarations sent.";
      } catch (error) {
        status.textContent = error.message;
      } finally {
        button.disabled = !child.connected;
      }
    });
    controls.push(push);
  }
  controls.push(confirmButton({
    label: revoked ? "Delete" : "Revoke",
    confirmLabel: revoked ? "Confirm delete" : "Confirm revoke",
    status,
    onConfirm: () => api.deleteChild(child.name, revoked ? { purge: true } : {}),
    after: back,
  }));
  return section("Actions",
    el("p", { class: "hint" }, revoked
      ? "Revoked. Delete removes the record and frees the name."
      : "Revoke disconnects this child and invalidates its credentials; it must be enrolled again."),
    el("div", { class: "form-actions" }, note, controls), status);
}

const AUTO_OFF = "Automatic setup is off. Turn it on in Settings › General › Set up new machines automatically.";

/**
 * "Auto setup": the connections and place the host created for this child, the notes worth reading, and (while
 * automatic setup is on) what was removed by hand, with Recreate. `auto` is the record from the admin API.
 */
function autoSection(child, auto, { api }) {
  const removedShown = showsRemovedList(auto, { revoked: child.revoked === true });
  const status = el("p", { class: "error", role: "alert" });
  const note = el("p", { class: "hint", role: "status" });
  const connections = autoConnections(auto);
  const place = autoPlaceName(auto);
  let node;
  const parts = [
    auto?.enabled ? null : el("p", { class: "hint" }, AUTO_OFF),
    el("p", { class: "small muted" }, "Connections"),
    connections.length
      ? el("ul", { class: "small" }, connections.map((item) => el("li", {}, el("code", {}, item.name), " · ", item.provider)))
      : el("p", { class: "hint" }, "No connections created automatically"),
    el("p", { class: "small muted" }, "Place"),
    place ? el("p", { class: "small" }, el("code", {}, place)) : el("p", { class: "hint" }, "No place created automatically"),
  ];
  if (removedShown) {
    const { providers, place: placeDismissed } = dismissedItems(auto);
    const recreate = el("button", { class: "btn", type: "button" }, "Recreate");
    recreate.addEventListener("click", async () => {
      recreate.disabled = true;
      status.textContent = "";
      note.textContent = "";
      try {
        const result = await api.recreateChildAuto(child.name);
        const fresh = autoSection(child, result.auto, { api });
        node.replaceWith(fresh);
        fresh.setNote("Recreated.");
      } catch (error) {
        // A 409 means automatic setup is off here: a revoked child has no Recreate button.
        status.textContent = error.status === 409 ? AUTO_OFF : error.message;
        recreate.disabled = false;
      }
    });
    parts.push(
      el("p", { class: "small muted" }, "Removed by hand (not recreated)"),
      chips([...providers, ...(placeDismissed ? ["place"] : [])]),
      el("div", { class: "form-actions" }, recreate));
  }
  const notes = visibleNotes(auto, { hideDismissed: removedShown });
  if (notes.length) {
    parts.push(
      el("p", { class: "small muted" }, "Notes"),
      el("ul", { class: "small" }, notes.map((item) =>
        el("li", {}, el("span", { class: "chip" }, noteLabel(item.kind)), " ", item.message))));
  }
  parts.push(note, status);
  node = section("Auto setup", ...parts);
  node.setNote = (text) => { note.textContent = text; };
  return node;
}

export function childPeekBody(child, context) {
  const info = child.info;
  const localLlms = Object.entries(child.local_llm || {});
  const providers = providerNames(child);
  const mcp = mcpNames(child);
  return el("div", { class: "page-stack" },
    section("Status", kv([
      ["Version", child.version || "no hello"],
      ["Build", child.build_id],
      ["App update", appUpdate(child).action ? `v${child.update.target} available` : appUpdate(child).chip?.label],
      ["Last heartbeat", child.last_heartbeat],
    ])),
    section("Platform",
      kv([["Platform", childPlatform(child) || "Not reported"], ["Features", (info?.features || []).join(", ")]]),
      el("p", { class: "small muted" }, "Adapters"),
      (child.adapters || []).length ? chips(child.adapters) : el("p", { class: "hint" }, "No adapters")),
    section("Providers", providers.length ? chips(providers) : el("p", { class: "hint" }, "None reported")),
    autoSection(child, child.auto, context),
    section("Workspace",
      el("dl", { class: "kv" }, workspacePolicyFields(child.workspace_policy)),
      info?.workspace_roots?.length ? kv([["Workspace roots", info.workspace_roots.join(", ")]]) : null,
      workspaceWarnings(child.alias_warnings)),
    mcp.length ? section("MCP", chips(mcp)) : null,
    localLlms.length ? section("Local LLMs", el("ul", { class: "small" }, localLlms.map(([name, models]) =>
      el("li", {}, el("code", {}, name), " · ", models.join(", "))))) : null,
    actions(child, context));
}
