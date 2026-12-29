// Get started: from an empty Host to the first chat. Pick the installed AI tools, a folder and notifications; what is
// chosen here is saved as ordinary connections and places, so the other pages show and change the same things.

import { api } from "../../core/api.js";
import { writeClipboard } from "../../core/clipboard.js";
import { connectionPoller } from "../../core/connection-poll.js";
import { el } from "../../core/dom.js";
import { newFolderPath } from "../../core/folder-path.js";
import { t } from "../../core/i18n.js";
import { statusChip } from "../../components/badge.js";
import { textInput } from "../../components/form.js";
import { narrowPage, pageHeader } from "../../components/page.js";
import { pathPicker } from "../../components/path-picker.js";
import { connectionAuthBadge, connectionHash } from "../../components/provider-connections.js";
import { providerName } from "../../components/provider-names.js";
import { errorLine, errorState, loadingState } from "../../components/states.js";
import { preferredModel, savePreferredModel } from "../chat/helpers.js";
import { pushSettingsSection } from "../chat/push-settings.js";
import { NEW_CONNECTION } from "../providers/helpers.js";
import { connectionLogin } from "../providers/login-ui.js";
import { HOST_PLACE, connectionFor, currentStep, firstModel, isFresh, placeFor, setGuideGoing, setNextSteps, skipGuide, toolRows } from "./model.js";

const INSTALL_POLL_MS = 2000;

/** One step; `setDone` turns its number into a check mark. Without a number it is optional. */
function step(number, title, help, body) {
  const mark = el("span", { class: "start-mark", "aria-hidden": "true" }, number ? String(number) : "+");
  const state = el("span", { class: "sr-only" });
  const node = el("li", { class: "card start-step" },
    mark,
    el("div", { class: "start-step-main" },
      el("h2", { class: "start-step-title" }, title, state),
      el("p", { class: "hint" }, help),
      body));
  return {
    node,
    isDone: () => node.classList.contains("is-done"),
    setDone(done) {
      node.classList.toggle("is-done", done);
      mark.textContent = done ? "✓" : String(number);
      state.textContent = done ? t(" (done)") : "";
    },
  };
}

/** The command that Install runs, for those who would rather run it in a terminal. */
function installHelp(product, command) {
  const status = el("span", { class: "hint", role: "status" });
  const copy = el("button", { class: "btn btn-sm", type: "button", "aria-label": t`Copy the install command of ${product}`, onclick: async () => {
    status.textContent = await writeClipboard(command) ? t("Copied") : t("Could not copy. Select the command instead.");
  } }, t("Copy"));
  return el("details", { class: "raw-details" },
    el("summary", {}, t("Install command")),
    el("div", { class: "start-install" }, el("code", { class: "mono small" }, command), copy, status));
}

