// Combos: ordered fallbacks over models. The first usable candidate wins; limited ones sit out a cooldown.

import { api, encodeSegment } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { statusChip } from "../../components/badge.js";
import { card } from "../../components/card.js";
import { SAVED, entityForm, entityHash, entityPage } from "../../components/entity-page.js";
import { field, fieldGroup, selectInput, setSelectChoices, textInput } from "../../components/form.js";
import { listRow } from "../../components/list.js";
import { descriptionField } from "../../components/settings-parts.js";
import { errorState } from "../../components/states.js";
import { effortLabel, findModel, modelLabel, modelEffortInput } from "../../components/model-label.js";
import { cooldownSource, parseCooldownKey } from "../../components/cooldown-key.js";
import { catalogNotice, loadCatalog } from "../library-components/sections.js";
import { timeLabel } from "../../core/format.js";
import { counted, t } from "../../core/i18n.js";
import { candidateConnections, candidateKey, keyNamesOf } from "../../components/key-choices.js";

export function candidatesField(value, catalog, config = null) {
  const list = el("div", { class: "stack" });
  const choices = (catalog?.models || []).map((model) => ({ value: model.model_ref, label: modelLabel(model) }));
  const connections = candidateConnections(config);
  const rows = [];
  const changed = () => {
    draw();
    list.dispatchEvent(new Event("input", { bubbles: true }));
  };
  function add(candidate = {}) {
    const model = selectInput(candidate.model, choices, { "aria-label": t("Candidate model"), required: true });
    const effort = modelEffortInput(catalog, model, candidate.effort);
    // 接続とキーは省略できる。省略すると、モデルを持つ接続から自動で選ぶ。
    const connection = selectInput(candidate.connection || "", [{ value: "", label: t("Any connection") },
      ...connections.map(({ id }) => ({ value: id, label: id }))], { "aria-label": t("Candidate connection") });
    const keyNames = (id) => keyNamesOf(connections, id);
    const keyChoices = (id) => [{ value: "", label: t("Any key") }, ...keyNames(id).map((name) => ({ value: name, label: name }))];
    const key = selectInput(candidate.key || "", keyChoices(connection.value),
      { "aria-label": t("Candidate key"), disabled: keyNames(connection.value).length === 0 },
      { staleLabel: (name) => t`${name} (missing)` });
    connection.addEventListener("change", () => {
      setSelectChoices(key, keyChoices(connection.value));
      if (!keyNames(connection.value).includes(key.value)) key.value = "";
      key.disabled = keyNames(connection.value).length === 0;
    });
    rows.push({ model, effort, connection, key });
  }
  function draw() {
    list.replaceChildren(...rows.map(({ model, effort, connection, key }, index) => {
      const move = (offset) => {
        const next = index + offset;
        [rows[index], rows[next]] = [rows[next], rows[index]];
        changed();
        model.focus();
      };
      // 並べ替えで番号が変わるので、描き直すたびに付け直す。
      for (const [control, name] of [[model, t("model")], [connection, t("connection")], [key, t("key")]]) {
        control.setAttribute("aria-label", t`Candidate ${index + 1} ${name}`);
      }
      return el("div", { class: "form-section combo-candidate" },
        el("h3", { class: "field-label" }, t`Candidate ${index + 1}`),
        el("div", { class: "form-grid" }, field(t("Model"), model), field(t("Effort"), effort),
          field(t("Connection"), connection), field(t("Key"), key)),
        el("div", { class: "ordered-moves" },
          el("button", { type: "button", class: "btn btn-sm", disabled: index === 0,
            "aria-label": t`Move candidate ${index + 1} up`, onclick: () => move(-1) }, "↑"),
          el("button", { type: "button", class: "btn btn-sm", disabled: index === rows.length - 1,
            "aria-label": t`Move candidate ${index + 1} down`, onclick: () => move(1) }, "↓"),
          el("button", { type: "button", class: "btn btn-sm", onclick: () => {
            rows.splice(index, 1);
            changed();
          } }, t("Remove"))));
    }));
  }
  for (const candidate of value || []) add(candidate);
  draw();
  const addButton = el("button", { type: "button", class: "btn btn-sm", disabled: choices.length === 0, onclick: () => {
    add();
    changed();
    rows.at(-1).model.focus();
  } }, t("Add candidate"));
  return {
    node: fieldGroup(t("Candidates (in priority order)"), el("div", { class: "stack" }, list, addButton), {
      hint: el("span", { class: "hint" }, t("Tried top to bottom. A candidate in cooldown is skipped.")),
    }),
    read: () => rows.map(({ model, effort, connection, key }) => ({
      model: model.value,
      ...(effort.value ? { effort: effort.value } : {}),
      ...(connection.value ? { connection: connection.value } : {}),
      ...(candidateKey(connections, connection.value, key.disabled ? "" : key.value) ? { key: key.value } : {}),
    })),
  };
}

