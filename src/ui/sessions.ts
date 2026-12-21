import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import { connectSsh } from "./sshAuth.ts";
import { api, friendlyError, getErrorCode, onSessionEvent, onSessionWarning } from "../api.ts";
import { onLanguageChange, t } from "../i18n/index.ts";
import { icon } from "../icons.ts";
import {
  getActiveSession,
  getConnectionMeta,
  isWslSession,
  state,
  supportsLinuxOps,
  supportsOps,
  supportsSftp,
} from "../state.ts";
import { resolveTerminalTheme } from "../themes.ts";
import type { Connection, LocalShellKind, Session, SessionMode } from "../types.ts";
import { $, escapeHtml, notify, setGlobalStatus } from "../utils.ts";
import { refreshDualPane } from "./dualFiles.ts";
import { checkBroadcast, pasteClipboard, sendSessionInput, sendTerminalReply } from "./broadcast.ts";
import { loadDirectory, toggleFilesPanel } from "./files.ts";
import { startMetrics } from "./metrics.ts";
import { refreshActiveOpsTab } from "./ops.ts";
import { adjustTerminalFontSize } from "./settings.ts";
import {
  clearTerminal,
  openTerminalSearch,
  trackTerminalInput,
  trackTerminalOutputForHistory,
} from "./terminalTools.ts";

let onSessionsChange: () => void = () => {};
const utf8Decoder = new TextDecoder("utf-8", { fatal: false });
const resizeTimers = new Map<string, number>();
const queuedWrites = new Map<string, Uint8Array[]>();
const pendingClosed = new Set<string>();
let writeFlushRaf = 0;

