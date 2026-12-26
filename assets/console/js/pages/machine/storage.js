// General: where chats and settings are stored (SQLite or PostgreSQL). A change is planned here and made at the next start.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { bytesLabel } from "../../core/format.js";
import { card } from "../../components/card.js";
import { checkbox, checkRow, field, secretInput, segmentedControl } from "../../components/form.js";
import { errorLine, errorState, loadingState, notice } from "../../components/states.js";

const NAMES = { sqlite: "SQLite", postgres: "PostgreSQL", memory: "Memory" };

function location(choice, size = null) {
  const where = choice.kind === "sqlite" ? choice.path : choice.address;
  return el("p", { class: "storage-location" }, NAMES[choice.kind], " ",
    where ? el("span", { class: "mono small muted" }, where) : null,
    size == null ? null : el("span", { class: "small muted" }, ` · ${bytesLabel(size)}`));
}

function planned(view, change) {
  const { to, copy } = view.pending;
  return notice(
    [`${NAMES[to.kind]} is used from the next start, ${copy ? "with a copy of the current data" : "without the current data"}. `,
      view.supervised ? el("a", { href: "#/settings/updates" }, "Restart on the Updates page") : "Restart Kotoyose to apply it", "."],
    { action: el("button", { class: "btn btn-sm", type: "button", onclick: () => change(() => api.planStorage({ kind: null })) }, "Cancel") });
}

function storageForm(initial) {
  const root = el("div", { class: "card-body form" });
  const status = errorLine("");
  const note = el("p", { class: "small muted", role: "status" });

  const draw = (view) => {
    if (!view.managed) {
      root.replaceChildren(location(view.current),
        notice("Everything is lost when this Host stops. Start it without KOTOYOSE_STORAGE=memory to keep your data."));
      return;
    }
    let kind = view.current.kind;
    const url = secretInput({ placeholder: view.env_postgres ? `Empty: ${view.env_postgres}` : "postgres://user:password@host:5432/database" });
    const urlField = field("PostgreSQL URL", url, {
      wide: true,
      hint: view.env_postgres ? "Leave it empty to use the address in the environment variables." : null,
    });
    const copy = checkbox(true);
    const copyRow = checkRow(copy, "Copy the current data",
      el("p", { class: "hint" }, `${view.current.kind === "sqlite"
        ? "The PostgreSQL database must be empty."
        : "An SQLite file from before is backed up, then replaced."} The current data is left as it is.`));
    const save = el("button", { class: "btn btn-primary", type: "button" }, "Use from the next start");
    const backup = el("button", { class: "btn", type: "button", hidden: view.current.kind !== "sqlite" }, "Back up now");
    const controls = [url, copy, save, backup];

    const change = async (run, message = "") => {
      status.textContent = "";
      note.textContent = "";
      for (const control of controls) control.disabled = true;
      try {
        draw(await run());
        note.textContent = message;
      } catch (error) {
        status.textContent = error.message;
        for (const control of controls) control.disabled = false;
      }
    };
    const show = () => {
      const other = kind !== view.current.kind;
      urlField.hidden = kind !== "postgres" || !other;
      copyRow.hidden = save.hidden = !other;
    };
    const picker = segmentedControl({
      label: "Storage", value: kind,
      options: [{ value: "sqlite", label: "SQLite" }, { value: "postgres", label: "PostgreSQL" }],
      onChange: (next) => { kind = next; show(); },
    });
    save.addEventListener("click", () => change(() => api.planStorage({ kind, url: url.value, copy: copy.checked })));
    backup.addEventListener("click", () => change(async () => {
      const { path } = await api.backUpStorage();
      return { ...view, backup: path };
    }));
    show();
    root.replaceChildren(
      location(view.current, view.size_bytes),
      view.error ? notice(`The last switch did not work, so nothing changed: ${view.error}`) : "",
      view.pending ? planned(view, change) : picker,
      ...(view.pending ? [] : [urlField, copyRow]),
      status,
      el("div", { class: "form-actions" }, note, el("div", { class: "form-actions-end" }, backup, view.pending ? null : save)));
    if (view.backup) note.textContent = `Saved to ${view.backup}`;
  };
  draw(initial);
  return root;
}

/** Card element; it loads its own value so a failure here does not hide the rest of the page. */
export function storageCard() {
  const body = el("div", {}, loadingState());
  const root = card({ title: "Storage", ariaLabel: "Where data is stored", flush: true, body });
  const load = () => {
    body.replaceChildren(loadingState());
    api.storageSettings().then((view) => {
      if (root.isConnected) body.replaceChildren(storageForm(view));
    }, (error) => {
      if (!root.isConnected) return;
      const retry = el("button", { class: "btn btn-sm", type: "button", onclick: load }, "Retry");
      body.replaceChildren(el("div", { class: "card-body" }, errorState(`Could not load the setting: ${error.message}`, retry)));
    });
  };
  load();
  return root;
}