function toolsStep(ctx) {
  const list = el("div", { class: "start-tools" });
  const missing = el("div", { class: "start-tools" });
  const missingLabel = el("summary", {});
  const others = el("details", { class: "raw-details start-others" }, missingLabel,
    el("p", { class: "hint" }, t("Install runs the vendor's official installer on the machine where Kotoyose runs.")), missing);
  const again = el("button", { class: "btn btn-sm", type: "button", onclick: async () => {
    again.disabled = true;
    error.textContent = "";
    try {
      await look();
    } catch (failure) {
      error.textContent = failure.message;
    } finally {
      again.disabled = false;
    }
  } }, t("Check again"));
  const error = errorLine();
  const logins = new Map();
  /** Tools being signed in for the first time; the Host saves the connection once that works. */
  const drafts = new Map();
  let timer = null;
  let stopped = false;

  /** Look at this machine again, and keep looking while something is being installed. */
  async function look() {
    const { tools } = await api.setup();
    if (stopped) return;
    ctx.tools = tools;
    await ctx.reload();
    watchInstalls();
  }

  function watchInstalls() {
    clearTimeout(timer);
    if (stopped || !Object.values(ctx.tools).some((tool) => tool.installing)) return;
    timer = setTimeout(() => look().catch((failure) => {
      error.textContent = failure.message;
      watchInstalls();
    }), INSTALL_POLL_MS);
    timer?.unref?.();
  }

  async function install(provider, button) {
    button.disabled = true;
    error.textContent = "";
    try {
      await api.installTool(provider);
      await look();
    } catch (failure) {
      error.textContent = failure.message;
      button.disabled = false;
    }
  }

  const view = step(1, t("Choose your AI tools"),
    t("Kotoyose runs the AI command line tools of this machine, with the subscriptions you already have."), [
      list, others, error,
      el("div", { class: "start-tools-foot" },
        el("p", { class: "hint" }, t("No subscription? "),
          el("a", { href: connectionHash(NEW_CONNECTION, "openai_compat") }, t("Use an API key or a local model")), t(".")), again),
    ]);
  let shown = "";

  function use(provider) {
    error.textContent = "";
    drafts.get(provider)?.login.teardown();
    const { name, body } = connectionFor(provider, ctx.connections.map(({ id }) => id));
    const draft = { active: false, attempt: (drafts.get(provider)?.attempt ?? 0) + 1 };
    draft.login = connectionLogin({ id: name, kind: "subscription", ...body }, async () => {
      try {
        setNextSteps("show");
        await ctx.savePlace(null);
        await ctx.reload();
      } catch (failure) {
        error.textContent = failure.message;
      }
    }, {
      draft: body,
      onActive(active) {
        draft.active = active;
        ctx.redraw();
      },
    });
    drafts.set(provider, draft);
    ctx.redraw();
    return draft.login.begin();
  }

  function row({ provider, installed, install: command, installing, installError, connection, ready }) {
    const { product, vendor } = providerName(provider);
    const checking = connection?.state?.checking === true;
    const draft = connection ? null : drafts.get(provider);
    if (connection) {
      drafts.get(provider)?.login.teardown();
      drafts.delete(provider);
    }
    let login = draft?.login ?? null;
    if (connection && !ready && !checking) {
      // The same sign-in panel stays through redraws: it may be waiting for a code.
      login = logins.get(connection.id) ?? connectionLogin(connection, ctx.reload);
      logins.set(connection.id, login);
      login.update(connection);
    } else if (connection) {
      logins.get(connection.id)?.teardown();
      logins.delete(connection.id);
    }
    const useButton = el("button", { class: "btn btn-sm btn-primary", type: "button", disabled: draft?.active, "aria-label": t`Use ${product}` }, t("Use"));
    useButton.addEventListener("click", () => use(provider));
    const installButton = el("button", { class: "btn btn-sm", type: "button", "aria-label": t`Install ${product}` }, t("Install"));
    installButton.addEventListener("click", () => install(provider, installButton));
    return el("div", { class: "start-tool", "data-focus-key": provider },
      el("div", { class: "start-tool-head" },
        el("span", { class: "start-tool-name" }, product, vendor ? el("span", { class: "small muted" }, ` ${vendor}`) : null),
        connection ? statusChip(ready ? { tone: "positive", label: t("Ready") } : connectionAuthBadge(connection))
          : installed ? useButton
            : installing ? statusChip({ tone: "ring-positive", label: t("Installing…") })
              : el("span", { class: "start-tool-side" }, el("span", { class: "small muted" }, t("Not installed")), command ? installButton : null)),
      installError ? [el("p", { class: "error small", role: "alert" }, t`${product} was not installed.`),
        el("pre", { class: "mono small start-output" }, installError)] : null,
      !connection && !installed && !installing && command ? installHelp(product, command) : null,
      login?.node);
  }

  return {
    ...view,
    draw() {
      const rows = toolRows(ctx.tools, ctx.connections);
      const signature = JSON.stringify(rows.map(({ provider, installed, installing, installError, connection, ready }) =>
        [provider, installed, installing, installError, connection?.id, connection?.state?.auth, connection?.state?.checking, ready,
          connection ? null : [drafts.get(provider)?.attempt, drafts.get(provider)?.active]]));
      view.setDone(ctx.canChat());
      if (signature === shown) return;
      shown = signature;
      const found = rows.filter(({ installed, connection }) => installed || connection);
      const absent = rows.filter((item) => !found.includes(item));
      list.replaceChildren(...found.map(row));
      list.hidden = !found.length;
      missing.replaceChildren(...absent.map(row));
      others.hidden = !absent.length;
      missingLabel.textContent = found.length ? t`Not installed (${absent.length})` : t("No AI tool was found on this machine. Install one of these");
      if (!found.length || absent.some((item) => item.installing || item.installError)) others.open = true;
    },
    watchInstalls,
    teardown: () => {
      stopped = true;
      clearTimeout(timer);
      for (const login of logins.values()) login.teardown();
      for (const { login } of drafts.values()) login.teardown();
    },
  };
}

