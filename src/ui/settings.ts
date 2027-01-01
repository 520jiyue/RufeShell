import { api } from "../api.ts";
import {
  DEFAULT_BROADCAST_IDLE_MINUTES,
  normalizeBroadcastIdleMinutes,
} from "../broadcastSettings.ts";
import { getLanguage, LANGUAGE_OPTIONS, onLanguageChange, setLanguage, t } from "../i18n/index.ts";
import { flushWorkbenchState, getActiveSession, persistWorkbenchState, state } from "../state.ts";
import { applyAppTheme, FONT_PRESETS, getFontLabel, getThemeLabel, resolveFontPresetValue, TERMINAL_THEMES } from "../themes.ts";
import { $, escapeHtml, notify } from "../utils.ts";
import { setSelectDisabled, setSelectValue } from "./selects.ts";
import { syncLocalAdminToggle } from "./connections.ts";
import { fetchAndRenderMetrics, restartAllMetricsTimers } from "./metrics.ts";
import { applySettingsToAllTerminals } from "./terminalTools.ts";
import { openUpdaterDialog } from "./updater.ts";
import { refreshBroadcastTimeout } from "./broadcast.ts";

function readSettingsSelects() {
  return {
    language: $<HTMLSelectElement>("#setting-language").value,
    font_family: $<HTMLSelectElement>("#setting-font-family").value,
    theme: $<HTMLSelectElement>("#setting-theme").value,
    close_action: $<HTMLSelectElement>("#setting-close-action").value || "ask",
    local_shell_privilege: $<HTMLSelectElement>("#setting-local-privilege").value || "ask",
  };
}

function populateSettingsSelects(s: ReturnType<typeof readSettingsSelects>): void {
  const langSelect = $<HTMLSelectElement>("#setting-language");
  const currentLang = s.language || "zh-CN";
  langSelect.innerHTML = LANGUAGE_OPTIONS.map(
    item => `<option value="${item.id}">${escapeHtml(item.label)}</option>`,
  ).join("");
  setSelectValue(langSelect, currentLang);

  const fontSelect = $<HTMLSelectElement>("#setting-font-family");
  const currentFont = s.font_family;
  fontSelect.innerHTML = FONT_PRESETS.map(
    item => `<option value='${escapeHtml(item.value)}'>${escapeHtml(getFontLabel(item))}</option>`,
  ).join("");
  setSelectValue(fontSelect, resolveFontPresetValue(currentFont));

  const themeSelect = $<HTMLSelectElement>("#setting-theme");
  const currentTheme = s.theme;
  themeSelect.innerHTML = TERMINAL_THEMES.map(
    item => `<option value="${item.id}">${escapeHtml(getThemeLabel(item))}</option>`,
  ).join("");
  setSelectValue(themeSelect, currentTheme);

  const closeActionSelect = $<HTMLSelectElement>("#setting-close-action");
  const currentCloseAction = s.close_action || "ask";
  closeActionSelect.innerHTML = [
    { value: "ask", label: t("settings.closeAsk") },
    { value: "tray", label: t("settings.closeTray") },
    { value: "exit", label: t("settings.closeExit") },
  ]
    .map(item => `<option value="${item.value}">${escapeHtml(item.label)}</option>`)
    .join("");
  setSelectValue(
    closeActionSelect,
    ["ask", "tray", "exit"].includes(currentCloseAction) ? currentCloseAction : "ask",
  );

  const localPrivilegeSelect = $<HTMLSelectElement>("#setting-local-privilege");
  const currentPrivilege = s.local_shell_privilege || "ask";
  localPrivilegeSelect.innerHTML = [
    { value: "ask", label: t("settings.privAsk") },
    { value: "standard", label: t("settings.privStandard") },
    { value: "admin", label: t("settings.privAdmin") },
  ]
    .map(item => `<option value="${item.value}">${escapeHtml(item.label)}</option>`)
    .join("");
  setSelectValue(
    localPrivilegeSelect,
    ["ask", "standard", "admin"].includes(currentPrivilege) ? currentPrivilege : "ask",
  );
  setSelectDisabled(localPrivilegeSelect, false);

  const privNote = $<HTMLElement>("#settings-priv-note");
  if (state.isElevated) {
    privNote.textContent = t(
      state.canDeelevate
        ? "settings.privElevatedSwitchHint"
        : "settings.privSystemUacOffHint",
    );
    privNote.classList.remove("hidden");
  } else {
    privNote.textContent = "";
    privNote.classList.add("hidden");
  }
}

