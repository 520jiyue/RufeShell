import { api, friendlyError } from "../api.ts";
import { onLanguageChange, t } from "../i18n/index.ts";
import { icon } from "../icons.ts";
import { getActiveSession } from "../state.ts";
import type { DiffStatus, FileDiffEntry, LocalEntry, RemoteEntry } from "../types.ts";
import { $, escapeHtml, formatBytes, notify } from "../utils.ts";
import { clearRows, renderRows } from "./rows.ts";
import { startFileDownload, startFileUploads } from "./transfers.ts";

let currentLocalEntries: LocalEntry[] = [];
let currentRemoteEntries: RemoteEntry[] = [];
let currentDiffs: FileDiffEntry[] | null = null;
let onlyShowDiffs = false;
let paneRequest = 0;

function diffBadge(status: DiffStatus): string {
  switch (status) {
    case "only_local":
      return `<span class="diff-pill only-local">${escapeHtml(t("dual.diffOnlyLocal"))}</span>`;
    case "only_remote":
      return `<span class="diff-pill only-remote">${escapeHtml(t("dual.diffOnlyRemote"))}</span>`;
    case "newer_local":
      return `<span class="diff-pill diff-warn">${escapeHtml(t("dual.diffNewerLocal"))}</span>`;
    case "newer_remote":
      return `<span class="diff-pill diff-warn">${escapeHtml(t("dual.diffNewerRemote"))}</span>`;
    case "size_diff":
      return `<span class="diff-pill diff-warn">${escapeHtml(t("dual.diffSizeDiff"))}</span>`;
    case "same":
      return `<span class="diff-pill same">${escapeHtml(t("dual.diffSame"))}</span>`;
  }
}

function renderDualLists(): void {
  const session = getActiveSession();
  if (!session) return;

  if (currentDiffs) {
    const items = onlyShowDiffs
      ? currentDiffs.filter(item => item.status !== "same")
      : currentDiffs;
    $("#dual-panes-grid").classList.add("hidden");
    $("#dual-diff-view").classList.remove("hidden");
    clearRows($("#dual-local-list"));
    clearRows($("#dual-remote-list"));
    renderRows($("#dual-diff-list"), items, 46, item => {
      const uploadBtn =
        !item.is_dir && item.local_path
          ? `<button type="button" class="icon-button" data-sync-up="${escapeHtml(item.name)}" title="${escapeHtml(t("dual.uploadToRemote"))}">${icon("upload")}</button>`
          : "";
      const downloadBtn =
        !item.is_dir && item.remote_path
          ? `<button type="button" class="icon-button" data-sync-down="${escapeHtml(item.name)}" title="${escapeHtml(t("dual.downloadToLocal"))}">${icon("download")}</button>`
          : "";
      return `
        <div class="dual-diff-row" data-row-key="${escapeHtml(item.name)}">
          <div class="dual-cell">
            <span class="file-icon-badge ${item.is_dir ? "is-dir" : ""}">${icon(item.is_dir ? "folder" : "file")}</span>
            <span class="dual-name">${item.local_path ? escapeHtml(item.name) : "—"}</span>
            <small>${item.local_size !== null && !item.is_dir ? formatBytes(item.local_size) : ""}</small>
          </div>
          <div class="dual-diff-center">
            ${diffBadge(item.status)}
            <div class="dual-sync-btns">${uploadBtn}${downloadBtn}</div>
          </div>
          <div class="dual-cell">
            <span class="file-icon-badge ${item.is_dir ? "is-dir" : ""}">${icon(item.is_dir ? "folder" : "file")}</span>
            <span class="dual-name">${item.remote_path ? escapeHtml(item.name) : "—"}</span>
            <small>${item.remote_size !== null && !item.is_dir ? formatBytes(item.remote_size) : ""}</small>
          </div>
        </div>
      `;
    }, `<div class="empty-drawer">${escapeHtml(t("dual.diffAllSame"))}</div>`);
    return;
  }

  $("#dual-diff-view").classList.add("hidden");
  $("#dual-panes-grid").classList.remove("hidden");

  clearRows($("#dual-diff-list"));
  const renderPane = (side: "local" | "remote", entries: (LocalEntry | RemoteEntry)[]) => {
    const local = side === "local";
    renderRows($(`#dual-${side}-list`), entries, 38, entry => {
      const path = escapeHtml(entry.path);
      const name = escapeHtml(entry.name);
      return `
        <div class="dual-row" data-row-key="${path}" data-${side}-path="${path}" data-dir="${entry.is_dir}" data-name="${name}">
          <button type="button" class="dual-entry-btn ${entry.is_dir ? "is-dir" : ""}" title="${name}">
            <span class="file-icon-badge ${entry.is_dir ? "is-dir" : ""}">${icon(entry.is_dir ? "folder" : "file")}</span>
            <span>${name}</span>
          </button>
          <small>${entry.is_dir ? escapeHtml(t("common.dir")) : formatBytes(entry.size)}</small>
          ${entry.is_dir ? "" : `<button type="button" class="icon-button" data-dual-${local ? "upload" : "download"}="${path}" data-name="${name}" title="${escapeHtml(t(local ? "dual.uploadToRight" : "dual.downloadToLeft"))}">${icon(local ? "upload" : "download")}</button>`}
        </div>`;
    }, `<div class="empty-drawer">${escapeHtml(t(local ? "dual.emptyLocal" : "dual.emptyRemote"))}</div>`);
  };
  renderPane("local", currentLocalEntries);
  renderPane("remote", currentRemoteEntries);
}