function folderStep(ctx) {
  const input = textInput(ctx.places[HOST_PLACE]?.cwd ?? "", {
    required: true, placeholder: newFolderPath(ctx.home ?? "/home/me", "projects"), "aria-label": t("Folder"),
  });
  const save = el("button", { class: "btn btn-primary", type: "submit" }, t("Save"));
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
      ctx.redraw();
    } catch (error) {
      status.textContent = error.message;
    } finally {
      save.disabled = false;
    }
  } }, pathPicker(input, { directories: true }), save);
  const view = step(2, t("Choose a folder to work in"),
    t("Agents start here and may read and change what is inside. You can add more folders later under Places."), [form, status]);
  view.setDone(Boolean(ctx.places[HOST_PLACE]?.cwd));
  return view;
}

export async function renderStart(main, { config, isCurrent = () => true }) {
  const body = el("ol", { class: "start-steps" });
  const wait = loadingState();
  const page = narrowPage();
  main.append(page);
  page.append(
    pageHeader({
      title: t("Get started"),
      subtitle: t("A few choices, then your first chat. Everything here can be changed later."),
      actions: el("a", { class: "btn", href: "#/dashboard", onclick: () => skipGuide() }, t("Skip")),
    }), wait);

  const ctx = { tools: {}, home: null, connections: [], places: { ...config.places } };
  try {
    const [setup, listed] = await Promise.all([api.setup(), api.connections({ cached: true })]);
    Object.assign(ctx, { tools: setup.tools, home: setup.home, connections: listed.connections ?? [] });
  } catch (error) {
    if (isCurrent()) wait.replaceWith(errorState(t`Could not look at this machine: ${error.message}`));
    return undefined;
  }
  if (!isCurrent() || !main.isConnected) return undefined;
  if (isFresh(config)) setGuideGoing(true);

  ctx.canChat = () => toolRows(ctx.tools, ctx.connections).some((row) => row.ready)
    || ctx.connections.some((conn) => conn.kind !== "subscription");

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
    if (ctx.canChat()) setGuideGoing(false);
    setNextSteps("show");
    await suggestModel().catch(() => {});
    location.hash = "#/chat";
  } }, t("Start a chat"));
  const chatHint = el("p", { class: "hint", role: "status" });
  const tools = toolsStep(ctx);
  const push = pushSettingsSection();
  const numbered = [
    tools, folderStep(ctx),
    step(3, t("Start your first chat"), t("Ask for something in your folder. The model can be changed under the message box."),
      el("div", { class: "start-chat" }, chat, chatHint)),
  ];
  const optional = push && step(null, t("Get notified on this device"),
    t("Optional, and can wait. Open Kotoyose on your phone and turn this on there too: approvals and replies reach you when you are away."), push);

  const draw = () => {
    tools.draw();
    const ready = ctx.canChat();
    chatHint.textContent = ready ? "" : t("Choose a tool and log in first.");
    chat.classList.toggle("is-waiting", !ready);
    // One step stands out at a time, so the eye goes to what is left.
    const current = currentStep(numbered.map((item) => item.isDone()));
    numbered.forEach(({ node }, index) => {
      node.classList.toggle("is-current", index === current);
      if (index === current) node.setAttribute("aria-current", "step");
      else node.removeAttribute("aria-current");
    });
  };
  ctx.redraw = draw;
  const poller = connectionPoller(main, {
    apply(response) {
      ctx.connections = response?.connections ?? [];
      draw();
    },
  });
  ctx.reload = async () => poller.update(await api.connections({ cached: true }));

  wait.replaceWith(body);
  body.append(...[...numbered, optional].filter(Boolean).map(({ node }) => node));
  draw();
  tools.watchInstalls();
  poller.watch(ctx.connections);
  return () => {
    poller.teardown();
    tools.teardown();
  };
}
