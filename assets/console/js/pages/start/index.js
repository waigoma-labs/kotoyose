// Get started: from an empty Host to the first chat. Pick the installed AI tools, a folder and notifications; what is
// chosen here is saved as ordinary connections and places, so the other pages show and change the same things.

import { api } from "../../core/api.js";
import { connectionPoller } from "../../core/connection-poll.js";
import { el } from "../../core/dom.js";
import { statusChip } from "../../components/badge.js";
import { textInput } from "../../components/form.js";
import { pageHeader } from "../../components/page.js";
import { pathPicker } from "../../components/path-picker.js";
import { connectionAuthBadge, connectionHash } from "../../components/provider-connections.js";
import { providerName } from "../../components/provider-names.js";
import { errorLine, errorState, loadingState } from "../../components/states.js";
import { preferredModel, savePreferredModel } from "../chat/helpers.js";
import { pushSettingsSection } from "../chat/push-settings.js";
import { NEW_CONNECTION } from "../providers/helpers.js";
import { connectionLogin } from "../providers/login-ui.js";
import { HOST_PLACE, connectionFor, firstModel, placeFor, skipGuide, toolRows } from "./model.js";

/** One numbered step; `setDone` turns its number into a check mark. */
function step(number, title, help, body) {
  const mark = el("span", { class: "start-mark", "aria-hidden": "true" }, String(number));
  const state = el("span", { class: "sr-only" });
  const node = el("li", { class: "card start-step" },
    mark,
    el("div", { class: "start-step-main" },
      el("h2", { class: "start-step-title" }, title, state),
      el("p", { class: "hint" }, help),
      body));
  return {
    node,
    setDone(done) {
      node.classList.toggle("is-done", done);
      mark.textContent = done ? "✓" : String(number);
      state.textContent = done ? " (done)" : "";
    },
  };
}

function toolsStep(ctx) {
  const list = el("div", { class: "start-tools" });
  const error = errorLine();
  const logins = new Map();
  const view = step(1, "Choose your AI tools",
    "Kotoyose runs the AI command line tools of this machine, with the subscriptions you already have.", [
      list, error,
      el("p", { class: "hint" }, "No subscription? ",
        el("a", { href: connectionHash(NEW_CONNECTION, "openai_compat") }, "Use an API key or a local model"), "."),
    ]);
  let shown = "";

  async function use(provider, button) {
    button.disabled = true;
    error.textContent = "";
    try {
      const { name, body } = connectionFor(provider, ctx.connections.map(({ id }) => id));
      await api.putConnection(name, body);
      await ctx.savePlace(null);
      await ctx.reload();
    } catch (failure) {
      error.textContent = failure.message;
      button.disabled = false;
    }
  }

  function row({ provider, installed, connection, ready }) {
    const { product, vendor } = providerName(provider);
    const checking = connection?.state?.checking === true;
    let login = null;
    if (connection && !ready && !checking) {
      // The same sign-in panel stays through redraws: it may be waiting for a code.
      login = logins.get(connection.id) ?? connectionLogin(connection, ctx.reload);
      logins.set(connection.id, login);
      login.update(connection);
    } else if (connection) {
      logins.get(connection.id)?.teardown();
      logins.delete(connection.id);
    }
    const useButton = el("button", { class: "btn btn-sm btn-primary", type: "button", "aria-label": `Use ${product}` }, "Use");
    useButton.addEventListener("click", () => use(provider, useButton));
    return el("div", { class: "start-tool", "data-focus-key": provider },
      el("div", { class: "start-tool-head" },
        el("span", { class: "start-tool-name" }, product, vendor ? el("span", { class: "small muted" }, ` ${vendor}`) : null),
        connection ? statusChip(ready ? { tone: "positive", label: "Ready" } : connectionAuthBadge(connection))
          : installed ? useButton : el("span", { class: "small muted" }, "Not installed")),
      login?.node);
  }

  return {
    ...view,
    draw() {
      const rows = toolRows(ctx.tools, ctx.connections);
      const signature = JSON.stringify(rows.map(({ provider, installed, connection, ready }) =>
        [provider, installed, connection?.id, connection?.state?.auth, connection?.state?.checking, ready]));
      view.setDone(rows.some(({ ready }) => ready));
      if (signature === shown) return;
      shown = signature;
      list.replaceChildren(...rows.map(row));
      if (!rows.some(({ installed, connection }) => installed || connection)) {
        list.prepend(el("p", { class: "hint" },
          "None was found. Install one of these tools on this machine, then reload this page."));
      }
    },
    teardown: () => { for (const login of logins.values()) login.teardown(); },
  };
}

