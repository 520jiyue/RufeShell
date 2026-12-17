import { api, friendlyError } from "../api.ts";
import { t, onLanguageChange } from "../i18n/index.ts";
import { icon } from "../icons.ts";
import { getActiveSession, state } from "../state.ts";
import type { Session } from "../types.ts";
import { $, escapeHtml, notify } from "../utils.ts";
import { looksLikePasswordPrompt } from "../utils/sensitive.ts";
import { recordCommandHistory } from "./history.ts";

type Group = { source: string; ids: string[]; live: boolean };
let group: Group | null = null;
const queues = new Map<string, { tail: Promise<void>; bytes: number }>();
const encoder = new TextEncoder();

function eligible(session?: Session): session is Session {
  return session?.kind === "ssh" && !session.isDockerExec && session.status === "connected" && !session.manualClose;
}

function label(session: Session): string {
  const { name, username, host, port } = session.profile;
  return `${name} · ${username}@${host}:${port} · ${session.id.slice(0, 6)}`;
}

function blocked(session: Session): boolean {
  const buffer = session.terminal.buffer.active;
  const line = buffer.getLine(buffer.baseY + buffer.cursorY)?.translateToString(true) ?? "";
  return looksLikePasswordPrompt(line) || looksLikePasswordPrompt(session.recentOutputTail);
}

export function stopBroadcast(): void {
  if (!group) return;
  group = null;
  $("#broadcast-bar").classList.add("hidden");
  $("#quick-broadcast-settings").classList.remove("active");
}

export function checkBroadcast(): void {
  if (!group) return;
  const active = getActiveSession();
  if (active?.id !== group.source || active.mode !== "terminal" || !eligible(active) ||
      group.ids.some(id => !eligible(state.sessions.get(id)))) {
    stopBroadcast();
    notify(t("broadcast.targetDisconnected"), true);
  } else if (group.ids.some(id => blocked(state.sessions.get(id)!))) {
    stopBroadcast();
    notify(t("broadcast.promptPaused"), true);
  }
}

// Serialize each target independently. Stopping invalidates work that is still queued.
function enqueue(target: Session, data: string, batch: Group | null): Promise<void> {
  const id = target.id;
  const queue = queues.get(id) ?? { tail: Promise.resolve(), bytes: 0 };
  const size = encoder.encode(data).length;
  if (batch && queue.bytes + size > 256 * 1024) {
    return Promise.reject(new Error(t("broadcast.queueFull", { name: target.profile.name })));
  }
  queue.bytes += size;
  const write = queue.tail.then(async () => {
    if (target.id !== id || target.status !== "connected" || state.sessions.get(id) !== target ||
        (batch && (group !== batch || !eligible(target) || blocked(target)))) {
      throw new Error(t("broadcast.skipped"));
    }
    await api.terminalInput(id, data);
  }).finally(() => {
    queue.bytes -= size;
    if (queue.bytes === 0) queues.delete(id);
  });
  queue.tail = write.catch(() => undefined);
  queues.set(id, queue);
  return write;
}

export async function sendSessionInput(source: Session, data: string, command?: string): Promise<void> {
  const batch = group;
  if (!batch || source.id !== batch.source || (!batch.live && command === undefined)) {
    await enqueue(source, data, null);
    return;
  }
  checkBroadcast();
  if (group !== batch) return;
  const results = $("#broadcast-results");
  if (command !== undefined) results.replaceChildren();
  await Promise.all(batch.ids.map(async id => {
    const target = state.sessions.get(id)!;
    const name = label(target);
    const result = command === undefined ? null : document.createElement("span");
    if (result) {
      result.textContent = name + " · …";
      results.append(result);
    }
    try {
      await enqueue(target, data, batch);
      if (result && command !== undefined) {
        result.textContent = name + " · " + t("broadcast.written");
        const entry = recordCommandHistory(target, command, "sent");
        if (entry) target.lastHistoryEntryId = entry.id;
      }
    } catch (error) {
      const detail = friendlyError(error);
      if (result && command !== undefined) {
        result.textContent = t("broadcast.sendFailed", { name, detail });
        result.classList.add("form-error");
        recordCommandHistory(target, command, "failed");
      } else if (group === batch) {
        stopBroadcast();
        notify(t("broadcast.sendFailed", { name, detail }), true);
      }
    }
  }));
}

export function broadcastingCommands(session: Session): boolean {
  return group?.source === session.id;
}

export function initBroadcastInput(): void {
  const button = document.createElement("button");
  button.id = "quick-broadcast-settings";
  button.type = "button";
  button.className = "icon-button";
  button.innerHTML = icon("keyboard");
  $("#quick-history-open").before(button);
  const bar = document.createElement("div");
  bar.id = "broadcast-bar";
  bar.className = "hidden";
  bar.innerHTML = `<div><strong></strong><button class="subtle" type="button"></button></div>
    <div id="broadcast-results" aria-live="polite"></div>`;
  $("#terminal-panel").after(bar);
  bar.querySelector("button")!.onclick = stopBroadcast;
  const dialog = document.createElement("dialog");
  dialog.id = "broadcast-input-dialog";
  document.body.append(dialog);
  function translate(): void {
    button.title = t("broadcast.configure");
    button.setAttribute("aria-label", button.title);
    bar.querySelector("button")!.textContent = t("common.stop");
  }
  onLanguageChange(translate);
  translate();
  button.onclick = () => {
    const source = getActiveSession();
    if (!eligible(source)) return notify(t("broadcast.empty"), true);
    const choices = [...state.sessions.values()].filter(eligible);
    const ids = group?.ids ?? [];
    dialog.innerHTML = `<form>
      <div class="dialog-heading"><h2>${t("broadcast.title")}</h2></div>
      <p class="dialog-description">${t("broadcast.description")}</p>
      <div id="broadcast-targets">${choices.map(target => `
        <label class="broadcast-target"><input type="checkbox" name="target" value="${escapeHtml(target.id)}" ${ids.includes(target.id) ? "checked" : ""}>
        <span>${escapeHtml(label(target))}</span></label>`).join("")}</div>
      <label class="check-pill broadcast-toggle"><input type="checkbox" name="live" ${group?.live ? "checked" : ""}>
        <span>${t("broadcast.enable")}</span></label>
      <div class="form-error" role="alert"></div>
      <div class="dialog-actions"><button class="subtle" type="button">${t("common.cancel")}</button>
        <button type="submit" class="primary">${t("broadcast.start")}</button></div></form>`;
    dialog.querySelector("button")!.onclick = () => dialog.close();
    const form = dialog.querySelector("form")!;
    form.onsubmit = event => {
      event.preventDefault();
      const data = new FormData(form);
      const ids = [...new Set(data.getAll("target").map(String))];
      const live = data.has("live");
      if (!ids.length || (live && !ids.includes(source.id))) {
        dialog.querySelector(".form-error")!.textContent = t(live ? "broadcast.sourceRequired" : "broadcast.selectTarget");
        return;
      }
      group = {source: source.id, ids, live};
      dialog.close();
      checkBroadcast();
      if (!group) return;
      const names = ids.map(id => label(state.sessions.get(id)!)).join(" / ");
      bar.querySelector("strong")!.textContent = t(live ? "broadcast.live" : "broadcast.commands", {count:ids.length}) + " · " + names;
      $("#broadcast-results").replaceChildren();
      bar.classList.remove("hidden");
      button.classList.add("active");
      if (live) source.terminal.focus();
      else $("#quick-command-input").focus();
    };
    dialog.showModal();
  };
}