export async function refreshDualPane(
  afterTransfer = false,
  destination: { localPath?: string; path?: string } = {},
): Promise<void> {
  const session = getActiveSession();
  if (!session || session.kind !== "ssh" || session.mode !== "dual") return;
  const compare = $<HTMLButtonElement>("#dual-compare-btn");
  if (afterTransfer && compare.disabled) return;
  const request = ++paneRequest;
  const { id } = session;
  const localPath = destination.localPath ?? session.localPath;
  const path = destination.path ?? session.path;
  const localInput = $<HTMLInputElement>("#dual-local-path");
  const remoteInput = $<HTMLInputElement>("#dual-remote-path");
  const isCurrent = () => request === paneRequest && getActiveSession()?.id === id && session.mode === "dual";
  if (!afterTransfer) {
    compare.disabled = true;
    localInput.value = localPath;
    remoteInput.value = path;
    currentLocalEntries = [];
    currentRemoteEntries = [];
    currentDiffs = null;
    renderDualLists();
  }

  try {
    const targetRemote = path || (await api.resolveRemotePath(id, ".").catch(() => "/"));
    const [quick, [resolvedLocal, localEntries], remoteEntries] = await Promise.all([
      api.localQuickPaths(),
      api.listLocalDirectory(localPath),
      api.listDirectory(id, targetRemote),
    ]);
    if (!isCurrent()) return;
    const diffs = currentDiffs ? await api.compareLocalRemote(id, resolvedLocal, targetRemote) : null;
    if (!isCurrent()) return;
    currentDiffs = diffs;
    $("#dual-local-quick").innerHTML =
      `<option value="">${escapeHtml(t("dual.quickPathOpt"))}</option>` +
      quick.map(([label, path]) => `<option value="${escapeHtml(path)}">${escapeHtml(label)}</option>`).join("");

    session.localPath = resolvedLocal;
    localInput.value = resolvedLocal;
    currentLocalEntries = localEntries;

    session.path = targetRemote;
    remoteInput.value = targetRemote;
    currentRemoteEntries = remoteEntries;

    compare.disabled = false;
    renderDualLists();
  } catch (error) {
    if (!isCurrent()) return;
    localInput.value = session.localPath;
    remoteInput.value = session.path;
    notify(friendlyError(error), true);
    // Failed navigation must not leave two empty lists under the last valid paths.
    if (path !== session.path || localPath !== session.localPath) await refreshDualPane();
  }
}