export function openSettingsDialog(): void {
  const s = state.workbench.settings;
  populateSettingsSelects(s);

  $<HTMLInputElement>("#setting-font-size").value = String(s.font_size);
  $<HTMLInputElement>("#setting-remember-window").checked = s.remember_window;
  $<HTMLInputElement>("#setting-copy-on-select").checked = s.copy_on_select;
  $<HTMLInputElement>("#setting-right-click-paste").checked = s.right_click_paste;
  $<HTMLInputElement>("#setting-auto-reconnect").checked = s.auto_reconnect;
  $<HTMLInputElement>("#setting-reconnect-max").value = String(s.reconnect_max_attempts);
  $<HTMLInputElement>("#setting-connect-timeout").value = String(s.connect_timeout_secs);
  $<HTMLInputElement>("#setting-edit-backup").checked = s.create_backup_on_edit;
  $<HTMLInputElement>("#setting-transfer-checksum").checked = s.verify_transfer_checksum;
  $<HTMLInputElement>("#setting-auto-updates").checked = s.auto_check_updates ?? true;
  const idleMinutes = normalizeBroadcastIdleMinutes(s.broadcast_idle_minutes);
  $<HTMLInputElement>("#setting-broadcast-idle").value = String(
    idleMinutes ?? DEFAULT_BROADCAST_IDLE_MINUTES,
  );
  $<HTMLInputElement>("#setting-broadcast-idle").disabled = idleMinutes === null;
  $<HTMLInputElement>("#setting-broadcast-idle-off").checked = idleMinutes === null;

  $<HTMLDialogElement>("#settings-dialog").showModal();
}

export function openMetricsSettingsDialog(): void {
  const s = state.workbench.settings;
  setSelectValue(
    $<HTMLSelectElement>("#setting-metrics-interval"),
    String(s.metrics_interval_secs),
  );
  setSelectValue(
    $<HTMLSelectElement>("#setting-metrics-processes"),
    String(s.metrics_process_limit),
  );
  $<HTMLInputElement>("#setting-metrics-warn").value = String(s.metrics_warn_percent);
  $<HTMLInputElement>("#setting-metrics-danger").value = String(s.metrics_danger_percent);

  $<HTMLInputElement>("#setting-vis-cpu").checked = s.metrics_visible.cpu;
  $<HTMLInputElement>("#setting-vis-memory").checked = s.metrics_visible.memory;
  $<HTMLInputElement>("#setting-vis-swap").checked = s.metrics_visible.swap;
  $<HTMLInputElement>("#setting-vis-network").checked = s.metrics_visible.network;
  $<HTMLInputElement>("#setting-vis-disk").checked = s.metrics_visible.disk;
  $<HTMLInputElement>("#setting-vis-processes").checked = s.metrics_visible.processes;
  $<HTMLInputElement>("#setting-vis-mounts").checked = s.metrics_visible.mounts;

  $<HTMLDialogElement>("#metrics-settings-dialog").showModal();
}

export function adjustTerminalFontSize(delta: number): void {
  const next = Math.max(11, Math.min(24, state.workbench.settings.font_size + delta));
  if (next === state.workbench.settings.font_size) return;
  state.workbench.settings.font_size = next;
  applySettingsToAllTerminals();
  void persistWorkbenchState();
  notify(t("term.fontSizeToast", { size: next }));
}

