import { api, placementChoices } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { childHomeFolderLoader } from "../../components/place-folder-loader.js";
import { pathPicker } from "../../components/path-picker.js";
import { textInput, validateName, selectInput, setSelectChoices } from "../../components/form.js";
import { createDirtyTracker } from "../../components/peek.js";
import { editorHeader, moreMenu, propertyRows, saveControls } from "../../components/settings-parts.js";
import { errorLine } from "../../components/states.js";
import { CONNECTION_AUTH_LABELS, connectionHash, connectionProviderId } from "../../components/provider-connections.js";
import { NEW_CONNECTION } from "./helpers.js";
import { connectionLogin } from "./login-ui.js";
import { deleteImpact, deleteNote } from "./connection-delete.js";
import { providerName } from "../../components/provider-names.js";
import { keysEditor } from "./keys-editor.js";
import { claudeEnvEditor } from "./claude-env-editor.js";
import {
  claudeEnvFromRows, claudeEnvRows, firstKeyRow, keyRowsFromAuth, presetFields, presetNote as describePreset, presetSecret,
  savedConnection, secretOptions, seedKeyRows, staleReferenceLabel, validateKeyRows,
} from "./keys-model.js";
import { bridgeTargets, parseTools, toolsText } from "./bridge-model.js";
import { canUseArtifacts, claudeEnvBody as readClaudeEnv, connectionBody } from "./connection-body.js";

const CONNECTION_ID_SUFFIX = { subscription: "sub", api_key: "apikey", local_llm: "endpoint", bridge: "bridge" };
const choiceFor = (kind) => ({ value: kind, label: CONNECTION_AUTH_LABELS[kind] });
const AUTH_CHOICES = ["subscription", "api_key", "local_llm"].map(choiceFor);
// Through Kotoyose は Claude Code (claude driver) だけの選択肢。
const authChoices = (driverId) => (driverId === "claude" ? [...AUTH_CHOICES, choiceFor("bridge")] : AUTH_CHOICES);

export function suggestConnectionId(provider, kind, connections) {
  const base = (provider || "connection").trim().toLowerCase().replace(/[^a-z0-9-]+/g, "-") || "connection";
  const method = CONNECTION_ID_SUFFIX[kind];
  const taken = new Set((connections || []).map((item) => (typeof item === "string" ? item : item?.id)));
  const id = `${base}-${method}`;
  if (!taken.has(id)) return id;
  let n = 2;
  while (taken.has(`${id}-${n}`)) n += 1;
  return `${id}-${n}`;
}

// Where a connection runs: this machine (shared or isolated login) or an enrolled Child.
const HOST_PLACEMENTS = [
  { value: "local", label: t("This machine") },
  { value: "isolated", label: t("This machine · isolated login") },
];
const hostMachines = () => placementChoices(HOST_PLACEMENTS);

const machineLabel = (on) => (on.startsWith("child:") ? t`${on.slice("child:".length)} (not enrolled)`
  : HOST_PLACEMENTS.find(({ value }) => value === on)?.label ?? on);

/** Adds the enrolled Children to the machine choices; revoked ones are left out, offline ones stay (marked). */
export async function loadMachineChoices(select, loadChildren = () => api.children()) {
  let children = [];
  try { children = (await loadChildren()).children || []; } catch { return null; /* This machine stays choosable. */ }
  const childChoices = children.filter((child) => !child.revoked).map((child) => ({
    value: `child:${child.name}`, label: child.connected === false ? t`${child.name} · offline` : child.name,
  }));
  const choices = [...hostMachines(), ...childChoices];
  setSelectChoices(select, choices, { staleLabel: machineLabel });
  return choices;
}