function folderStep(ctx) {
  const input = textInput(ctx.places[HOST_PLACE]?.cwd ?? "", {
    required: true, placeholder: `${ctx.home ?? "/home/me"}/projects`, "aria-label": "Folder",
  });
  const save = el("button", { class: "btn btn-primary", type: "submit" }, "Save");
  const status = errorLine();
  const form = el("form", { class: "start-folder", onsubmit: async (event) => {
    event.preventDefault();
    const folder = input.value.trim();
    if (!folder || save.disabled) return;
    save.disabled = true;
    status.textContent = "";
    try {
      await ctx.savePlace(folder);
      view.setDone(true);
    } catch (error) {
      status.textContent = error.message;
    } finally {
      save.disabled = false;
    }
  } }, pathPicker(input, { directories: true }), save);
  const view = step(2, "Choose a folder to work in",
    "Agents start here and may read and change what is inside. You can add more folders later under Places.", [form, status]);
  view.setDone(Boolean(ctx.places[HOST_PLACE]?.cwd));
  return view;
}

export async function renderStart(main, { config, isCurrent = () => true }) {
  const body = el("ol", { class: "start-steps" });
  const wait = loadingState();
  main.append(
    pageHeader({
      title: "Get started",
      subtitle: "A few choices, then your first chat. Everything here can be changed later.",
      actions: el("a", { class: "btn", href: "#/dashboard", onclick: () => skipGuide() }, "Skip"),
    }), wait);

  const ctx = { tools: {}, home: null, connections: [], places: { ...config.places } };
  try {
    const [setup, listed] = await Promise.all([api.setup(), api.connections({ cached: true })]);
    Object.assign(ctx, { tools: setup.tools, home: setup.home, connections: listed.connections ?? [] });
  } catch (error) {
    if (isCurrent()) wait.replaceWith(errorState(`Could not look at this machine: ${error.message}`));
    return undefined;
  }
  if (!isCurrent() || !main.isConnected) return undefined;

  /** Makes the place a chat runs in; with a folder, chats start there. */
  ctx.savePlace = async (folder) => {
    if (!folder && ctx.places[HOST_PLACE]) return;
    const place = placeFor(ctx.places[HOST_PLACE], folder);
    await api.putPlace(HOST_PLACE, place);
    ctx.places[HOST_PLACE] = place;
  };

  // Without this the first chat would open with a model of a tool that is not logged in yet.
  const suggestModel = async () => {
    if (preferredModel()) return;
    const model = firstModel(await api.componentsCatalog(), ctx.connections);
    if (model) savePreferredModel(model);
  };
  const chat = el("a", { class: "btn btn-primary", href: "#/chat", onclick: async (event) => {
    event.preventDefault();
    await suggestModel().catch(() => {});
    location.hash = "#/chat";
  } }, "Start a chat");
  const chatHint = el("p", { class: "hint", role: "status" });
  const tools = toolsStep(ctx);
  const push = pushSettingsSection();
  const steps = [
    tools, folderStep(ctx),
    push && step(3, "Get notified on this device",
      "Optional. Open Kotoyose on your phone and turn this on there too: approvals and replies reach you when you are away.", push),
    step(push ? 4 : 3, "Start your first chat", "Pick a model under the message box, and ask for something in your folder.",
      el("div", { class: "start-chat" }, chat, chatHint)),
  ].filter(Boolean);

  const draw = () => {
    tools.draw();
    const ready = toolRows(ctx.tools, ctx.connections).some((row) => row.ready)
      || ctx.connections.some((conn) => conn.kind !== "subscription");
    chatHint.textContent = ready ? "" : "Choose a tool and log in first.";
    chat.classList.toggle("is-waiting", !ready);
  };
  const poller = connectionPoller(main, {
    apply(response) {
      ctx.connections = response?.connections ?? [];
      draw();
    },
  });
  ctx.reload = async () => poller.update(await api.connections({ cached: true }));

  wait.replaceWith(body);
  body.append(...steps.map(({ node }) => node));
  draw();
  poller.watch(ctx.connections);
  return () => {
    poller.teardown();
    tools.teardown();
  };
}
