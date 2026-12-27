import { api, friendlyError, getErrorCode } from "../api.ts";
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
const skipped = Symbol("skipped");

function updateBar(): void {
  const bar = $("#broadcast-bar");
  const results = $("#broadcast-results");
  const heading = bar.querySelector("strong")!;
  if (group) {
    const names = group.ids.map(id => label(state.sessions.get(id)!)).join(" / ");
    heading.textContent = t(group.live ? "broadcast.live" : "broadcast.commands", { count: group.ids.length }) + " · " + names;
  } else {
    heading.textContent = t("broadcast.stopped");
  }
  bar.querySelector("button")!.textContent = t(group ? "common.stop" : "common.close");
  bar.classList.toggle("hidden", !group && !results.childElementCount);
  $("#quick-broadcast-settings").classList.toggle("active", !!group);
}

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
  for (const result of document.querySelectorAll<HTMLElement>("#broadcast-results [data-pending]")) {
    result.textContent = t(result.dataset.pending === "writing" ? "broadcast.unknown" : "broadcast.skipped");
    result.dataset.stopped = "1";
    delete result.dataset.pending;
  }
  updateBar();
}

export function checkBroadcast(): void {
  if (!group) return;
  const active = getActiveSession();
  if (active?.id !== group.source || active.mode !== "terminal" || !eligible(active) ||
      group.ids.some(id => !eligible(state.sessions.get(id)))) {
    stopBroadcast();
    notify(t("broadcast.targetDisconnected"), true);
  } else if (blocked(active) || group.ids.some(id => blocked(state.sessions.get(id)!))) {
    stopBroadcast();
    notify(t("broadcast.promptPaused"), true);
  }
}

// Serialize each target independently. Stopping invalidates work that is still queued.
function enqueue(target: Session, data: string, batch: Group | null, receipt?: HTMLElement): Promise<void> {
  const id = target.id;
  const queue = queues.get(id) ?? { tail: Promise.resolve(), bytes: 0 };
  const size = encoder.encode(data).length;
  if (batch && queue.bytes + size > 256 * 1024) {
    return Promise.reject(new Error(t("broadcast.queueFull", { name: target.profile.name })));
  }
  queue.bytes += size;
  const write = queue.tail.then(async () => {
    if (batch && group === batch && blocked(target)) checkBroadcast();
    if (batch && (group !== batch || !eligible(target))) throw skipped;
    if (target.id !== id || target.status !== "connected" || state.sessions.get(id) !== target) {
      throw new Error(t("term.notConnected"));
    }
    if (receipt) receipt.dataset.pending = "writing";
    // Keep the queue ordered even when IPC has not acknowledged a write yet.
    const timer = batch && window.setTimeout(() => {
      if (group !== batch) return;
      stopBroadcast();
      notify(label(target) + " · " + t("broadcast.unknown"), true);
    }, 15000);
    try {
      await api.terminalInput(id, data);
    } finally {
      if (timer) window.clearTimeout(timer);
    }
  }).finally(() => {
    queue.bytes -= size;
    if (queue.bytes === 0) queues.delete(id);
  });
  queue.tail = write.catch(() => undefined);
  queues.set(id, queue);
  return write;
}

export function sendTerminalReply(session: Session, data: string): Promise<void> {
  return enqueue(session, data, null);
}

export async function pasteClipboard(session: Session): Promise<void> {
  const sourceId = session.id;
  const batch = group;
  const text = await navigator.clipboard?.readText();
  if (text && batch === group && session.id === sourceId && getActiveSession() === session && session.status === "connected") {
    session.terminal.paste(text);
  }
}

export async function sendSessionInput(source: Session, data: string, command?: string): Promise<void> {
  const batch = group;
  if (!batch || source.id !== batch.source || (!batch.live && command === undefined)) {
    await enqueue(source, data, null);
    return;
  }
  checkBroadcast();
  if (group !== batch) {
    // Keep live typing in the active source terminal working even after broadcast auto-stops.
    if (command === undefined) {
      await enqueue(source, data, null);
    }
    return;
  }
  const results = $("#broadcast-results");
  if (command !== undefined) {
    // Keep outstanding writes visible if another command is sent before they finish.
    for (const row of results.querySelectorAll("div")) {
      if (!row.querySelector("[data-pending]")) row.remove();
    }
  }
  await Promise.all(batch.ids.map(async id => {
    const target = state.sessions.get(id)!;
    const name = label(target);
    const result = command === undefined ? undefined : document.createElement("span");
    if (result) {
      const row = document.createElement("div");
      result.dataset.pending = "queued";
      result.textContent = "…";
      row.append(name + " · ", result);
      results.append(row);
    }
    try {
      await enqueue(target, data, batch, result);
      if (result && command !== undefined) {
        if (!result.dataset.stopped) {
          result.textContent = t("broadcast.written");
        }
        if (target.id !== id) return;
        const entry = recordCommandHistory(target, command, "sent", false);
        if (entry) target.lastHistoryEntryId = entry.id;
      }
    } catch (error) {
      if (error === skipped) {
        if (result && !result.dataset.stopped) result.textContent = t("broadcast.skipped");
        return;
      }
      const uncertain = getErrorCode(error) === "ssh" || getErrorCode(error) === "io";
      const detail = uncertain ? t("broadcast.unknown") : friendlyError(error);
      if (result && command !== undefined) {
        if (!result.dataset.stopped) {
          result.textContent = uncertain ? detail : t("broadcast.failed", { detail });
          result.classList.add("form-error");
        }
        if (!uncertain && target.id === id) recordCommandHistory(target, command, "failed", false);
      } else if (group === batch) {
        stopBroadcast();
        notify(t("broadcast.sendFailed", { name, detail }), true);
      }
    } finally {
      if (result) delete result.dataset.pending;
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
  button.innerHTML = icon("broadcast");
  $("#quick-history-open").before(button);
  const bar = document.createElement("div");
  bar.id = "broadcast-bar";
  bar.className = "hidden";
  bar.innerHTML = `<div><strong></strong><button class="subtle" type="button"></button></div>
    <div id="broadcast-results" aria-live="polite"></div>`;
  $("#terminal-panel").after(bar);
  bar.querySelector("button")!.onclick = () => {
    if (group) stopBroadcast();
    else {
      $("#broadcast-results").replaceChildren();
      updateBar();
    }
  };
  const dialog = document.createElement("dialog");
  dialog.id = "broadcast-input-dialog";
  document.body.append(dialog);
  function translate(): void {
    button.title = t("broadcast.configure");
    button.setAttribute("aria-label", button.title);
    updateBar();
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
    const start = form.querySelector<HTMLButtonElement>("[type=submit]")!;
    const updateCount = () => {
      start.textContent = t("broadcast.start") + " (" + form.querySelectorAll('[name="target"]:checked').length + ")";
    };
    form.onchange = updateCount;
    updateCount();
    const sourceId = source.id;
    form.onsubmit = event => {
      event.preventDefault();
      const data = new FormData(form);
      const ids = [...new Set(data.getAll("target").map(String))];
      const live = data.has("live");
      if (!ids.length || (live && !ids.includes(sourceId))) {
        dialog.querySelector(".form-error")!.textContent = t(live ? "broadcast.sourceRequired" : "broadcast.selectTarget");
        return;
      }
      group = { source: sourceId, ids, live };
      dialog.close();
      checkBroadcast();
      if (!group) return;
      $("#broadcast-results").replaceChildren();
      updateBar();
      if (live) source.terminal.focus();
      else $("#quick-command-input").focus();
    };
    dialog.showModal();
  };
}