export function connectionForm(conn, { secrets, connections, refresh, defaultProvider, backHash, badge, config, loadPresets = () => api.providerPresets() }) {
  const isNew = conn === null;
  const start = conn || {};
  const provider = isNew
    ? (defaultProvider === "openai_compat" ? "openai" : defaultProvider || "claude")
    : (Object.hasOwn(start, "profile") ? start.profile : start.provider) ?? "";
  const driverId = start.driver || ({ claude: "claude", codex: "codex", openai: "openai", openai_compat: "openai" }[provider] || "acp");
  const saved = savedConnection(start, config);
  const auth = isNew ? { kind: driverId === "openai" ? "api_key" : "subscription" } : { ...(start.auth || {}), ...saved.auth };
  const savedKeys = Array.isArray(auth.keys) && auth.keys.length > 0;
  let suggestedId = isNew ? suggestConnectionId(provider, auth.kind, connections) : null;
  const id = textInput(suggestedId ?? start.id, { required: true, disabled: !isNew, "aria-label": t("Connection ID") });
  const driver = selectInput(driverId, ["claude", "codex", "acp", "openai"], { "aria-label": t("Driver") });
  const profile = textInput(provider, { "aria-label": t("Provider declaration") });
  const hostChoices = hostMachines();
  const placement = selectInput(start.on || "local", hostChoices, { required: true, "aria-label": t("Machine") },
    { staleLabel: machineLabel });
  // bridge の接続は Child に置けない (Host 側で変換するため)。
  let machineChoices = hostChoices;
  let shownMachines = null;
  const syncMachines = () => {
    // Child に置いた接続を bridge にしたら、この Host に戻す (古い選択肢も残さない)。
    if (kind.value === "bridge" && placement.value.startsWith("child:")) {
      placement.value = "local";
      shownMachines = null;
    }
    const choices = kind.value === "bridge" ? hostChoices : machineChoices;
    if (choices === shownMachines) return;
    shownMachines = choices;
    setSelectChoices(placement, choices, { staleLabel: machineLabel });
  };
  const kind = selectInput(auth.kind, authChoices(driverId), { "aria-label": t("Authentication") });
  loadMachineChoices(placement).then((choices) => {
    if (choices) machineChoices = choices;
    shownMachines = null;
    syncMachines();
  });
  const configDir = textInput(auth.config_dir || "");
  const home = textInput(auth.home || "");
  const savedReference = auth.secret || "";
  const defaultSecret = isNew ? secrets.find(({ set }) => set === true)?.name : null;
  const secret = selectInput(defaultSecret || savedReference, [
    ...secretOptions(secrets, [savedReference]), { value: "", label: t("Environment variable…") },
  ], { "aria-label": t("Secret name") }, { staleLabel: staleReferenceLabel });
  const env = textInput(auth.env || "", { placeholder: "API_KEY_ENV_NAME", "aria-label": t("Environment variable") });
  // 複数キー: 1 本の Secret の接続からも切り替えられる。
  const keyMode = selectInput(savedKeys ? "multiple" : "single",
    [{ value: "single", label: t("Single key") }, { value: "multiple", label: t("Several keys") }], { "aria-label": t("Key mode") });
  const keys = keysEditor({ rows: savedKeys ? keyRowsFromAuth(auth) : [], secrets });
  let allowlist = [];
  const claudeEnv = claudeEnvEditor({ rows: claudeEnvRows(saved.claudeEnv), allowlist });
  const preset = selectInput("", [{ value: "", label: t("Custom") }], { "aria-label": t("Preset") });
  const presetNote = el("span", { class: "preset-note" });
  const targets = bridgeTargets(connections);
  const bridgeConnection = selectInput(auth.connection || targets[0] || "",
    targets.map((name) => ({ value: name, label: name })), { "aria-label": t("OpenAI-compatible connection") });
  const bridgeTools = textInput(toolsText(auth.tools), { placeholder: t("Claude Code defaults"), "aria-label": t("Claude Code tools") });
  const baseUrl = textInput(auth.base_url || "", { placeholder: "https://api.example.com/v1", "aria-label": t("Base URL") });
  const dataPolicy = selectInput(start.data_policy === "trains" ? "training_allowed" : start.data_policy || "no_training", ["no_training", "training_allowed", "unknown"], { "aria-label": t("Data policy") });
  const showQuota = el("input", { type: "checkbox", checked: start.show_quota !== false, "aria-label": t("Show quota on Dashboard") });
  const artifacts = el("input", { type: "checkbox", checked: start.artifacts === true, "aria-label": t("Allow Claude artifacts and /design") });
  const artifactsControl = el("label", { class: "check" }, artifacts, t("Allow Claude artifacts and /design"));
  const pathFields = [[t("Config directory"), configDir], [t("Home directory"), home]].map(([label, input]) => {
    input.setAttribute("aria-label", label);
    return { label, input, control: el("div") };
  });
  let pickerMachine;
  const syncPathPickers = () => {
    const machine = placement.value;
    if (machine === pickerMachine) return;
    pickerMachine = machine;
    const options = { directories: true };
    if (machine.startsWith("child:")) {
      const name = machine.slice("child:".length);
      Object.assign(options, {
        loader: childHomeFolderLoader(name),
        title: t`Folders on ${name}`,
        browseWhere: t`folders on ${name}`,
        recover: { label: t("Go to home folder"), path: "" },
        initialPath: "",
      });
    }
    for (const { input, control } of pathFields) {
      control.replaceChildren(pathPicker(input, options));
    }
  };
  placement.addEventListener("change", syncPathPickers);
  syncPathPickers();
  const presetRow = { label: t("Preset"), control: preset, hint: presetNote };
  const sections = [
    ...(isNew ? [{ title: t("Preset"), rows: [presetRow] }] : []),
    { title: t("Connection"), rows: [
      ...(isNew ? [{ label: t("Connection ID"), control: id }] : []),
      { label: t("Driver"), control: driver },
      { label: t("Provider declaration"), control: profile },
      { label: t("Machine"), control: placement },
    ] },
    { title: t("Authentication"), rows: [
      { label: t("Authentication"), control: kind },
      ...pathFields,
      { label: t("Keys"), control: keyMode },
      { label: t("Secret name"), control: secret, hint: el("a", { href: "#/settings/secrets" }, t("Manage Secrets")) },
      { label: t("Environment variable"), control: env },
      { label: t("Key list"), control: keys.node },
      { label: t("Base URL"), control: baseUrl },
      { label: t("OpenAI-compatible connection"), control: bridgeConnection,
        hint: targets.length ? t("Claude Code talks to this connection through the Host.") : t("Add an OpenAI-compatible connection with a key or an endpoint first.") },
      { label: t("Claude Code tools"), control: bridgeTools, hint: t("Comma separated. Empty uses the Claude Code defaults.") },
    ] },
    { title: t("Claude Code environment"), rows: [{ label: t("Claude Code environment"), control: claudeEnv.node }] },
    { title: t("Options"), rows: [
      { label: t("Data policy"), control: dataPolicy },
      { label: t("Dashboard"), control: el("label", { class: "check" }, showQuota, t("Show quota on Dashboard")) },
      { label: t("Artifacts"), control: artifactsControl,
        hint: t("Claude can read your claude.ai artifacts and publish pages and designs to your account. New ones are private until you share them.") },
    ] },
  ].map(({ title, rows: items }) => {
    const grid = propertyRows(items);
    const heading = el("h3", { class: "form-section-title" }, title);
    return { grid, node: el("section", { class: "form-section" }, heading, grid), controls: items.map((item) => item.control) };
  });
  const rows = el("div", { class: "form-sections" }, sections.map((section) => section.node));
  rows.setRowHidden = (control, hidden) => {
    const section = sections.find((item) => item.controls.includes(control));
    if (!section) return; // 既存接続には Preset 行がない。
    section.grid.setRowHidden(control, hidden);
    // 行がすべて隠れたセクションは見出しごと隠し、先頭の可視セクションだけ区切り線を外す。
    for (const item of sections) {
      item.node.hidden = ![...item.grid.querySelectorAll(".prop-value")].some((cell) => !cell.hidden);
    }
    sections.filter((item) => !item.node.hidden).forEach((item, index) => item.node.classList.toggle("is-first", index === 0));
  };
  let presetCount = 0;
  let authDriver = driver.value;
  const sync = () => {
    // Claude Code 以外へ切り替えたら、bridge は選べない。
    if (driver.value !== "claude" && kind.value === "bridge") kind.value = "subscription";
    if (driver.value !== authDriver) {
      authDriver = driver.value;
      setSelectChoices(kind, authChoices(authDriver));
    }
    pathFields.forEach(({ control }) => rows.setRowHidden(control, kind.value !== "subscription"));
    const apiKey = kind.value === "api_key";
    const several = apiKey && keyMode.value === "multiple";
    rows.setRowHidden(preset, !isNew || presetCount === 0);
    rows.setRowHidden(keyMode, !apiKey);
    rows.setRowHidden(secret, !apiKey || several);
    rows.setRowHidden(env, !apiKey || several || Boolean(secret.value));
    rows.setRowHidden(keys.node, !several);
    const bridge = kind.value === "bridge";
    rows.setRowHidden(claudeEnv.node, !((apiKey || bridge) && driver.value === "claude"));
    rows.setRowHidden(artifactsControl, !canUseArtifacts({ driver: driver.value, kind: kind.value, on: placement.value }));
    rows.setRowHidden(baseUrl, kind.value === "subscription" || bridge);
    rows.setRowHidden(bridgeConnection, !bridge);
    rows.setRowHidden(bridgeTools, !bridge);
    // provider と data policy は変換先から引き継ぐので聞かない。
    rows.setRowHidden(profile, bridge);
    rows.setRowHidden(dataPolicy, bridge);
    syncMachines();
    baseUrl.required = kind.value === "local_llm";
  };
  // 自動入力は名前に追従させ、利用者が消去・編集した値は尊重する。
  let suggestedDir = "";
  let configDirEdited = Boolean(configDir.value);
  const syncConfigDir = () => {
    if (!isNew || configDirEdited || configDir.value !== suggestedDir) return;
    const name = id.value.trim();
    const eligible = !home.value.trim() && ["claude", "codex", "acp"].includes(driver.value)
      && kind.value === "subscription" && placement.value.trim() === "isolated";
    suggestedDir = eligible && name ? `~/.local/share/kotoyose/auth/${name}` : "";
    configDir.value = suggestedDir;
  };
  secret.addEventListener("change", sync);
  // 複数 → 1 本へ畳む前の行。戻したときに 2 本目以降を復元する。
  let lastKeyRows = [];
  driver.addEventListener("change", sync);
  placement.addEventListener("change", sync);
  keyMode.addEventListener("change", () => {
    if (keyMode.value === "multiple") {
      keys.setRows(seedKeyRows(secret.value, env.value, lastKeyRows));
    } else {
      lastKeyRows = keys.read();
      const first = firstKeyRow(lastKeyRows);
      setSingleSecret(first.secret);
      env.value = first.env;
    }
    sync();
  });
  // 保存済みの参照や選択肢にない値でも、選べるように足してから入れる。
  function setSingleSecret(reference) {
    if (reference && ![...secret.options].some((option) => option.value === reference)) {
      secret.prepend(el("option", { value: reference }, staleReferenceLabel(reference)));
    }
    secret.value = reference;
  }
  // プリセットを選ぶと駆動・provider・URL・Secret の候補・env が入る。入った後も各欄は編集できる。
  let presets = [];
  const showPreset = (item) => {
    const note = item ? describePreset(item, secrets) : null;
    presetNote.replaceChildren(...(note ? [
      note.text ? el("span", {}, note.text) : null,
      note.suggestedSecret ? el("span", {}, t`Suggested secret: ${note.suggestedSecret}`) : null,
      note.docs ? el("a", { href: note.docs, target: "_blank", rel: "noreferrer noopener" }, t("Docs")) : null,
    ] : []).filter(Boolean));
  };
  preset.addEventListener("change", () => {
    const item = presets.find((candidate) => candidate.id === preset.value);
    showPreset(item);
    if (!item) return;
    const fields = presetFields(item, allowlist);
    kind.value = "api_key";
    driver.value = fields.driver;
    profile.value = fields.provider;
    baseUrl.value = fields.baseUrl;
    const hinted = presetSecret(item, secrets);
    if (hinted && keyMode.value === "single") setSingleSecret(hinted);
    claudeEnv.setRows(claudeEnvRows(fields.env));
    if (isNew && id.value === suggestedId) {
      suggestedId = suggestConnectionId(fields.provider, "api_key", connections);
      id.value = suggestedId;
    }
    sync();
    syncConfigDir();
    id.dispatchEvent(new Event("input", { bubbles: true }));
  });
  loadPresets().then((result) => {
    presets = result.presets || [];
    allowlist = result.claude_env_allowlist || [];
    claudeEnv.setAllowlist(allowlist);
    setSelectChoices(preset, [{ value: "", label: t("Custom") }, ...presets.map((item) => ({ value: item.id, label: item.label }))]);
    presetCount = presets.length;
    sync();
  }).catch(() => { /* プリセットなしでも手入力できる。 */ });
  configDir.addEventListener("input", () => { configDirEdited = true; });
  home.addEventListener("input", syncConfigDir);
  id.addEventListener("input", syncConfigDir);
  driver.addEventListener("change", syncConfigDir);
  placement.addEventListener("input", syncConfigDir);
  placement.addEventListener("change", syncConfigDir);
  kind.addEventListener("change", () => {
    if (isNew && id.value === suggestedId) {
      suggestedId = suggestConnectionId(profile.value.trim() || provider, kind.value, connections);
      id.value = suggestedId;
    }
    sync();
    syncConfigDir();
  });
  sync();
  syncConfigDir();
  const formId = "provider-connection-form";
  const status = errorLine();
  const controls = saveControls({ isNew, form: formId });
  const { button: save, unsaved } = controls;
  // A new connection is checked, or signed in, before it is saved: what that needs is shown here.
  const trial = el("div", { class: "connection-trial" });
  let login = null;
  let savedAuth = auth;
  const fields = () => ({
    driver: driver.value, provider: profile.value, on: placement.value, kind: kind.value,
    configDir: configDir.value, home: home.value, baseUrl: baseUrl.value, dataPolicy: dataPolicy.value,
    showQuota: showQuota.checked, artifacts: artifacts.checked, keyMode: keyMode.value, secret: secret.value, env: env.value,
    keyRows: keys.read(), claudeEnvRows: claudeEnv.read(),
    bridgeConnection: bridgeConnection.value, bridgeTools: parseTools(bridgeTools.value),
  });
  const readBody = () => connectionBody(fields(), savedAuth);
  const snapshot = (body) => JSON.stringify([id.value.trim(), body]);
  let baseline = snapshot(readBody());
  let busy = false;
  let saving = false;
  const tracker = createDirtyTracker(null, { isChanged: () => snapshot(readBody()) !== baseline });
  const syncActions = () => controls.sync({ dirty: tracker.isDirty(), saving, busy });
  tracker.onChange(syncActions);
  const setBusy = (value) => { busy = value; syncActions(); };
  const setSaving = (value) => { saving = value; setBusy(value); };
  const leaveFor = (name, body) => {
    tracker.release();
    location.hash = connectionHash(name, connectionProviderId(body));
  };
  /** Sign in first; the Host saves the connection once that works. */
  const createSignedIn = (name, body) => {
    login?.teardown();
    login = connectionLogin({ id: name, kind: "subscription", ...body }, () => leaveFor(name, body), { draft: body, onActive: setBusy });
    trial.replaceChildren(login.node);
    return login.begin();
  };
  /** Save a connection that works. A refused key is not saved; one that cannot be checked is the owner's call. */
  const createChecked = async (name, body) => {
    const create = async () => {
      await api.putConnection(name, body);
      if (form.isConnected) leaveFor(name, body);
    };
    const { auth: result, last_error: reason } = await api.checkConnection(name, body);
    if (result === "ok" || result === "expiring") return create();
    if (result === "logged_out" && body.on !== "isolated") throw new Error(t("The key was not accepted. Nothing was saved."));
    const anyway = el("button", { class: "btn btn-sm", type: "button", onclick: () => run(create) }, t("Save anyway"));
    trial.replaceChildren(el("p", { class: "hint", role: "status" },
      reason ? t`Could not confirm that this connection works: ${reason}` : t("Could not confirm that this connection works."),
      " ", t("Nothing was saved yet.")), anyway);
    return undefined;
  };
  const run = async (work) => {
    if (busy) return;
    setSaving(true);
    status.textContent = "";
    trial.replaceChildren();
    try {
      await work();
    } catch (error) {
      status.textContent = error.message;
    } finally {
      setSaving(false);
    }
  };
  const remove = isNew ? null : moreMenu([{
    label: t("Delete"),
    danger: true,
    note: deleteNote(deleteImpact(config, start.id), providerName(connectionProviderId(start, config)).product),
    onSelect: async () => {
      if (busy) throw new Error(t("A save is in progress."));
      setBusy(true);
      try {
        await api.deleteConnection(start.id);
        tracker.release();
        location.hash = backHash;
      } finally {
        setBusy(false);
      }
    },
  }]);
  const header = editorHeader({
    name: el("h2", { class: "editor-name mono" }, isNew ? t("New connection") : start.id),
    badge,
    status,
    actions: [unsaved, save, remove],
  });
  const form = el("form", { id: formId, class: "form", onsubmit: async (event) => {
    event.preventDefault();
    if (save.disabled) return;
    const target = validateName(id.value, isNew);
    if (target.error || target.name === NEW_CONNECTION) {
      status.textContent = target.error || t("\"new\" is reserved.");
      return;
    }
    const body = readBody();
    if (!/^(local|isolated|child:[A-Za-z0-9_.-]+)$/.test(body.on)) {
      status.textContent = t("Choose a machine.");
      return;
    }
    if (body.auth.kind === "bridge" && !body.auth.connection) {
      status.textContent = t("Choose an OpenAI-compatible connection.");
      return;
    }
    if (body.auth.kind === "api_key" && keyMode.value === "multiple") {
      const problem = validateKeyRows(keys.read());
      if (problem) { status.textContent = problem; return; }
    }
    if (readClaudeEnv(fields()).env) {
      const checked = claudeEnvFromRows(claudeEnv.read(), allowlist);
      if (checked.error) { status.textContent = checked.error; return; }
    }
    if (isNew && body.auth.kind === "subscription" && body.on !== "isolated") {
      status.textContent = "";
      await createSignedIn(target.name, body);
      return;
    }
    if (isNew) {
      await run(() => createChecked(target.name, body));
      return;
    }
    const submitted = snapshot(body);
    await run(async () => {
      await api.putConnection(target.name, body);
      savedAuth = body.auth;
      baseline = submitted;
      // Saved is saved: the mark must not wait for the page to load again.
      setSaving(false);
      if (form.isConnected && !tracker.isDirty()) await refresh();
    });
  } }, trial, rows);
  tracker.attach(form);
  syncActions();
  return { form, header, isDirty: tracker.isDirty, teardown: () => login?.teardown() };
}