export function initDualFilesUI(): void {
  onLanguageChange(() => {
    const firstOpt = document.querySelector<HTMLOptionElement>("#dual-local-quick option[value='']");
    if (firstOpt) firstOpt.textContent = t("dual.quickPathOpt");
    const session = getActiveSession();
    if (session && session.mode === "dual") renderDualLists();
  });
  $("#dual-local-quick").addEventListener("change", event => {
    const val = (event.target as HTMLSelectElement).value;
    const session = getActiveSession();
    if (val && session) {
      void refreshDualPane(false, { localPath: val });
    }
  });

  $("#dual-local-up").addEventListener("click", () => {
    const session = getActiveSession();
    if (!session) return;
    const parent = session.localPath.replace(/[\\/][^\\/]+[\\/]?$/, "")
      || (session.localPath.startsWith("/") ? "/" : session.localPath);
    void refreshDualPane(false, { localPath: parent.endsWith(":") ? `${parent}\\` : parent });
  });

  $("#dual-remote-up").addEventListener("click", () => {
    const session = getActiveSession();
    if (!session) return;
    const path = session.path.replace(/\/[^/]+\/?$/, "") || "/";
    void refreshDualPane(false, { path });
  });

  $("#dual-local-path").addEventListener("keydown", event => {
    if (event.key === "Enter") {
      const session = getActiveSession();
      if (session) {
        void refreshDualPane(false, { localPath: (event.target as HTMLInputElement).value });
      }
    }
  });

  $("#dual-remote-path").addEventListener("keydown", event => {
    if (event.key === "Enter") {
      const session = getActiveSession();
      if (session) {
        void refreshDualPane(false, { path: (event.target as HTMLInputElement).value });
      }
    }
  });

  $("#dual-refresh-btn").addEventListener("click", () => void refreshDualPane());

  $("#dual-compare-btn").addEventListener("click", async () => {
    const session = getActiveSession();
    if (!session) return;
    const request = ++paneRequest;
    const id = session.id;
    try {
      const diffs = await api.compareLocalRemote(id, session.localPath, session.path);
      if (request !== paneRequest || getActiveSession()?.id !== id || session.mode !== "dual") return;
      currentDiffs = diffs;
      renderDualLists();
      notify(t("dual.compareDone", { count: currentDiffs.length }));
    } catch (error) {
      if (request === paneRequest && getActiveSession()?.id === id) notify(friendlyError(error), true);
    }
  });

  $("#dual-exit-diff-btn").addEventListener("click", () => {
    void refreshDualPane();
  });

  $("#dual-only-diff").addEventListener("change", event => {
    onlyShowDiffs = (event.target as HTMLInputElement).checked;
    if (currentDiffs) renderDualLists();
  });

  $("#dual-sync-up-missing").addEventListener("click", async () => {
    const session = getActiveSession();
    if (!session || !currentDiffs) return;
    const targets = currentDiffs
      .filter(
        d => !d.is_dir && d.local_path && (d.status === "only_local" || d.status === "newer_local" || d.status === "size_diff"),
      )
      .map(d => d.local_path!);
    if (!targets.length) {
      notify(t("dual.noUploadSync"));
      return;
    }
    if (!window.confirm(t("dual.confirmSyncUp", { count: targets.length, path: session.path }))) {
      return;
    }
    await startFileUploads(session, targets, session.path);
  });

  $("#dual-sync-down-missing").addEventListener("click", async () => {
    const session = getActiveSession();
    if (!session || !currentDiffs) return;
    const targets = currentDiffs.filter(
      d => !d.is_dir && d.remote_path && (d.status === "only_remote" || d.status === "newer_remote" || d.status === "size_diff"),
    );
    if (!targets.length) {
      notify(t("dual.noDownloadSync"));
      return;
    }
    if (!window.confirm(t("dual.confirmSyncDown", { count: targets.length, path: session.localPath }))) {
      return;
    }
    const sep = session.localPath.includes("\\") ? "\\" : "/";
    const base = session.localPath.replace(/[\\/]+$/, "");
    for (const item of targets) {
      await startFileDownload(session, item.remote_path!, `${base}${sep}${item.name}`);
    }
  });

  $("#dual-local-list").addEventListener("click", async event => {
    const target = event.target as HTMLElement;
    const session = getActiveSession();
    if (!session) return;

    const up = target.closest<HTMLButtonElement>("[data-dual-upload]");
    if (up) {
      await startFileUploads(session, [up.dataset.dualUpload!], session.path);
      return;
    }

    const row = target.closest<HTMLElement>(".dual-row");
    if (row && row.dataset.dir === "true") {
      await refreshDualPane(false, { localPath: row.dataset.localPath });
    }
  });

  $("#dual-remote-list").addEventListener("click", async event => {
    const target = event.target as HTMLElement;
    const session = getActiveSession();
    if (!session) return;

    const down = target.closest<HTMLButtonElement>("[data-dual-download]");
    if (down) {
      const sep = session.localPath.includes("\\") ? "\\" : "/";
      const base = session.localPath.replace(/[\\/]+$/, "");
      await startFileDownload(session, down.dataset.dualDownload!, `${base}${sep}${down.dataset.name!}`);
      return;
    }

    const row = target.closest<HTMLElement>(".dual-row");
    if (row && row.dataset.dir === "true") {
      await refreshDualPane(false, { path: row.dataset.remotePath });
    }
  });

  $("#dual-diff-list").addEventListener("click", async event => {
    const target = event.target as HTMLElement;
    const session = getActiveSession();
    if (!session || !currentDiffs) return;

    const up = target.closest<HTMLButtonElement>("[data-sync-up]");
    if (up) {
      const item = currentDiffs.find(d => d.name === up.dataset.syncUp);
      if (item?.local_path) {
        await startFileUploads(session, [item.local_path], session.path);
      }
      return;
    }

    const down = target.closest<HTMLButtonElement>("[data-sync-down]");
    if (down) {
      const item = currentDiffs.find(d => d.name === down.dataset.syncDown);
      if (item?.remote_path) {
        const sep = session.localPath.includes("\\") ? "\\" : "/";
        const base = session.localPath.replace(/[\\/]+$/, "");
        await startFileDownload(session, item.remote_path, `${base}${sep}${item.name}`);
      }
    }
  });
}