export function initSettingsUI(): void {
  $("#open-settings").addEventListener("click", openSettingsDialog);
  $("#settings-check-update-btn").addEventListener("click", () => openUpdaterDialog(true));

  const dialog = $<HTMLDialogElement>("#settings-dialog");
  const metricsDialog = $<HTMLDialogElement>("#metrics-settings-dialog");
  const themeSelect = $<HTMLSelectElement>("#setting-theme");
  const languageSelect = $<HTMLSelectElement>("#setting-language");
  const idleInput = $<HTMLInputElement>("#setting-broadcast-idle");
  const idleOff = $<HTMLInputElement>("#setting-broadcast-idle-off");

  themeSelect.addEventListener("change", () => {
    applyAppTheme(themeSelect.value);
  });

  languageSelect.addEventListener("change", () => {
    setLanguage(languageSelect.value, true);
  });
  idleOff.addEventListener("change", () => {
    idleInput.disabled = idleOff.checked;
    if (!idleOff.checked && !idleInput.value) {
      idleInput.value = String(DEFAULT_BROADCAST_IDLE_MINUTES);
    }
  });

  onLanguageChange(() => {
    if (dialog.open) {
      populateSettingsSelects(readSettingsSelects());
    }
  });

  dialog.addEventListener("close", () => {
    const saved = state.workbench.settings;
    if (themeSelect.value !== saved.theme) applyAppTheme(saved.theme);
    if (getLanguage() !== saved.language) setLanguage(saved.language, true);
  });

  $("#settings-form").addEventListener("submit", event => {
    event.preventDefault();
    const selections = readSettingsSelects();
    const nextLang = setLanguage(selections.language, false);

    state.workbench.settings = {
      ...state.workbench.settings,
      ...selections,
      language: nextLang,
      remember_window: $<HTMLInputElement>("#setting-remember-window").checked,
      font_size: Math.max(11, Math.min(24, Number($<HTMLInputElement>("#setting-font-size").value) || 14)),
      copy_on_select: $<HTMLInputElement>("#setting-copy-on-select").checked,
      right_click_paste: $<HTMLInputElement>("#setting-right-click-paste").checked,
      auto_reconnect: $<HTMLInputElement>("#setting-auto-reconnect").checked,
      reconnect_max_attempts: Math.max(1, Math.min(10, Number($<HTMLInputElement>("#setting-reconnect-max").value) || 3)),
      connect_timeout_secs: Math.max(3, Math.min(120, Number($<HTMLInputElement>("#setting-connect-timeout").value) || 15)),
      create_backup_on_edit: $<HTMLInputElement>("#setting-edit-backup").checked,
      verify_transfer_checksum: $<HTMLInputElement>("#setting-transfer-checksum").checked,
      auto_check_updates: $<HTMLInputElement>("#setting-auto-updates").checked,
      broadcast_idle_minutes: idleOff.checked
        ? null
        : normalizeBroadcastIdleMinutes(idleInput.value),
    };

    setLanguage(nextLang, true);
    void api.syncTrayLanguage(nextLang).catch(() => undefined);
    syncLocalAdminToggle();
    applySettingsToAllTerminals();
    refreshBroadcastTimeout();
    void flushWorkbenchState();
    dialog.close();
    notify(t("settings.saved"));
  });

  $("#metrics-settings-form").addEventListener("submit", event => {
    event.preventDefault();
    const warn = Math.max(40, Math.min(95, Number($<HTMLInputElement>("#setting-metrics-warn").value) || 75));
    const danger = Math.max(warn + 1, Math.min(99, Number($<HTMLInputElement>("#setting-metrics-danger").value) || 90));

    state.workbench.settings = {
      ...state.workbench.settings,
      metrics_interval_secs: Math.max(1, Math.min(60, Number($<HTMLSelectElement>("#setting-metrics-interval").value) || 2)),
      metrics_process_limit: Math.max(1, Math.min(12, Number($<HTMLSelectElement>("#setting-metrics-processes").value) || 6)),
      metrics_warn_percent: warn,
      metrics_danger_percent: danger,
      metrics_visible: {
        cpu: $<HTMLInputElement>("#setting-vis-cpu").checked,
        memory: $<HTMLInputElement>("#setting-vis-memory").checked,
        swap: $<HTMLInputElement>("#setting-vis-swap").checked,
        network: $<HTMLInputElement>("#setting-vis-network").checked,
        disk: $<HTMLInputElement>("#setting-vis-disk").checked,
        processes: $<HTMLInputElement>("#setting-vis-processes").checked,
        mounts: $<HTMLInputElement>("#setting-vis-mounts").checked,
      },
    };

    restartAllMetricsTimers();
    void persistWorkbenchState();
    metricsDialog.close();
    notify(t("metricsSet.saved"));
  });

  $("#metrics-expand-all-btn").addEventListener("click", () => {
    state.workbench.settings.metrics_collapsed = [];
    void persistWorkbenchState();
    const active = getActiveSession();
    if (active && active.kind === "ssh" && active.status === "connected") {
      void fetchAndRenderMetrics(active);
    }
    notify(t("metricsSet.expandedAll"));
  });
}