const cooldownLabel = (seconds) => seconds < 60 ? `${seconds}s`
  : seconds < 3600 ? `${Math.round(seconds / 60)}m` : `${Number((seconds / 3600).toFixed(1))}h`;

/** A combo's list row: its candidate chain as a tooltip and its member count on the right. */
function comboRow(value, catalog) {
  const steps = (value.candidates || []).map(({ model, effort, connection, key }, index) => [
    index ? el("span", { class: "combo-arrow", "aria-hidden": "true" }, "→") : null,
    el("span", { class: "combo-step" }, modelLabel(findModel(catalog, model) || { model_ref: model }),
      effort ? el("span", { class: "combo-step-effort" }, ` ${effortLabel(effort)}`) : null,
      connection ? el("span", { class: "combo-step-effort" }, t` via ${connection}${key ? `#${key}` : ""}`) : null),
  ]);
  const count = steps.length;
  const cooldown = Number(value.cooldown_seconds);
  const summary = Number.isFinite(cooldown) && cooldown > 0 ? t`${cooldownLabel(cooldown)} cooldown` : null;
  return {
    sub: el("span", {}, count ? steps : value.description,
      summary ? `${count || value.description ? " · " : ""}${summary}` : null),
    aside: counted(count, "member"),
  };
}

/** The candidates cooling down now (or the error reading them); nothing at all while none is recorded. */
function cooldownCard(state, catalog, connectionIds) {
  const runtime = Object.entries(state.pools || {});
  if (!state.error && !runtime.length) return null;
  const body = state.error ? errorState(state.error)
    : runtime.length
      ? el("div", { class: "rows" }, runtime.map(([name, value]) => {
        const parsed = parseCooldownKey(name, connectionIds);
        const ref = parsed.model;
        const cooling = Date.parse(value.cooldown_until) > Date.now();
        return listRow({
          title: [cooldownSource(parsed), ref === null ? t("All models") : modelLabel(findModel(catalog, ref) || { model_ref: ref })]
            .filter(Boolean).join(" · "),
          titleMono: true,
          sub: value.last_error || null,
          meta: [
            cooling ? el("span", { class: "small muted" }, t`until ${timeLabel(value.cooldown_until)}`) : null,
            statusChip(cooling ? { tone: "warning", label: t("Cooling down") } : { tone: "positive", label: t("Ready") }),
          ],
          // 全モデルの休止には行き先のモデルがない。
          href: ref === null ? undefined : `#/models/${encodeSegment(ref)}`,
        });
      }))
      : null;
  return card({ title: t("Cooldown state"), count: state.error ? null : runtime.length, flush: true, body });
}

export async function renderCombos(main, context) {
  const { config, refresh } = context;
  const [state, { catalog, error }] = await Promise.all([
    api.poolState().catch((error) => ({ error: error.message })), loadCatalog(),
  ]);
  if (!main.isConnected) return;
  return entityPage(main, context, {
    route: "combos",
    title: t("Combos"),
    subtitle: t("Fallback chains: candidates in order, skipping any that are cooling down."),
    newLabel: t("New combo"),
    singular: "combo",
    items: config.pools || {},
    collection: (next) => next?.pools,
    emptyText: t("No combos yet. Create one to chain models with a fallback order."),
    row: (_name, value) => comboRow(value, catalog),
    notices: [catalogNotice(error)],
    extra: cooldownCard(state, catalog, Object.keys(config.connections || {})),
    editor: ({ name, isNew, value }) => {
      const candidates = candidatesField(value.candidates, catalog, config);
      const cooldown = textInput(value.cooldown_seconds ?? "", {
        type: "number", min: 0, "aria-label": t("Cooldown seconds"),
      });
      const description = descriptionField(value.description);
      const { form, isDirty } = entityForm({
        name: isNew ? null : name,
        header: { description },
        sections: [candidates.node, field(t("Cooldown seconds"), cooldown)],
        notice: context.notice,
        back: "#/combos",
        refresh,
        remove: () => api.deletePool(name),
        save: async (target) => {
          await api.putPool(target, {
            candidates: candidates.read(),
            ...(cooldown.value === "" ? {} : { cooldown_seconds: Number(cooldown.value) }),
            description: description.value.trim() || null,
          });
          return isNew ? { hash: entityHash("combos", target) } : { refresh: SAVED };
        },
      });
      return { body: form, isDirty };
    },
  });
}
