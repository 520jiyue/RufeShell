import "@xterm/xterm/css/xterm.css";
import "./styles/tokens.css";
import "./styles/layout.css";
import "./styles/session.css";
import "./styles/dialogs.css";

import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, friendlyError, hasTauriRuntime, onCloseRequested } from "./api.ts";
import { getLanguage, onLanguageChange, t } from "./i18n/index.ts";
import { icon } from "./icons.ts";
import { flushWorkbenchState, getActiveSession, loadWorkbenchState, state } from "./state.ts";
import { $, notify } from "./utils.ts";
import { mountShell } from "./ui/shell.ts";
import { initDialogs, openConnectionDialog } from "./ui/dialogs.ts";
import { initMetricsPanel, setMetricsCustomizeHandler } from "./ui/metrics.ts";
import { initFilesPanel, loadDirectory, setDualPaneOpenHandler, toggleFilesPanel } from "./ui/files.ts";
import { initTransfersUI, setTransferCompleteCallback } from "./ui/transfers.ts";
import { initDualFilesUI, refreshDualPane } from "./ui/dualFiles.ts";
import { initOpsUI, setDockerExecHandler } from "./ui/ops.ts";
import {
  activateSessionByIndex,
  cycleSessionTab,
  disconnectSession,
  initSessions,
  openDockerExecSession,
  setSessionMode,
} from "./ui/sessions.ts";
import {
  initConnections,
  loadConnections,
  renderConnections,
  syncConnectionStatuses,
  toggleSidebar,
} from "./ui/connections.ts";
import { initHistoryUI, openHistoryDialog, setHistorySendHandler } from "./ui/history.ts";
import {
  handleSnippetShortcut,
  initSnippetsUI,
  openSnippetsDialog,
  setSnippetSendHandler,
} from "./ui/snippets.ts";
import {
  clearTerminal,
  initTerminalTools,
  openTerminalSearch,
  sendCommandToSession,
} from "./ui/terminalTools.ts";
import { initSettingsUI, openMetricsSettingsDialog, openSettingsDialog } from "./ui/settings.ts";
import { initCustomSelects } from "./ui/selects.ts";
import { applyPersistedLayout, initLayoutPersistence } from "./ui/layout.ts";
import { initShortcuts, openShortcutsDialog } from "./ui/shortcuts.ts";
import { initUpdaterUI } from "./ui/updater.ts";

function openCloseConfirmDialog(): void {
  const dialog = $<HTMLDialogElement>("#close-confirm-dialog");
  if (dialog.open) return;
  $<HTMLInputElement>("#close-confirm-remember").checked = false;
  dialog.showModal();
}

async function executeCloseAction(
  action: "tray" | "exit",
  remember: boolean,
  win?: ReturnType<typeof getCurrentWindow>,
): Promise<void> {
  if (remember) {
    state.workbench.settings.close_action = action;
    await flushWorkbenchState();
  }
  const dialog = $<HTMLDialogElement>("#close-confirm-dialog");
  if (dialog.open) dialog.close();

  if (action === "tray") {
    try {
      await api.hideToTray();
    } catch {
      await win?.minimize().catch(() => undefined);
      notify(t("closeDialog.minimizedToast"));
    }
    return;
  }

  try {
    await api.exitApp();
  } catch {
    await win?.close().catch(() => undefined);
  }
}

function initWindowControls(): void {
  const maxBtn = $<HTMLButtonElement>("#win-maximize");
  let appWindow: ReturnType<typeof getCurrentWindow> | undefined;

  const syncMaxIcon = async (win: ReturnType<typeof getCurrentWindow>) => {
    try {
      const maximized = await win.isMaximized();
      maxBtn.innerHTML = icon(maximized ? "winRestore" : "winMax");
      maxBtn.title = t(maximized ? "titlebar.restore" : "titlebar.maximize");
    } catch {
      // Ignore in non-Tauri preview
    }
  };

  try {
    const win = getCurrentWindow();
    appWindow = win;
    void syncMaxIcon(win);

    $("#win-minimize").addEventListener("click", () => {
      void win.minimize().catch(() => undefined);
    });
    maxBtn.addEventListener("click", () => {
      void win.toggleMaximize().then(() => syncMaxIcon(win)).catch(() => undefined);
    });
    $("#titlebar-drag-spacer").addEventListener("dblclick", () => {
      void win.toggleMaximize().then(() => syncMaxIcon(win)).catch(() => undefined);
    });
    void onCloseRequested(() => openCloseConfirmDialog()).catch(() => undefined);
  } catch {
    // Non-Tauri browser preview
  }

  $("#win-close").addEventListener("click", () => {
    const mode = state.workbench.settings.close_action;
    if (mode === "tray" || mode === "exit") {
      void executeCloseAction(mode, false, appWindow);
      return;
    }
    openCloseConfirmDialog();
  });

  $("#close-action-tray").addEventListener("click", () => {
    const remember = $<HTMLInputElement>("#close-confirm-remember").checked;
    void executeCloseAction("tray", remember, appWindow);
  });

  $("#close-action-exit").addEventListener("click", () => {
    const remember = $<HTMLInputElement>("#close-confirm-remember").checked;
    void executeCloseAction("exit", remember, appWindow);
  });
}

function syncAdminLaunchButton(): void {
  const btn = $<HTMLButtonElement>("#admin-launch-btn");
  const label = $<HTMLSpanElement>("#admin-launch-label");
  btn.classList.toggle("is-elevated", state.isElevated);
  if (!state.isElevated) {
    label.textContent = t("titlebar.adminLaunch");
    btn.title = t("titlebar.adminLaunchTitle");
  } else if (state.canDeelevate) {
    label.textContent = t("titlebar.adminActive");
    btn.title = t("titlebar.adminSwitchStandardTitle");
  } else {
    label.textContent = t("titlebar.adminSystem");
    btn.title = t("titlebar.adminSystemTitle");
  }
}