function decodeBase64Bytes(base64: string): Uint8Array {
  const binary = atob(base64);
  const len = binary.length;
  const bytes = new Uint8Array(len);
  for (let i = 0; i < len; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

function writeChunkWithHistory(session: Session, bytes: Uint8Array): void {
  session.terminal.write(bytes);
  if (bytes.length > 0) {
    const tail = bytes.length > 512 ? bytes.subarray(bytes.length - 512) : bytes;
    trackTerminalOutputForHistory(session, utf8Decoder.decode(tail));
  }
  checkBroadcast();
}

function flushQueuedWrites(): void {
  writeFlushRaf = 0;
  for (const [sessionId, chunks] of queuedWrites) {
    queuedWrites.delete(sessionId);
    const session = state.sessions.get(sessionId);
    if (!session) continue;
    if (chunks.length === 1) {
      writeChunkWithHistory(session, chunks[0]);
      continue;
    }
    let total = 0;
    for (const chunk of chunks) total += chunk.length;
    const merged = new Uint8Array(total);
    let offset = 0;
    for (const chunk of chunks) {
      merged.set(chunk, offset);
      offset += chunk.length;
    }
    writeChunkWithHistory(session, merged);
  }
}

function enqueueTerminalWrite(session: Session, bytes: Uint8Array): void {
  if (!queuedWrites.has(session.id) && bytes.length < 256) {
    writeChunkWithHistory(session, bytes);
    return;
  }
  let list = queuedWrites.get(session.id);
  if (!list) {
    list = [];
    queuedWrites.set(session.id, list);
  }
  list.push(bytes);
  if (!writeFlushRaf) {
    writeFlushRaf = requestAnimationFrame(flushQueuedWrites);
  }
}

function updateSessionBadge(status: Session["status"]): void {
  const badge = $("#session-status-badge");
  badge.className = `session-status-badge ${status}`;
  badge.textContent =
    status === "connected"
      ? t("common.connected")
      : status === "closed"
        ? t("common.disconnected")
        : status === "authenticating"
          ? t("common.authenticating")
          : t("common.connecting");
}

function updateReconnectUI(session: Session): void {
  if (state.activeId !== session.id) return;
  const banner = $("#reconnect-banner");
  const reconnectBtn = $("#reconnect-btn");
  const disconnectBtn = $("#disconnect");

  if (session.kind === "local" || session.isDockerExec) {
    reconnectBtn.classList.add("hidden");
    banner.classList.add("hidden");
    disconnectBtn.classList.toggle("hidden", session.status === "closed");
    return;
  }

  if (session.status === "closed") {
    disconnectBtn.classList.add("hidden");
    reconnectBtn.classList.remove("hidden");
    const max = state.workbench.settings.reconnect_max_attempts;
    const exhausted = !session.manualClose && session.reconnectAttempts >= max;
    banner.classList.toggle("hidden", session.reconnectTimer === undefined && !exhausted);
    if (session.reconnectTimer !== undefined) {
      $("#reconnect-status-text").textContent = t("reconnect.countdown", {
        delay: Math.min(16, 2 ** session.reconnectAttempts),
        attempt: session.reconnectAttempts,
        max,
      });
    } else if (exhausted) {
      $("#reconnect-status-text").textContent = t("reconnect.maxReached", { max });
    }
  } else if (session.status === "connected") {
    disconnectBtn.classList.remove("hidden");
    reconnectBtn.classList.add("hidden");
    banner.classList.add("hidden");
  } else {
    disconnectBtn.classList.add("hidden");
    reconnectBtn.classList.add("hidden");
    banner.classList.remove("hidden");
    $("#reconnect-status-text").textContent = t("reconnect.reconnecting");
  }
}

function syncTerminalSize(session: Session): void {
  if (state.activeId !== session.id || session.mode !== "terminal") return;
  session.fit.fit();
  if (session.status !== "connected") return;
  const { cols, rows } = session.terminal;
  if (cols > 0 && rows > 0) {
    void api.terminalResize(session.id, cols, rows).catch(() => undefined);
  }
}

export function setSessionMode(mode: SessionMode): void {
  const session = getActiveSession();
  if (!session) return;
  if (!supportsOps(session)) mode = "terminal";
  else if (!supportsSftp(session) && mode === "dual") mode = "terminal";
  session.mode = mode;
  checkBroadcast();

  document.querySelectorAll<HTMLButtonElement>("[data-session-mode]").forEach(btn =>
    btn.classList.toggle("active", btn.dataset.sessionMode === mode),
  );

  $("#session-workspace").classList.toggle("hidden", mode !== "terminal");
  $("#dual-files-view").classList.toggle("hidden", mode !== "dual");
  $("#ops-view").classList.toggle("hidden", mode !== "ops");

  if (mode === "terminal") {
    requestAnimationFrame(() => {
      syncTerminalSize(session);
      session.terminal.focus();
    });
  } else if (mode === "dual") {
    void refreshDualPane();
  } else if (mode === "ops") {
    void refreshActiveOpsTab();
  }
}

export function renderTabs(): void {
  checkBroadcast();
  const tabbar = $("#tabbar");
  tabbar.innerHTML = [...state.sessions.values()]
    .map(
      session => `
        <div class="session-tab ${session.id === state.activeId ? "active" : ""}">
          <button type="button" data-activate="${session.id}">
            <span class="status-dot ${session.status}"></span>
            ${
              session.isDockerExec
                ? `<span class="tab-admin-badge">${icon("box")}</span>`
                : session.kind === "local" && session.localElevated
                  ? `<span class="tab-admin-badge" title="${escapeHtml(t("session.localAdminBadgeTitle"))}">${icon("shield")}</span>`
                  : ""
            }
            <span>${!session.isDockerExec && session.kind === "local" ? escapeHtml(t("session.localPrefix")) : ""}${escapeHtml(session.profile.name)}</span>
          </button>
          <button type="button" class="tab-close" data-close="${session.id}" title="${escapeHtml(t("session.closeTabTitle"))}">${icon("x")}</button>
        </div>
      `,
    )
    .join("");
  tabbar.classList.toggle("hidden", state.sessions.size === 0);
}

export function switchView(view: "terminal" | "files"): void {
  const session = getActiveSession();
  if (!session) return;
  session.view = view;
  if (view === "files" && session.kind === "ssh") {
    $("#files-panel").classList.remove("hidden");
    $("#files-resizer").classList.remove("hidden");
    $("#toggle-files").classList.add("active");
  }
  requestAnimationFrame(() => {
    session.fit.fit();
    session.terminal.focus();
  });
}

function updateSessionAddress(session: Session): void {
  const isLocal = session.kind === "local";
  const wsl = isWslSession(session);
  const hostTarget = isLocal
    ? wsl
      ? session.wslDistro
        ? `WSL · ${session.wslDistro}`
        : "WSL"
      : session.profile.name
    : `${session.profile.username}@${session.profile.host}:${session.profile.port}`;
  $("#session-address").textContent = session.isDockerExec
    ? t("ops.dockerExecAddress", { target: hostTarget })
    : isLocal
      ? wsl
        ? session.wslDistro
          ? `WSL · ${session.wslDistro}`
          : t("session.localWslAddress")
        : t(session.localElevated ? "session.localElevatedAddress" : "session.localAddress")
      : hostTarget;
}

function isTerminalReply(data: string): boolean {
  if (!data.startsWith("\x1b") || data.startsWith("\x1b[200~") || /[\r\n]/.test(data)) {
    return false;
  }
  // Focus reports, CPR, DA/DSR/DECRPM, OSC color replies, and DCS responses from xterm.
  return (
    /^\x1b\[(?:I|O|\??\d+(?:;\d+)*[Rn]|[?>=]?\d+(?:;\d+)*c|\?\d+;\d+\$y|\d+;\d+;\d+t)$/.test(data) ||
    /^\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)$/.test(data) ||
    /^\x1bP[^\x1b]*\x1b\\$/.test(data)
  );
}

export function activateSession(id: string): void {
  const session = state.sessions.get(id);
  if (!session) return;

  state.activeId = id;
  $("#welcome").classList.add("hidden");
  $("#session-view").classList.remove("hidden");

  for (const item of state.sessions.values()) {
    item.element.classList.toggle("hidden", item.id !== id);
    item.fileElement.classList.toggle("hidden", item.id !== id);
  }

  const opsEnabled = supportsOps(session);
  const linuxOps = supportsLinuxOps(session);
  const hasSftp = supportsSftp(session);
  $("#session-mode-switcher").classList.toggle("hidden", !opsEnabled);
  document
    .querySelector<HTMLButtonElement>('[data-session-mode="dual"]')
    ?.classList.toggle("hidden", !hasSftp);
  $("#panel-toggles-group").classList.toggle("hidden", !linuxOps);
  $("#toggle-files").classList.toggle("hidden", !hasSftp);
  $("#metrics-panel").classList.toggle("hidden", !linuxOps || !$("#toggle-metrics").classList.contains("active"));
  $("#metrics-resizer").classList.toggle("hidden", !linuxOps || !$("#toggle-metrics").classList.contains("active"));
  $("#files-panel").classList.toggle("hidden", !hasSftp || !$("#toggle-files").classList.contains("active"));
  $("#files-resizer").classList.toggle("hidden", !hasSftp || !$("#toggle-files").classList.contains("active"));

  $("#metrics-content").replaceWith(session.metricsElement);
  $<HTMLInputElement>("#remote-path").value = session.path || "/";
  $("#session-title").textContent = session.profile.name;
  updateSessionAddress(session);
  updateSessionBadge(session.status);
  updateReconnectUI(session);

  setGlobalStatus(
    session.status === "connected"
      ? t("common.connected")
      : session.status === "closed"
        ? t("common.sessionClosed")
        : t("common.connectingProgress"),
  );

  setSessionMode(session.mode);
  if (linuxOps && session.status === "connected") {
    if (hasSftp) {
      void loadDirectory(session.id, session.path);
    }
    startMetrics(session);
  }
  renderTabs();
  onSessionsChange();
}

function attachTerminalInteractions(session: Session): void {
  const { terminal } = session;

  // xterm also emits focus reports and device replies through onData.
  let keyData: string | undefined;
  terminal.onKey(({ key }) => { keyData = key; });
  terminal.onData(data => {
    const fromKey = keyData === data;
    keyData = undefined;
    if (!fromKey && isTerminalReply(data)) {
      if (session.status === "connected") void sendTerminalReply(session, data).catch(error => notify(friendlyError(error), true));
      return;
    }
    if (session.status !== "connected") return;
    trackTerminalInput(session, data);
    void sendSessionInput(session, data).catch(error => notify(friendlyError(error), true));
  });

  terminal.onResize(size => {
    if (session.status !== "connected") return;
    const prev = resizeTimers.get(session.id);
    if (prev !== undefined) window.clearTimeout(prev);
    const timer = window.setTimeout(() => {
      resizeTimers.delete(session.id);
      if (session.status === "connected") {
        void api.terminalResize(session.id, size.cols, size.rows).catch(() => undefined);
      }
    }, 40);
    resizeTimers.set(session.id, timer);
  });

  terminal.onSelectionChange(() => {
    if (!state.workbench.settings.copy_on_select) return;
    const text = terminal.getSelection();
    if (text) {
      void navigator.clipboard?.writeText(text).catch(() => undefined);
    }
  });

  terminal.attachCustomKeyEventHandler(event => {
    if (event.type !== "keydown") return true;
    const ctrl = event.ctrlKey || event.metaKey;
    const lower = event.key.toLowerCase();

    if (ctrl && event.shiftKey && lower === "c") {
      const selected = terminal.getSelection();
      if (selected) {
        void navigator.clipboard?.writeText(selected).catch(() => undefined);
      }
      return false;
    }

    if (ctrl && event.shiftKey && lower === "v") {
      event.preventDefault();
      void pasteClipboard(session).catch(() => undefined);
      return false;
    }

    if (ctrl && (event.key === "=" || event.key === "+")) {
      event.preventDefault();
      adjustTerminalFontSize(1);
      return false;
    }

    if (ctrl && event.key === "-") {
      event.preventDefault();
      adjustTerminalFontSize(-1);
      return false;
    }

    if (
      event.key === "F1" ||
      (event.altKey && !ctrl && /^[1-9]$/.test(event.key)) ||
      (ctrl &&
        (event.key === "Tab" ||
          ["n", "b", "e", "m", "h", "k", "f", "w", ",", "/"].includes(lower) ||
          (event.shiftKey && lower === "l") ||
          (!event.shiftKey && /^[1-9]$/.test(event.key))))
    ) {
      return false;
    }

    return true;
  });

  session.element.addEventListener("contextmenu", event => {
    if (!state.workbench.settings.right_click_paste) return;
    event.preventDefault();
    const selected = terminal.getSelection();
    if (selected) {
      void navigator.clipboard
        ?.writeText(selected)
        .then(() => {
          terminal.clearSelection();
          notify(t("term.copiedSelection"));
        })
        .catch(() => undefined);
      return;
    }
    if (session.status !== "connected") return;
    void pasteClipboard(session).catch(() => undefined);
  });
}

function buildSessionInstance(
  id: string,
  profile: Connection,
  kind: "ssh" | "local",
  localShell?: LocalShellKind,
  localElevated = false,
  isDockerExec = false,
): Session {
  const settings = state.workbench.settings;
  const terminal = new Terminal({
    cursorBlink: true,
    fontFamily: settings.font_family,
    fontSize: settings.font_size,
    fontWeight: "normal",
    fontWeightBold: "600",
    lineHeight: 1.2,
    minimumContrastRatio: 4.5,
    scrollback: 4000,
    theme: resolveTerminalTheme(settings.theme),
  });
  const fit = new FitAddon();
  terminal.loadAddon(fit);

  const element = document.createElement("div");
  element.className = "terminal-host";
  $("#terminal-panel").append(element);
  terminal.open(element);
  try {
    const webgl = new WebglAddon();
    webgl.onContextLoss(() => webgl.dispose());
    terminal.loadAddon(webgl);
  } catch {
    // Fallback to default renderer when WebGL context is unavailable
  }

  const fileElement = document.createElement("div");
  fileElement.className = "file-container hidden";
  fileElement.innerHTML = `
    <div class="file-labels"><span>${escapeHtml(t("common.name"))}</span><span>${escapeHtml(t("common.size"))}</span></div>
    <div class="file-list"><div class="empty-files">${escapeHtml(t("files.preparing"))}</div></div>
  `;
  $("#file-containers").append(fileElement);

  const metricsElement = document.createElement("div");
  metricsElement.id = "metrics-content";
  metricsElement.className = "metrics-content";
  metricsElement.innerHTML = `<p class="metrics-placeholder">${escapeHtml(t("metrics.placeholderLoading"))}</p>`;

  const session: Session = {
    id,
    kind,
    localShell,
    localElevated,
    isDockerExec,
    profile,
    terminal,
    fit,
    element,
    fileElement,
    metricsElement,
    status: "connected",
    path: "",
    localPath: "",
    view: "terminal",
    mode: "terminal",
    opsTab: kind === "local" && localShell !== "wsl" ? "ports" : "trends",
    loadingFiles: false,
    filesLoaded: false,
    directoryRequest: 0,
    refreshingMetrics: false,
    manualClose: false,
    reconnectAttempts: 0,
    reconnectGeneration: 0,
    inputBuffer: "",
    recentOutputTail: "",
  };

  attachTerminalInteractions(session);
  state.sessions.set(id, session);

  consumePendingEvents(session);

  return session;
}

function consumePendingEvents(session: Session): void {
  for (const bytes of state.pendingOutput.get(session.id) ?? []) {
    writeChunkWithHistory(session, bytes);
  }
  state.pendingOutput.delete(session.id);
  if (pendingClosed.delete(session.id)) {
    session.status = "closed";
    scheduleAutoReconnect(session);
  }
}

export function createSession(id: string, profile: Connection): void {
  const session = buildSessionInstance(id, profile, "ssh");
  activateSession(id);
  requestAnimationFrame(() => {
    syncTerminalSize(session);
    session.terminal.focus();
  });
  window.setTimeout(() => syncTerminalSize(session), 150);
}

export async function openLocalTerminalSession(
  kind: LocalShellKind,
  elevated = false,
): Promise<void> {
  const effectiveElevated = state.isElevated || elevated;
  const labelMap: Record<LocalShellKind, string> = {
    power_shell: t("session.localPwsh"),
    cmd: t("session.localCmd"),
    wsl: t("session.localWsl"),
  };
  try {
    const id = await api.openLocalTerminal(kind, effectiveElevated);
    const profile: Connection = {
      id: `local-profile-${kind}`,
      name: labelMap[kind],
      host: "localhost",
      port: 0,
      username: "local",
      auth: "password",
      private_key_path: null,
    };
    const session = buildSessionInstance(id, profile, "local", kind, effectiveElevated);
    activateSession(id);
    requestAnimationFrame(() => {
      syncTerminalSize(session);
      session.terminal.focus();
    });
    window.setTimeout(() => syncTerminalSize(session), 150);
  } catch (error) {
    notify(friendlyError(error), true);
  }
}

export async function openDockerExecSession(
  parent: Session,
  containerId: string,
  containerName: string,
): Promise<void> {
  const distro = isWslSession(parent) ? parent.wslDistro : undefined;
  try {
    const id = await api.openDockerExec(parent.id, containerId, distro);
    const profile: Connection = {
      ...parent.profile,
      name: containerName || containerId,
    };
    const session = buildSessionInstance(
      id,
      profile,
      parent.kind,
      parent.localShell,
      false,
      true,
    );
    session.wslDistro = distro;
    activateSession(id);
    requestAnimationFrame(() => {
      syncTerminalSize(session);
      session.terminal.focus();
    });
    window.setTimeout(() => syncTerminalSize(session), 150);
  } catch (error) {
    notify(friendlyError(error), true);
  }
}

function cancelAutoReconnect(session: Session): void {
  if (session.reconnectTimer !== undefined) {
    window.clearTimeout(session.reconnectTimer);
    session.reconnectTimer = undefined;
  }
  if (state.activeId === session.id) {
    $("#reconnect-banner").classList.add("hidden");
  }
}

async function performReconnect(session: Session): Promise<void> {
  if (
    session.kind === "local" || session.isDockerExec || session.manualClose ||
    session.status !== "closed" || state.sessions.get(session.id) !== session
  ) return;

  if (session.reconnectController || session.status !== "closed") return;
  const oldId = session.id;
  const controller = new AbortController();
  session.reconnectController = controller;
  const profile = state.connections.get(session.profile.id) ?? session.profile;
  session.status = "connecting";
  const attempt = ++session.reconnectGeneration;
  const isCurrent = () =>
    !controller.signal.aborted &&
    session.reconnectGeneration === attempt &&
    state.sessions.get(oldId) === session;
  renderTabs();
  onSessionsChange();
  if (state.activeId === session.id) {
    updateSessionBadge("connecting");
    updateReconnectUI(session);
    setGlobalStatus(t("common.connectingProgress"));
  }

  try {
    const newId = await connectSsh(profile, controller.signal);
    if (!isCurrent()) {
      await api.disconnect(newId).catch(() => undefined);
      state.pendingOutput.delete(newId);
      pendingClosed.delete(newId);
      return;
    }
    session.profile = profile;
    state.sessions.delete(oldId);
    const oldCpu = state.cpuHistory.get(oldId);
    if (oldCpu) {
      state.cpuHistory.set(newId, oldCpu);
      state.cpuHistory.delete(oldId);
    }
    const oldSeries = state.metricsSeries.get(oldId);
    if (oldSeries) {
      state.metricsSeries.set(newId, oldSeries);
      state.metricsSeries.delete(oldId);
    }
    const oldPeaks = state.metricsPeaks.get(oldId);
    if (oldPeaks) {
      state.metricsPeaks.set(newId, oldPeaks);
      state.metricsPeaks.delete(oldId);
    }
    state.networkHistory.delete(oldId);

    session.id = newId;
    session.recentOutputTail = "";
    session.inputBuffer = "";
    session.inputLineEdited = false;
    session.lastHistoryEntryId = undefined;
    session.status = "connected";
    cancelAutoReconnect(session);
    state.sessions.set(newId, session);
    if (state.activeId === oldId) {
      state.activeId = newId;
    }

    consumePendingEvents(session);
    if (session.status !== "connected") {
      if (state.activeId === newId) activateSession(newId);
      renderTabs();
      onSessionsChange();
      return;
    }
    session.reconnectAttempts = 0;

    session.terminal.write(`\r\n\x1b[32m${t("reconnect.termSuccess")}\x1b[0m\r\n`);
    syncTerminalSize(session);

    if (state.activeId === newId) {
      updateSessionBadge("connected");
      updateReconnectUI(session);
      setGlobalStatus(t("common.reconnected"));
    }
    void loadDirectory(newId, session.path);
    startMetrics(session);
    renderTabs();
    onSessionsChange();
    notify(t("reconnect.notifySuccess", { name: session.profile.name }));
  } catch (error) {
    if (!isCurrent()) return;
    session.status = "closed";
    const code = getErrorCode(error);
    const msg = friendlyError(error);
    session.terminal.write(`\r\n\x1b[31m${t("reconnect.termFail", { msg })}\x1b[0m\r\n`);
    if (controller.signal.aborted || (code && !["ssh", "io"].includes(code))) {
      cancelAutoReconnect(session);
    } else {
      scheduleAutoReconnect(session);
    }
    if (state.activeId === oldId) {
      updateSessionBadge("closed");
      updateReconnectUI(session);
      setGlobalStatus(t("common.sessionClosed"));
    }
    renderTabs();
    onSessionsChange();
  } finally {
    if (session.reconnectController === controller) {
      session.reconnectController = undefined;
    }
  }
}

function scheduleAutoReconnect(session: Session): void {
  if (session.kind === "local" || session.isDockerExec || session.reconnectTimer !== undefined) return;
  const meta = getConnectionMeta(session.profile.id);
  const autoEnabled = meta.auto_reconnect ?? state.workbench.settings.auto_reconnect;
  const maxAttempts = state.workbench.settings.reconnect_max_attempts;

  if (session.manualClose || !autoEnabled || session.reconnectAttempts >= maxAttempts) {
    cancelAutoReconnect(session);
    return;
  }

  session.reconnectAttempts += 1;
  const delaySec = Math.min(16, 2 ** session.reconnectAttempts);
  session.terminal.write(
    `\r\n\x1b[33m${t("reconnect.termAttempt", {
      delay: delaySec,
      attempt: session.reconnectAttempts,
      max: maxAttempts,
    })}\x1b[0m\r\n`,
  );

  session.reconnectTimer = window.setTimeout(() => {
    session.reconnectTimer = undefined;
    void performReconnect(session);
  }, delaySec * 1000);
}

export async function disconnectSession(id: string): Promise<void> {
  const session = state.sessions.get(id);
  if (!session) return;

  session.manualClose = true;
  session.reconnectGeneration += 1;
  checkBroadcast();
  session.reconnectController?.abort();
  cancelAutoReconnect(session);

  try {
    if (session.status === "connected") {
      await api.disconnect(id);
    }
  } catch (error) {
    if (getErrorCode(error) !== "session_not_found") {
      session.manualClose = false;
      notify(friendlyError(error), true);
      return;
    }
  }

  if (session.metricsTimer !== undefined) {
    window.clearInterval(session.metricsTimer);
  }
  const resizeTimer = resizeTimers.get(id);
  if (resizeTimer !== undefined) {
    window.clearTimeout(resizeTimer);
    resizeTimers.delete(id);
  }
  queuedWrites.delete(id);
  session.terminal.dispose();
  session.element.remove();
  session.fileElement.remove();
  state.sessions.delete(id);
  state.cpuHistory.delete(id);
  state.networkHistory.delete(id);
  state.metricsSeries.delete(id);
  state.metricsPeaks.delete(id);

  if (state.activeId === id) {
    state.activeId = state.sessions.keys().next().value ?? null;
    if (state.activeId) {
      activateSession(state.activeId);
    }
  }
  if (!state.sessions.size) {
    $("#session-view").classList.add("hidden");
    $("#welcome").classList.remove("hidden");
    $("#metrics-content").innerHTML = `<p class="metrics-placeholder">${escapeHtml(t("metrics.placeholder"))}</p>`;
    setGlobalStatus(t("common.ready"));
  }
  renderTabs();
  onSessionsChange();
}

export function cycleSessionTab(direction: -1 | 1): void {
  const ids = [...state.sessions.keys()];
  if (ids.length < 2 || !state.activeId) return;
  const idx = ids.indexOf(state.activeId);
  const nextIdx = (idx + direction + ids.length) % ids.length;
  activateSession(ids[nextIdx]);
}

export function activateSessionByIndex(index: number): void {
  const ids = [...state.sessions.keys()];
  if (index >= 0 && index < ids.length) {
    activateSession(ids[index]);
  }
}

export async function initSessions(notifyConnectionsChanged: () => void): Promise<void> {
  onSessionsChange = notifyConnectionsChanged;
  onLanguageChange(() => {
    renderTabs();
    const active = getActiveSession();
    if (active) {
      updateSessionBadge(active.status);
      updateSessionAddress(active);
      setGlobalStatus(
        active.status === "connected"
          ? t("common.connected")
          : active.status === "closed"
            ? t("common.sessionClosed")
            : t("common.connectingProgress"),
      );
    } else {
      setGlobalStatus(t("common.ready"));
    }
  });

  document.querySelectorAll<HTMLButtonElement>("[data-session-mode]").forEach(btn =>
    btn.addEventListener("click", () => {
      setSessionMode(btn.dataset.sessionMode as SessionMode);
    }),
  );

  $("#tabbar").addEventListener("click", event => {
    const target = event.target as HTMLElement;
    const closeBtn = target.closest<HTMLButtonElement>("[data-close]");
    if (closeBtn) {
      void disconnectSession(closeBtn.dataset.close!);
      return;
    }
    const activateBtn = target.closest<HTMLButtonElement>("[data-activate]");
    if (activateBtn) {
      activateSession(activateBtn.dataset.activate!);
    }
  });

  $("#disconnect").addEventListener("click", () => {
    if (state.activeId) void disconnectSession(state.activeId);
  });

  $("#reconnect-btn").addEventListener("click", () => {
    const session = getActiveSession();
    if (!session || session.status !== "closed") return;
    session.manualClose = false;
    session.reconnectAttempts = 0;
    cancelAutoReconnect(session);
    void performReconnect(session);
  });

  $("#reconnect-now").addEventListener("click", () => {
    const session = getActiveSession();
    if (!session || session.status !== "closed") return;
    session.manualClose = false;
    cancelAutoReconnect(session);
    void performReconnect(session);
  });

  $("#reconnect-cancel").addEventListener("click", () => {
    const session = getActiveSession();
    if (!session) return;
    session.manualClose = true;
    session.reconnectController?.abort();
    session.reconnectGeneration++;
    session.status = "closed";
    cancelAutoReconnect(session);
    updateSessionBadge("closed");
    renderTabs();
    onSessionsChange();
    setGlobalStatus(t("common.sessionClosed"));
    updateReconnectUI(session);
    notify(t("reconnect.stopped"));
  });

  let fitRaf = 0;
  new ResizeObserver(() => {
    if (fitRaf) return;
    fitRaf = requestAnimationFrame(() => {
      fitRaf = 0;
      const session = getActiveSession();
      if (session?.mode === "terminal" && session?.view === "terminal") {
        session.fit.fit();
      }
    });
  }).observe($("#terminal-panel"));

  new ResizeObserver(entries => {
    const width = entries[0]?.contentRect.width ?? 0;
    const files = $("#files-panel");
    const workspace = $("#session-workspace");
    const session = getActiveSession();
    if (!session || session.kind === "local") return;

    const previousWidth = Number(workspace.dataset.width ?? 0);
    workspace.dataset.width = String(width);
    if (previousWidth === width) return;

    if (width < 820 && !files.classList.contains("hidden")) {
      files.dataset.autoHidden = "true";
      toggleFilesPanel();
    } else if (width >= 980 && files.dataset.autoHidden === "true") {
      delete files.dataset.autoHidden;
      toggleFilesPanel();
    }
  }).observe($("#session-workspace"));

  await onSessionEvent(payload => {
    const session = state.sessions.get(payload.session_id);
    if (!session) {
      if (payload.kind === "output") {
        const bytes = decodeBase64Bytes(payload.data);
        const pending = state.pendingOutput.get(payload.session_id) ?? [];
        if (pending.length < 512) pending.push(bytes);
        state.pendingOutput.set(payload.session_id, pending);
      } else if (payload.status === "closed") {
        const id = payload.session_id;
        pendingClosed.add(id);
        window.setTimeout(() => {
          pendingClosed.delete(id);
          state.pendingOutput.delete(id);
        }, 30000);
      }
      return;
    }

    if (payload.kind === "output") {
      enqueueTerminalWrite(session, decodeBase64Bytes(payload.data));
      return;
    }

    if (session.reconnectController && payload.status === "closed") return;
    if (session.status === payload.status) return;
    session.status = payload.status;
    if (payload.status === "closed") {
      if (session.metricsTimer !== undefined) {
        window.clearInterval(session.metricsTimer);
        session.metricsTimer = undefined;
      }
      if (!session.manualClose && session.kind === "ssh" && !session.isDockerExec) {
        scheduleAutoReconnect(session);
      }
    }
    if (payload.message) notify(payload.message);
    if (state.activeId === session.id) {
      updateSessionBadge(payload.status);
      updateReconnectUI(session);
      setGlobalStatus(
        payload.status === "connected"
          ? t("common.connected")
          : payload.status === "closed"
            ? t("common.sessionClosed")
            : t("common.connectingProgress"),
      );
    }
    renderTabs();
    onSessionsChange();
  });

  await onSessionWarning(message => notify(message, true));

  void clearTerminal;
  void openTerminalSearch;
}
