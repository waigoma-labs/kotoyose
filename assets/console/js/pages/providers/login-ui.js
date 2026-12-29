import { api } from "../../core/api.js";
import { writeClipboard } from "../../core/clipboard.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";

const ACTIVE = new Set(["starting", "awaiting_user", "awaiting_code", "signing_in"]);
const LABELS = { starting: t("Starting…"), awaiting_user: t("Open sign-in link…"), awaiting_code: t("Open the link and sign in, then paste the code here."), signing_in: t("Signing in…"), succeeded: t("Signed in"), failed: t("Failed"), cancelled: t("Cancelled") };
const POLL_MS = 1500;
const SLOW_MS = 20_000;

/**
 * subscription 接続のログイン UI。mount 後に操作し、除去時は teardown を呼ぶ。成功通知は 1 回だけ行う。
 * 接続状態が後から届いた場合は update でボタンの表示を合わせる。
 * `draft` は、まだ保存していない接続の本文。ログインできたら Host が保存する。始めるのは `begin`、進み具合は `onActive`。
 */
export function connectionLogin(conn, onSuccess = () => {}, { draft = null, onActive = () => {} } = {}) {
  const child = String(conn.on || "").startsWith("child:");
  const hint = conn.on === "isolated" ? t("Interactive login is unavailable for isolated connections.")
    : child && conn.state?.child_state !== "online" ? t("Child is offline or disconnected. Connect the Child to log in.") : "";
  const token = !child && ["claude", "anthropic"].includes(conn.provider) && !conn.config_dir && !conn.auth?.config_dir && !conn.auth?.home;
  const startLabel = (current) => token ? t("Set up token") : current.state?.auth === "ok" ? t("Re-authenticate") : t("Log in");
  const start = el("button", { type: "button", class: "btn btn-sm", disabled: Boolean(hint), title: hint },
    startLabel(conn));
  const panel = el("div", { class: "stack" });
  const codePanel = el("div");
  const error = el("p", { class: "error small", role: "alert" });
  const node = el("div", { class: "stack" }, draft ? null : start, hint ? el("p", { class: "hint" }, hint) : null, panel, codePanel, error);
  let snapshot = null;
  let timer = null;
  let disposed = false;
  let busy = false;
  let revision = 0;
  let notified = false;
  let codeInput = null;
  let codeForm = null;
  let codeSubmit = null;
  let wasActive = false;
  let signingSince = 0;
  const stop = () => { clearTimeout(timer); timer = null; };
  const alive = () => !disposed && node.isConnected;
  const teardown = () => { disposed = true; revision++; stop(); };

  function copyButton(value, label) {
    return el("button", { type: "button", class: "btn btn-sm", onclick: async () => {
      if (!await writeClipboard(value)) error.textContent = t("Could not copy. Select and copy the text manually.");
    } }, label);
  }

  function render() {
    start.disabled = Boolean(hint) || busy || ACTIVE.has(snapshot?.status);
    if (!snapshot) return;
    const active = ACTIVE.has(snapshot.status);
    const signing = snapshot.status === "signing_in";
    if (!signing) signingSince = 0;
    else signingSince ||= Date.now();
    if (active !== wasActive) {
      wasActive = active;
      onActive(active);
    }
    // A sign-in under way is finished in another window: the desktop app must not reload this one meanwhile.
    if (active) node.setAttribute("data-editing", "");
    else node.removeAttribute("data-editing");
    const parts = [el("p", { role: "status", "aria-live": "polite" }, LABELS[snapshot.status] || t("Unknown login status"))];
    if (signing && Date.now() - signingSince > SLOW_MS) {
      parts.push(el("p", { class: "hint" }, t("This takes longer than usual. If the code was wrong, cancel and log in again.")));
    }
    if (snapshot.message) parts.push(el("p", { class: "small" }, snapshot.message));
    if (snapshot.error) parts.push(el("p", { class: "error", role: "alert" }, snapshot.error));
    // Once the owner has done their part, the link and the code only get in the way.
    const open = active && !signing;
    if (open && typeof snapshot.url === "string" && snapshot.url.startsWith("https://")) {
      parts.push(el("a", { href: snapshot.url, target: "_blank", rel: "noopener noreferrer" }, snapshot.url), copyButton(snapshot.url, t("Copy link")));
    }
    if (open && snapshot.user_code) parts.push(el("pre", { class: "mono" }, snapshot.user_code), copyButton(snapshot.user_code, t("Copy code")));
    if (snapshot.flow === "paste_code" && snapshot.status === "awaiting_code") {
      if (!codeForm) {
        const input = codeInput = el("input", { type: "text", class: "input", "aria-label": t("Sign-in code"), placeholder: t("Paste the code"), autocomplete: "off" });
        const submit = codeSubmit = el("button", { type: "submit", class: "btn btn-primary" }, t("Submit code"));
        codeForm = el("form", { class: "login-code", onsubmit: async (event) => {
          event.preventDefault();
          if (busy || !input.value.trim()) return;
          const code = input.value.trim();
          input.value = "";
          await action(() => api.submitConnectionLoginCode(conn.id, snapshot.session_id, code), { ...snapshot, status: "signing_in" });
        } }, input, submit);
      }
      codeInput.disabled = busy;
      codeSubmit.disabled = busy;
      if (!codeForm.isConnected) codePanel.replaceChildren(codeForm);
    } else {
      codePanel.replaceChildren();
    }
    if (active) parts.push(el("button", { type: "button", class: "btn btn-sm", disabled: busy, onclick: () => action(async () => {
      const result = await api.cancelConnectionLogin(conn.id, snapshot.session_id);
      return { ...snapshot, ...result };
    }) }, t("Cancel")));
    panel.replaceChildren(...parts);
  }

  function schedule() {
    stop();
    if (!alive() || !ACTIVE.has(snapshot?.status)) return;
    timer = setTimeout(async () => {
      if (!alive()) return teardown();
      const current = revision;
      try {
        const result = await api.pollConnectionLogin(conn.id, snapshot.session_id);
        if (alive() && current === revision) await update(result);
      } catch (failure) {
        if (alive() && current === revision) { error.textContent = failure.message; schedule(); }
      }
    }, POLL_MS);
  }

  async function update(result) {
    snapshot = result;
    render();
    schedule();
    if (result.status === "succeeded" && !notified) {
      notified = true;
      await onSuccess();
    }
  }

  /** `meanwhile` is what the panel shows until the Host answers; a failure brings the panel back. */
  async function action(request, meanwhile = null) {
    if (busy || !alive()) return;
    const before = snapshot;
    if (meanwhile) snapshot = meanwhile;
    busy = true;
    revision++;
    stop();
    error.textContent = "";
    render();
    try {
      const result = await request();
      if (alive()) await update(result);
    } catch (failure) {
      if (meanwhile) snapshot = before;
      if (alive() && failure.status === 409 && failure.data?.session?.session_id) {
        await update(failure.data.session);
        return;
      }
      if (alive() && !snapshot?.session_id) snapshot = { status: "failed" };
      if (alive()) error.textContent = `${failure.status === 422 ? t("Invalid code or login request: ") : ""}${failure.message}`;
    } finally {
      busy = false;
      if (alive()) { render(); schedule(); }
    }
  }

  function begin() {
    if (hint || busy || ACTIVE.has(snapshot?.status)) return;
    notified = false;
    snapshot = { status: "starting" };
    return action(() => (draft ? api.startConnectionLogin(conn.id, draft) : api.startConnectionLogin(conn.id)));
  }
  start.addEventListener("click", begin);
  const refreshStatus = (current) => { if (!snapshot) start.textContent = startLabel(current); };
  return { node, teardown, begin, update: refreshStatus };
}
