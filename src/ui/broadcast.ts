import { api, friendlyError, getErrorCode } from "../api.ts";
import { normalizeBroadcastIdleMinutes } from "../broadcastSettings.ts";
import { t, onLanguageChange } from "../i18n/index.ts";
import { icon } from "../icons.ts";
import { getActiveSession, state } from "../state.ts";
import type { Session } from "../types.ts";
import { $, escapeHtml, notify } from "../utils.ts";
import { looksLikePasswordPrompt } from "../utils/sensitive.ts";
import { recordCommandHistory } from "./history.ts";

type Group = {
  ids: string[];
  live: boolean;
  lastActivityAt: number;
};

type RemovalReason = "disconnected" | "prompt" | "failed" | "unknown";

let group: Group | null = null;
let idleTimer: number | undefined;
const queues = new Map<string, { tail: Promise<void>; bytes: number }>();
const encoder = new TextEncoder();
const skipped = Symbol("skipped");

function eligible(session?: Session): session is Session {
  return (
    session?.kind === "ssh" &&
    !session.isDockerExec &&
    session.status === "connected" &&
    !session.manualClose
  );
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

function activeBroadcastSource(): Session | null {
  if (!group) return null;
  const active = getActiveSession();
  if (
    !active ||
    active.mode !== "terminal" ||
    !group.ids.includes(active.id) ||
    !eligible(active)
  ) {
    return null;
  }
  return active;
}

function groupNames(): string {
  return group?.ids
    .map(id => state.sessions.get(id))
    .filter((session): session is Session => Boolean(session))
    .map(label)
    .join(" / ") ?? "";
}

function barSignature(): string {
  if (!group) return "stopped";
  return [
    group.live ? "live" : "commands",
    activeBroadcastSource()?.id ?? "paused",
    group.ids.join(","),
  ].join("|");
}

function updateBar(): void {
  const bar = $("#broadcast-bar");
  if (!bar) return;
  const results = $("#broadcast-results");
  const heading = bar.querySelector("strong")!;
  if (group) {
    const names = groupNames();
    const status = activeBroadcastSource()
      ? t(group.live ? "broadcast.live" : "broadcast.commands", { count: group.ids.length })
      : t("broadcast.paused", { count: group.ids.length });
    heading.textContent = names ? `${status} · ${names}` : status;
  } else {
    heading.textContent = t("broadcast.stopped");
  }
  bar.querySelector("button")!.textContent = t(group ? "common.stop" : "common.close");
  bar.classList.toggle("hidden", !group && !results.childElementCount);
  bar.dataset.state = group ? (activeBroadcastSource() ? "active" : "paused") : "stopped";
  bar.dataset.signature = barSignature();

  const quickButton = $("#quick-broadcast-settings");
  if (quickButton) {
    quickButton.classList.toggle("active", Boolean(group));
    quickButton.setAttribute("aria-pressed", String(Boolean(group)));
    quickButton.setAttribute(
      "data-broadcast-state",
      group ? (activeBroadcastSource() ? "active" : "paused") : "idle",
    );
  }
}

function clearIdleTimer(): void {
  if (idleTimer === undefined) return;
  window.clearTimeout(idleTimer);
  idleTimer = undefined;
}

function armIdleTimer(): void {
  clearIdleTimer();
  if (!group) return;
  const minutes = normalizeBroadcastIdleMinutes(
    state.workbench.settings.broadcast_idle_minutes,
  );
  if (minutes === null) return;
  const dueAt = group.lastActivityAt + minutes * 60_000;
  const delay = Math.max(0, dueAt - Date.now());
  idleTimer = window.setTimeout(() => {
    idleTimer = undefined;
    if (!group) return;
    const currentMinutes = normalizeBroadcastIdleMinutes(
      state.workbench.settings.broadcast_idle_minutes,
    );
    if (currentMinutes === null) return;
    stopBroadcast();
    notify(t("broadcast.idleStopped", { minutes: currentMinutes }), true);
  }, delay);
}

export function refreshBroadcastTimeout(): void {
  armIdleTimer();
}

function markTargetResultsStopped(id: string): void {
  for (const result of document.querySelectorAll<HTMLElement>(
    "#broadcast-results [data-target-id]",
  )) {
    if (result.dataset.targetId !== id || !result.dataset.pending) continue;
    result.textContent = t(
      result.dataset.pending === "writing" ? "broadcast.unknown" : "broadcast.skipped",
    );
    result.dataset.stopped = "1";
    delete result.dataset.pending;
  }
}

function removalMessage(session: Session | undefined, reason: RemovalReason): string {
  const name = session ? session.profile.name : t("broadcast.unknownTarget");
  switch (reason) {
    case "disconnected":
      return t("broadcast.targetDisconnected", { name });
    case "prompt":
      return t("broadcast.promptPaused", { name });
    case "failed":
      return t("broadcast.targetFailed", { name });
    default:
      return t("broadcast.targetUnknown", { name });
  }
}

function removeBroadcastTarget(
  id: string,
  reason: RemovalReason,
  showNotice = true,
): void {
  if (!group || !group.ids.includes(id)) return;
  const target = state.sessions.get(id);
  group.ids = group.ids.filter(targetId => targetId !== id);
  markTargetResultsStopped(id);
  if (showNotice) notify(removalMessage(target, reason), true);
  if (!group.ids.length) {
    stopBroadcast();
    return;
  }
  updateBar();
  armIdleTimer();
}

export function stopBroadcast(): void {
  if (!group) return;
  group = null;
  clearIdleTimer();
  for (const result of document.querySelectorAll<HTMLElement>(
    "#broadcast-results [data-pending]",
  )) {
    result.textContent = t(
      result.dataset.pending === "writing" ? "broadcast.unknown" : "broadcast.skipped",
    );
    result.dataset.stopped = "1";
    delete result.dataset.pending;
  }
  updateBar();
}

export function checkBroadcast(): void {
  if (!group) return;
  const removed = group.ids.filter(id => !eligible(state.sessions.get(id)));
  for (const id of removed) {
    removeBroadcastTarget(id, "disconnected");
    if (!group) return;
  }
  if (barSignature() !== $("#broadcast-bar")?.dataset.signature) {
    updateBar();
  }
}

function markBroadcastActivity(): void {
  if (!group) return;
  group.lastActivityAt = Date.now();
  armIdleTimer();
}

// Serialize each target independently. Stopping invalidates work that is still queued.
function enqueue(
  target: Session,
  data: string,
  batch: Group | null,
  receipt?: HTMLElement,
): Promise<void> {
  const id = target.id;
  const queue = queues.get(id) ?? { tail: Promise.resolve(), bytes: 0 };
  const size = encoder.encode(data).length;
  if (batch && queue.bytes + size > 256 * 1024) {
    return Promise.reject(new Error(t("broadcast.queueFull", { name: target.profile.name })));
  }
  queue.bytes += size;
  const write = queue.tail
    .then(async () => {
      if (batch && (group !== batch || !batch.ids.includes(id))) throw skipped;
      if (batch && blocked(target)) {
        removeBroadcastTarget(id, "prompt");
        throw skipped;
      }
      if (target.id !== id || target.status !== "connected" || state.sessions.get(id) !== target) {
        if (batch && group === batch && batch.ids.includes(id)) {
          removeBroadcastTarget(id, "disconnected");
          throw skipped;
        }
        throw new Error(t("term.notConnected"));
      }
      if (receipt) receipt.dataset.pending = "writing";
      let timedOut = false;
      // Keep the queue ordered even when IPC has not acknowledged a write yet.
      const timer = batch
        ? window.setTimeout(() => {
            if (group !== batch || !batch.ids.includes(id)) return;
            timedOut = true;
            removeBroadcastTarget(id, "unknown");
          }, 15_000)
        : undefined;
      try {
        await api.terminalInput(id, data);
      } finally {
        if (timer !== undefined) window.clearTimeout(timer);
      }
      if (timedOut) throw skipped;
    })
    .finally(() => {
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
  if (
    text &&
    batch === group &&
    session.id === sourceId &&
    getActiveSession() === session &&
    session.status === "connected"
  ) {
    session.terminal.paste(text);
  }
}

export async function sendSessionInput(
  source: Session,
  data: string,
  command?: string,
): Promise<void> {
  const batch = group;
  const active = getActiveSession();
  if (
    !batch ||
    active?.id !== source.id ||
    source.mode !== "terminal" ||
    !batch.ids.includes(source.id)
  ) {
    await enqueue(source, data, null);
    return;
  }

  if (!batch.live && command === undefined) {
    await enqueue(source, data, null);
    return;
  }
  if (!eligible(source) || blocked(source)) {
    if (group === batch) {
      removeBroadcastTarget(source.id, eligible(source) ? "prompt" : "disconnected");
    }
    await enqueue(source, data, null);
    return;
  }

  for (const id of [...batch.ids]) {
    if (id === source.id || group !== batch) continue;
    const target = state.sessions.get(id);
    if (!eligible(target)) {
      removeBroadcastTarget(id, "disconnected");
    } else if (blocked(target)) {
      removeBroadcastTarget(id, "prompt");
    }
  }
  if (group !== batch || !batch.ids.includes(source.id)) {
    await enqueue(source, data, null);
    return;
  }

  markBroadcastActivity();
  const results = $("#broadcast-results");
  if (command !== undefined) {
    // Keep outstanding writes visible if another command is sent before they finish.
    for (const row of results.querySelectorAll("div")) {
      if (!row.querySelector("[data-pending]")) row.remove();
    }
  }

  await Promise.all(
    batch.ids.slice().map(async id => {
      const target = state.sessions.get(id)!;
      const name = label(target);
      const result = command === undefined ? undefined : document.createElement("span");
      if (result) {
        result.dataset.targetId = id;
        result.dataset.pending = "queued";
        result.textContent = "…";
        const row = document.createElement("div");
        row.append(name + " · ", result);
        results.append(row);
      }
      try {
        await enqueue(target, data, batch, result);
        if (result && command !== undefined && group === batch && batch.ids.includes(id)) {
          result.textContent = t("broadcast.written");
          const entry = recordCommandHistory(target, command, "sent", false);
          if (entry) target.lastHistoryEntryId = entry.id;
        }
      } catch (error) {
        // A late failure belongs only to the group that queued this write.
        if (group !== batch || !batch.ids.includes(id)) return;
        if (error === skipped) {
          if (result && !result.dataset.stopped) {
            result.textContent = t("broadcast.skipped");
          }
          return;
        }
        const uncertain = getErrorCode(error) === "ssh" || getErrorCode(error) === "io";
        const detail = uncertain ? t("broadcast.unknown") : friendlyError(error);
        if (result && command !== undefined) {
          delete result.dataset.pending;
          result.textContent = uncertain ? detail : t("broadcast.failed", { detail });
          result.classList.add("form-error");
          if (!uncertain) recordCommandHistory(target, command, "failed", false);
          removeBroadcastTarget(id, uncertain ? "unknown" : "failed", false);
        } else {
          removeBroadcastTarget(id, uncertain ? "unknown" : "failed", uncertain);
          if (!uncertain) {
            notify(`${t("broadcast.targetFailed", { name: target.profile.name })} (${detail})`, true);
          }
        }
      } finally {
        if (result) delete result.dataset.pending;
      }
    }),
  );
}

export function broadcastingCommands(session: Session): boolean {
  return Boolean(
    group &&
      group.ids.includes(session.id) &&
      getActiveSession() === session &&
      session.mode === "terminal" &&
      eligible(session) &&
      !blocked(session),
  );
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
      <div id="broadcast-targets">${choices
        .map(
          target => `
        <label class="broadcast-target"><input type="checkbox" name="target" value="${escapeHtml(target.id)}" ${ids.includes(target.id) ? "checked" : ""}>
        <span>${escapeHtml(label(target))}</span></label>`,
        )
        .join("")}</div>
      <label class="check-pill broadcast-toggle"><input type="checkbox" name="live" ${group?.live ? "checked" : ""}>
        <span>${t("broadcast.enable")}</span></label>
      <div class="form-error" role="alert"></div>
      <div class="dialog-actions"><button class="subtle" type="button">${t("common.cancel")}</button>
        <button type="submit" class="primary">${t("broadcast.start")}</button></div></form>`;
    dialog.querySelector("button")!.onclick = () => dialog.close();
    const form = dialog.querySelector("form")!;
    const start = form.querySelector<HTMLButtonElement>("[type=submit]")!;
    const updateCount = () => {
      start.textContent =
        t("broadcast.start") + " (" + form.querySelectorAll('[name="target"]:checked').length + ")";
    };
    form.onchange = updateCount;
    updateCount();
    form.onsubmit = event => {
      event.preventDefault();
      const data = new FormData(form);
      const selectedIds = [...new Set(data.getAll("target").map(String))];
      const live = data.has("live");
      if (!selectedIds.length) {
        dialog.querySelector(".form-error")!.textContent = t("broadcast.selectTarget");
        return;
      }
      group = {
        ids: selectedIds,
        live,
        lastActivityAt: Date.now(),
      };
      dialog.close();
      checkBroadcast();
      if (!group) return;
      $("#broadcast-results").replaceChildren();
      updateBar();
      armIdleTimer();
      if (live && activeBroadcastSource()) source.terminal.focus();
      else if (!live && selectedIds.includes(source.id)) $("#quick-command-input").focus();
    };
    dialog.showModal();
  };
}