let pendingElevationAction: "admin" | "standard" = "admin";

function initAdminLaunchControls(): void {
  syncAdminLaunchButton();
  onLanguageChange(syncAdminLaunchButton);

  $("#admin-launch-btn").addEventListener("click", () => {
    const activeCount = state.sessions.size;
    if (!state.isElevated) {
      pendingElevationAction = "admin";
      $("#relaunch-admin-eyebrow").textContent = "UAC ELEVATION";
      $("#relaunch-admin-title").textContent = t("titlebar.adminRelaunchTitle");
      $("#relaunch-admin-desc").textContent =
        activeCount > 0
          ? t("titlebar.adminRelaunchDesc", { count: activeCount })
          : t("titlebar.adminRelaunchZeroDesc");
      $("#confirm-relaunch-admin-btn").textContent = t("titlebar.adminRelaunchBtn");
      $<HTMLDialogElement>("#relaunch-admin-dialog").showModal();
      return;
    }

    if (state.canDeelevate) {
      pendingElevationAction = "standard";
      $("#relaunch-admin-eyebrow").textContent = "STANDARD MODE";
      $("#relaunch-admin-title").textContent = t("titlebar.standardRelaunchTitle");
      $("#relaunch-admin-desc").textContent =
        activeCount > 0
          ? t("titlebar.standardRelaunchDesc", { count: activeCount })
          : t("titlebar.standardRelaunchZeroDesc");
      $("#confirm-relaunch-admin-btn").textContent = t("titlebar.standardRelaunchBtn");
      $<HTMLDialogElement>("#relaunch-admin-dialog").showModal();
      return;
    }

    notify(t("titlebar.adminSystemLockedNotify"));
  });

  $("#confirm-relaunch-admin-btn").addEventListener("click", () => {
    $<HTMLDialogElement>("#relaunch-admin-dialog").close();
    const task =
      pendingElevationAction === "standard"
        ? api.relaunchAsStandard()
        : api.relaunchAsAdmin();
    void task.catch(error => notify(friendlyError(error), true));
  });
}

mountShell();
initCustomSelects();
initWindowControls();
await Promise.all([
  loadWorkbenchState(),
  api
    .elevationStatus()
    .then(status => {
      state.isElevated = status.is_elevated;
      state.uacSplitToken = status.uac_split_token;
      state.canDeelevate = status.can_deelevate;
    })
    .catch(() => undefined),
]);
applyPersistedLayout();
initLayoutPersistence();
initAdminLaunchControls();
void api.syncTrayLanguage(getLanguage()).catch(() => undefined);
onLanguageChange(() => void api.syncTrayLanguage(getLanguage()).catch(() => undefined));

initDialogs({
  onConnectionSaved: renderConnections,
});

setHistorySendHandler(sendCommandToSession);
setSnippetSendHandler(sendCommandToSession);
setMetricsCustomizeHandler(openMetricsSettingsDialog);
setDualPaneOpenHandler(() => setSessionMode("dual"));
setDockerExecHandler((parent, cid, name) => void openDockerExecSession(parent, cid, name));
const refreshDirTimers = new Map<string, number>();
let dualRefreshTimer: number | undefined;
setTransferCompleteCallback((sessionId, direction) => {
  const session = state.sessions.get(sessionId);
  if (!session || session.kind !== "ssh") return;
  if (state.activeId === sessionId && session.mode === "dual") {
    window.clearTimeout(dualRefreshTimer);
    dualRefreshTimer = window.setTimeout(() => {
      if (state.activeId === sessionId && session.mode === "dual") void refreshDualPane(true);
    }, 350);
  }
  if (direction !== "upload") return;
  const prev = refreshDirTimers.get(sessionId);
  if (prev !== undefined) window.clearTimeout(prev);
  refreshDirTimers.set(
    sessionId,
    window.setTimeout(() => {
      refreshDirTimers.delete(sessionId);
      if (state.sessions.get(sessionId) === session && session.mode !== "dual") {
        void loadDirectory(sessionId, session.path);
      }
    }, 350),
  );
});

initConnections();
initMetricsPanel();
await initFilesPanel();
await initTransfersUI();
initDualFilesUI();
initOpsUI();
await initSessions(syncConnectionStatuses);
initHistoryUI();
initSnippetsUI();
initTerminalTools();
initSettingsUI();
initUpdaterUI();

$("#welcome-shortcuts").addEventListener("click", openShortcutsDialog);
$("#quick-history-open").addEventListener("click", openHistoryDialog);
$("#quick-snippets-open").addEventListener("click", openSnippetsDialog);

initShortcuts({
  newConnection: () => openConnectionDialog(),
  closeActiveTab: () => {
    if (state.activeId) void disconnectSession(state.activeId);
  },
  cycleTab: cycleSessionTab,
  activateTabIndex: activateSessionByIndex,
  toggleSidebar,
  toggleFiles: toggleFilesPanel,
  toggleMetrics: () => $("#toggle-metrics").click(),
  openHistory: openHistoryDialog,
  openSnippets: openSnippetsDialog,
  openSearch: openTerminalSearch,
  clearTerminal: () => {
    const session = getActiveSession();
    if (session) clearTerminal(session);
  },
  openSettings: openSettingsDialog,
  handleSnippetShortcut,
});

if (hasTauriRuntime()) {
  try {
    await loadConnections();
  } catch (error) {
    notify(friendlyError(error), true);
  }
} else {
  renderConnections();
}
