import { api, dialogs, friendlyError, onDragDropEvent } from "../api.ts";
import {
  clearFileLockDrop,
  handleFileLockDrop,
  handleQuickFileLockDrop,
  setFileLockDropHover,
} from "./ops.ts";
import { onLanguageChange, t } from "../i18n/index.ts";
import { icon } from "../icons.ts";
import { getActiveSession, state, supportsSftp } from "../state.ts";
import { clearRows, renderRows } from "./rows.ts";
import type { RemoteEntry, Session } from "../types.ts";
import {
  $,
  escapeHtml,
  formatBytes,
  notify,
  setGlobalStatus,
} from "../utils.ts";
import { openRemoteFile } from "./dialogs.ts";
import { setPanelVisibility } from "./layout.ts";
import {
  startDirectoryTransfer,
  startFileDownload,
  startFileUploads,
  startMixedUploads,
} from "./transfers.ts";

let draggedFilePaths: string[] = [];
let chmodRequest = 0;
let onOpenDualPane: () => void = () => {};

export function setDualPaneOpenHandler(handler: () => void): void {
  onOpenDualPane = handler;
}

export function hideContextMenu(): void {
  $("#file-context-menu").classList.add("hidden");
}

function joinRemote(base: string, name: string): string {
  const clean = base.replace(/\/$/, "");
  return clean ? `${clean}/${name}` : `/${name}`;
}

const directories = new WeakMap<Session, { entries: RemoteEntry[]; updated: number; id: string; path: string }>();

function renderDirectory(session: Session, reset = false): void {
  const data = directories.get(session);
  if (!data || data.id !== session.id || data.path !== session.path) return;
  const input = $<HTMLInputElement>(".file-filter", session.fileElement);
  const query = input.value.trim().toLowerCase();
  const entries = query ? data.entries.filter(entry => entry.name.toLowerCase().includes(query)) : data.entries;
  $(".file-count", session.fileElement).textContent = query
    ? `${entries.length} / ${data.entries.length}` : String(entries.length);
  const list = $(".file-list", session.fileElement);
  renderRows(list, entries, 38, entry => `
    <div class="file-row" data-row-key="${escapeHtml(entry.path)}" data-path="${escapeHtml(entry.path)}" data-name="${escapeHtml(entry.name)}" data-dir="${entry.is_dir}">
      <button class="file-name ${entry.is_dir ? "directory" : ""}" type="button" data-path="${escapeHtml(entry.path)}" title="${escapeHtml(entry.name)}">
        <span class="file-icon-badge ${entry.is_dir ? "is-dir" : ""}">${icon(entry.is_dir ? "folder" : "file")}</span>
        <span class="file-label">${escapeHtml(entry.name)}</span>
      </button>
      <span class="file-size">${entry.is_dir ? escapeHtml(t("common.dir")) : formatBytes(entry.size)}</span>
    </div>`,
    `<div class="empty-files">${escapeHtml(t(query ? "files.noMatches" : "files.empty"))}</div>`, reset);
}

export function refreshDirectoryOnActivate(session: Session): void {
  const data = directories.get(session);
  if (session.filesLoaded && data?.id === session.id && data.path === session.path && Date.now() - data.updated < 5000) return;
  void loadDirectory(session.id, session.path);
}

export async function loadDirectory(id: string, path: string): Promise<void> {
  const session = state.sessions.get(id);
  if (!session || session.status !== "connected" || session.mode === "dual") return;

  const request = ++session.directoryRequest;
  const isCurrent = () => request === session.directoryRequest && state.sessions.get(id) === session
    && session.status === "connected" && session.mode !== "dual";
  if (state.activeId === id) setGlobalStatus(t("files.loading"));

  const list = $<HTMLDivElement>(".file-list", session.fileElement);
  list.setAttribute("aria-busy", "true");
  if (!session.filesLoaded) {
    clearRows(list);
    list.innerHTML = `<div class="empty-files">${escapeHtml(t("files.loading"))}</div>`;
  }

  try {
    const targetPath = path || (await api.resolveRemotePath(id, ".").catch(() => "/"));
    if (!isCurrent()) return;
    const entries = await api.listDirectory(id, targetPath);
    if (!isCurrent()) return;

    const cached = directories.get(session);
    const changed = cached?.id !== id || cached.path !== targetPath;
    if (changed) $<HTMLInputElement>(".file-filter", session.fileElement).value = "";
    session.path = targetPath;
    session.filesLoaded = true;
    if (state.activeId === id) {
      $<HTMLInputElement>("#remote-path").value = targetPath;
    }

    directories.set(session, { entries, updated: Date.now(), id, path: targetPath });
    renderDirectory(session, changed);
  } catch (error) {
    if (!isCurrent()) return;
    clearRows(list);
    directories.delete(session);
    session.filesLoaded = false;
    $(".file-count", session.fileElement).textContent = "";
    const message = friendlyError(error);
    list.innerHTML = `
      <div class="empty-files file-error">
        <strong>${escapeHtml(t("files.readError"))}</strong>
        <span>${escapeHtml(message)}</span>
        <button class="subtle retry-files" type="button">${escapeHtml(t("common.retry"))}</button>
      </div>
    `;
    list.querySelector(".retry-files")?.addEventListener("click", () => {
      void loadDirectory(session.id, path);
    });
    notify(message, true);
  } finally {
    if (request === session.directoryRequest) list.removeAttribute("aria-busy");
    if (isCurrent() && state.activeId === id) setGlobalStatus(t("common.ready"));
  }
}

async function uploadToSession(session: Session): Promise<void> {
  if (state.busy) return;
  try {
    const picked = await dialogs.pickUploadFile();
    if (!picked) return;
    const localPaths = Array.isArray(picked) ? picked : [picked];
    await startFileUploads(session, localPaths, session.path || "/");
    await loadDirectory(session.id, session.path);
  } catch (error) {
    notify(friendlyError(error), true);
  }
}

async function uploadDirectoryToSession(session: Session): Promise<void> {
  try {
    const localDir = await dialogs.pickUploadDirectory();
    if (typeof localDir !== "string") return;
    await startDirectoryTransfer(session, "upload", localDir, session.path || "/");
    await loadDirectory(session.id, session.path);
  } catch (error) {
    notify(friendlyError(error), true);
  }
}

async function downloadFromSession(session: Session, path: string, name: string): Promise<void> {
  const localPath = await dialogs.pickSavePath(name);
  if (!localPath) return;
  await startFileDownload(session, path, localPath);
}

async function downloadDirectoryFromSession(session: Session, remoteDir: string): Promise<void> {
  const localDir = await dialogs.pickDownloadDirectory();
  if (typeof localDir !== "string") return;
  await startDirectoryTransfer(session, "download", localDir, remoteDir);
}

async function promptCreateEntry(session: Session, isDir: boolean): Promise<void> {
  const name = window.prompt(
    t(isDir ? "files.promptNewDir" : "files.promptNewFile", { path: session.path }),
  );
  if (!name || !name.trim()) return;
  const targetPath = joinRemote(session.path, name.trim());
  try {
    if (isDir) await api.createRemoteDirectory(session.id, targetPath);
    else await api.createRemoteFile(session.id, targetPath);
    notify(t(isDir ? "files.dirCreated" : "files.fileCreated"));
    await loadDirectory(session.id, session.path);
  } catch (error) {
    notify(friendlyError(error), true);
  }
}

async function promptRenameEntry(session: Session, oldPath: string, oldName: string): Promise<void> {
  const nextName = window.prompt(t("files.promptRename"), oldName);
  if (!nextName || !nextName.trim() || nextName.trim() === oldName) return;
  const parent = oldPath.replace(/\/[^/]+\/?$/, "") || "/";
  const newPath = joinRemote(parent, nextName.trim());
  try {
    await api.renameRemoteEntry(session.id, oldPath, newPath);
    notify(t("files.renamed"));
    await loadDirectory(session.id, session.path);
  } catch (error) {
    notify(friendlyError(error), true);
  }
}

function openDeleteConfirmation(session: Session, path: string, isDir: boolean): void {
  const dialog = $<HTMLDialogElement>("#confirm-delete-dialog");
  dialog.dataset.session = session.id;
  dialog.dataset.path = path;
  dialog.dataset.dir = String(isDir);
  $("#delete-target-path").textContent = path;
  $("#delete-target-desc").textContent = t(isDir ? "delete.dirDesc" : "delete.fileDesc");
  dialog.showModal();
}

async function openChmodModal(session: Session, path: string): Promise<void> {
  const id = session.id;
  const request = ++chmodRequest;
  const isCurrent = () => request === chmodRequest && session === getActiveSession()
    && id === session.id && session.status === "connected" && session.mode === "terminal";
  try {
    const mode = await api.getRemotePermissions(id, path);
    if (!isCurrent()) return;
    const dialog = $<HTMLDialogElement>("#chmod-dialog");
    dialog.dataset.session = id;
    dialog.dataset.path = path;
    $("#chmod-target-path").textContent = path;
    syncChmodUI(mode);
    dialog.showModal();
  } catch (error) {
    if (isCurrent()) notify(friendlyError(error), true);
  }
}

function syncChmodUI(mode: number): void {
  const clean = mode & 0o7777;
  $("#chmod-dialog").dataset.specialBits = String(clean & 0o7000);
  $<HTMLInputElement>("#chmod-octal").value = clean.toString(8).padStart(3, "0");
  document.querySelectorAll<HTMLInputElement>("[data-chmod-bit]").forEach(box => {
    const bit = parseInt(box.dataset.chmodBit!, 8);
    box.checked = (clean & bit) !== 0;
  });
}

function readChmodCheckboxes(): number {
  let mode = Number($("#chmod-dialog").dataset.specialBits ?? 0);
  document.querySelectorAll<HTMLInputElement>("[data-chmod-bit]").forEach(box => {
    if (box.checked) mode |= parseInt(box.dataset.chmodBit!, 8);
  });
  return mode;
}

function clearFileDrop(endDrag = true): void {
  if (endDrag) draggedFilePaths = [];
  $("#files-panel").classList.remove("drag-active");
  $("#file-drop-hint").classList.add("hidden");
  document.querySelectorAll(".file-row.drop-target").forEach(row => row.classList.remove("drop-target"));
}

export function toggleFilesPanel(): void {
  if (!supportsSftp(getActiveSession())) return;
  setPanelVisibility("files", $("#files-panel").classList.contains("hidden"));
}

export async function initFilesPanel(): Promise<void> {
  const panel = $("#files-panel");

  onLanguageChange(() => {
    const toggleBtn = $<HTMLButtonElement>("#toggle-files");
    toggleBtn.title = t(panel.classList.contains("hidden") ? "session.showFiles" : "session.hideFiles");
    for (const session of state.sessions.values()) {
      const filter = $<HTMLInputElement>(".file-filter", session.fileElement);
      filter.placeholder = t("files.filter");
      filter.setAttribute("aria-label", filter.placeholder);
      renderDirectory(session);
    }
  });

  panel.addEventListener("input", event => {
    const session = getActiveSession();
    if (session && (event.target as Element).matches(".file-filter")) renderDirectory(session, true);
  });

  panel.addEventListener("keydown", event => {
    const session = getActiveSession();
    if (!session || event.isComposing) return;
    const input = $<HTMLInputElement>(".file-filter", session.fileElement);
    const key = event.key.toLowerCase();
    if ((event.ctrlKey || event.metaKey) && key === "f") {
      input.focus();
      input.select();
    } else if ((event.ctrlKey || event.metaKey) && key === "l") {
      $<HTMLInputElement>("#remote-path").select();
    } else if (event.altKey && key === "arrowup") {
      $("#parent-directory").click();
    } else if (key === "f5") {
      $("#refresh-files").click();
    } else if (event.target === input && (key === "arrowdown" || key === "enter")) {
      if ($(".file-list", session.fileElement).scrollTop > 0) renderDirectory(session, true);
      const first = session.fileElement.querySelector<HTMLButtonElement>(".file-name");
      if (key === "enter") first?.click();
      else first?.focus();
    } else if (key === "escape" && input.value) {
      input.value = "";
      renderDirectory(session, true);
      input.focus();
    } else return;
    event.preventDefault();
    event.stopPropagation();
  });

  $("#toggle-files").addEventListener("click", toggleFilesPanel);

  $("#parent-directory").addEventListener("click", () => {
    const session = getActiveSession();
    if (!session) return;
    const parent = session.path === "/" ? "/" : session.path.replace(/\/[^/]+\/?$/, "") || "/";
    void loadDirectory(session.id, parent);
  });

  $("#refresh-files").addEventListener("click", () => {
    const session = getActiveSession();
    if (session) void loadDirectory(session.id, session.path);
  });

  $("#upload-file").addEventListener("click", () => {
    const session = getActiveSession();
    if (session && session.status === "connected") void uploadToSession(session);
  });

  $("#remote-path").addEventListener("keydown", event => {
    if (event.key === "Enter") {
      const session = getActiveSession();
      if (session) void loadDirectory(session.id, (event.target as HTMLInputElement).value);
    }
  });

  $("#file-containers").addEventListener("click", async event => {
    const target = event.target as HTMLElement;
    const session = getActiveSession();
    const file = target.closest<HTMLButtonElement>(".file-name");
    if (!file || !session || !session.fileElement.contains(file)) return;
    if (file.classList.contains("directory")) {
      await loadDirectory(session.id, file.dataset.path!);
    } else {
      await openRemoteFile(session, file.dataset.path!, file.title, "view");
    }
  });

  // Confirm delete handler
  $("#confirm-delete-btn").addEventListener("click", async () => {
    const dialog = $<HTMLDialogElement>("#confirm-delete-dialog");
    const session = state.sessions.get(dialog.dataset.session ?? "");
    const path = dialog.dataset.path;
    const recursive = dialog.dataset.dir === "true";
    if (!session || !path) return;
    try {
      await api.deleteRemoteEntry(session.id, path, recursive);
      dialog.close();
      notify(t("files.deleted", { path }));
      await loadDirectory(session.id, session.path);
    } catch (error) {
      notify(friendlyError(error), true);
    }
  });

  // Chmod modal handlers
  document.querySelectorAll<HTMLInputElement>("[data-chmod-bit]").forEach(box =>
    box.addEventListener("change", () => syncChmodUI(readChmodCheckboxes())),
  );
  $<HTMLInputElement>("#chmod-octal").addEventListener("input", event => {
    const raw = (event.target as HTMLInputElement).value.trim();
    if (/^[0-7]{3,4}$/.test(raw)) {
      const parsed = parseInt(raw, 8);
      $("#chmod-dialog").dataset.specialBits = String(parsed & 0o7000);
      document.querySelectorAll<HTMLInputElement>("[data-chmod-bit]").forEach(box => {
        const bit = parseInt(box.dataset.chmodBit!, 8);
        box.checked = (parsed & bit) !== 0;
      });
    }
  });
  $("#chmod-form").addEventListener("submit", async event => {
    event.preventDefault();
    const dialog = $<HTMLDialogElement>("#chmod-dialog");
    const session = state.sessions.get(dialog.dataset.session ?? "");
    const path = dialog.dataset.path;
    const raw = $<HTMLInputElement>("#chmod-octal").value.trim();
    if (!session || !path || !/^[0-7]{3,4}$/.test(raw)) {
      notify(t("files.invalidOctal"), true);
      return;
    }
    try {
      await api.setRemotePermissions(session.id, path, parseInt(raw, 8));
      dialog.close();
      notify(t("files.chmodUpdated", { mode: raw }));
    } catch (error) {
      notify(friendlyError(error), true);
    }
  });

  panel.addEventListener("contextmenu", event => {
    event.preventDefault();
    const session = getActiveSession();
    if (!session || session.status !== "connected") return;

    const row = (event.target as HTMLElement).closest<HTMLElement>(".file-row");
    const menu = $("#file-context-menu");
    menu.innerHTML = row
      ? row.dataset.dir === "true"
        ? `
          <button type="button" data-action="open">${icon("folder")}${escapeHtml(t("files.menuOpen"))}</button>
          <button type="button" data-action="download-dir">${icon("download")}${escapeHtml(t("files.menuDownloadDir"))}</button>
          <button type="button" data-action="rename">${icon("edit")}${escapeHtml(t("files.menuRename"))}</button>
          <button type="button" data-action="chmod">${icon("sliders")}${escapeHtml(t("files.menuChmod"))}</button>
          <button type="button" data-action="copy-path">${icon("copy")}${escapeHtml(t("files.menuCopyPath"))}</button>
          <button type="button" data-action="delete" class="menu-danger">${icon("trash")}${escapeHtml(t("files.menuDeleteDir"))}</button>
        `
        : `
          <button type="button" data-action="view">${icon("eye")}${escapeHtml(t("files.menuView"))}</button>
          <button type="button" data-action="edit">${icon("edit")}${escapeHtml(t("files.menuEdit"))}</button>
          <button type="button" data-action="download">${icon("download")}${escapeHtml(t("files.menuDownload"))}</button>
          <button type="button" data-action="rename">${icon("edit")}${escapeHtml(t("files.menuRename"))}</button>
          <button type="button" data-action="chmod">${icon("sliders")}${escapeHtml(t("files.menuChmod"))}</button>
          <button type="button" data-action="copy-path">${icon("copy")}${escapeHtml(t("files.menuCopyPath"))}</button>
          <button type="button" data-action="delete" class="menu-danger">${icon("trash")}${escapeHtml(t("files.menuDeleteFile"))}</button>
        `
      : `
        <button type="button" data-action="new-file">${icon("plusFile")}${escapeHtml(t("files.menuNewFile"))}</button>
        <button type="button" data-action="new-dir">${icon("plusFolder")}${escapeHtml(t("files.menuNewDir"))}</button>
        <button type="button" data-action="upload">${icon("upload")}${escapeHtml(t("files.menuUpload"))}</button>
        <button type="button" data-action="upload-dir">${icon("folder")}${escapeHtml(t("files.menuUploadDir"))}</button>
        <button type="button" data-action="dual-pane">${icon("columns")}${escapeHtml(t("files.menuDualPane"))}</button>
        <button type="button" data-action="refresh">${icon("refresh")}${escapeHtml(t("files.menuRefresh"))}</button>
      `;

    menu.classList.remove("hidden");
    const menuWidth = 196;
    const menuHeight = 290;
    menu.style.left = `${Math.min(event.clientX, window.innerWidth - menuWidth - 8)}px`;
    menu.style.top = `${Math.min(event.clientY, window.innerHeight - menuHeight)}px`;

    menu.querySelectorAll<HTMLButtonElement>("button").forEach(button =>
      button.addEventListener("click", () => {
        hideContextMenu();
        if (session !== getActiveSession() || session.status !== "connected"
          || session.mode !== "terminal" || (row && !session.fileElement.contains(row))) return;
        const action = button.dataset.action;
        if (action === "upload") void uploadToSession(session);
        if (action === "upload-dir") void uploadDirectoryToSession(session);
        if (action === "new-file") void promptCreateEntry(session, false);
        if (action === "new-dir") void promptCreateEntry(session, true);
        if (action === "dual-pane") onOpenDualPane();
        if (action === "refresh") void loadDirectory(session.id, session.path);
        if (action === "open" && row) void loadDirectory(session.id, row.dataset.path!);
        if (action === "download" && row) {
          void downloadFromSession(session, row.dataset.path!, row.dataset.name!);
        }
        if (action === "download-dir" && row) {
          void downloadDirectoryFromSession(session, row.dataset.path!);
        }
        if (action === "rename" && row) {
          void promptRenameEntry(session, row.dataset.path!, row.dataset.name!);
        }
        if (action === "chmod" && row) {
          void openChmodModal(session, row.dataset.path!);
        }
        if (action === "copy-path" && row) {
          void navigator.clipboard?.writeText(row.dataset.path!);
          notify(t("files.copiedPath", { path: row.dataset.path! }));
        }
        if (action === "delete" && row) {
          openDeleteConfirmation(session, row.dataset.path!, row.dataset.dir === "true");
        }
        if ((action === "view" || action === "edit") && row) {
          void openRemoteFile(session, row.dataset.path!, row.dataset.name!, action);
        }
      }),
    );
  });

  document.addEventListener("click", event => {
    if (!(event.target as HTMLElement).closest("#file-context-menu")) {
      hideContextMenu();
    }
  });
  document.addEventListener("keydown", event => {
    if (event.key === "Escape") hideContextMenu();
  });

  await onDragDropEvent(event => {
    const payload = event.payload;
    if (payload.type === "leave") {
      clearFileDrop();
      clearFileLockDrop();
      return;
    }
    if (payload.type === "enter") {
      draggedFilePaths = payload.paths;
    }

    const point =
      typeof payload.position.toLogical === "function"
        ? payload.position.toLogical(window.devicePixelRatio)
        : {
            x: payload.position.x / window.devicePixelRatio,
            y: payload.position.y / window.devicePixelRatio,
          };

    const quickDialog = document.querySelector<HTMLDialogElement>("#file-locks-dialog");
    if (quickDialog?.open) {
      if (payload.type === "drop") {
        handleQuickFileLockDrop(payload.paths.length ? payload.paths : draggedFilePaths);
      } else {
        setFileLockDropHover(draggedFilePaths, true);
      }
      clearFileDrop(payload.type === "drop");
      return;
    }

    const session = getActiveSession();
    const locksPanel = $("#ops-locks-panel");
    const locksVisible =
      locksPanel &&
      !locksPanel.classList.contains("hidden") &&
      session?.mode === "ops" &&
      session.opsTab === "locks";
    if (locksVisible) {
      const locksBounds = locksPanel.getBoundingClientRect();
      const insideLocks =
        point.x >= locksBounds.left &&
        point.x <= locksBounds.right &&
        point.y >= locksBounds.top &&
        point.y <= locksBounds.bottom;
      if (insideLocks) {
        if (payload.type === "drop") {
          handleFileLockDrop(payload.paths.length ? payload.paths : draggedFilePaths);
        } else if (session.kind !== "ssh") {
          setFileLockDropHover(draggedFilePaths);
        }
        clearFileDrop(payload.type === "drop");
        return;
      }
    }
    clearFileLockDrop();

    const bounds = panel.getBoundingClientRect();
    const inside =
      point.x >= bounds.left &&
      point.x <= bounds.right &&
      point.y >= bounds.top &&
      point.y <= bounds.bottom;

    if (!inside || panel.classList.contains("hidden") || !session || session.status !== "connected") {
      clearFileDrop(payload.type === "drop");
      return;
    }

    const target = document.elementFromPoint(point.x, point.y);
    const row = target?.closest<HTMLElement>(".file-row");
    const remoteDirectory = row?.dataset.dir === "true" ? row.dataset.path! : session.path || "/";

    if (payload.type === "drop") {
      clearFileDrop();
      if (!state.busy) {
        void startMixedUploads(session, payload.paths, remoteDirectory)
          .then(() => loadDirectory(session.id, session.path))
          .catch(error => notify(friendlyError(error), true));
      }
      return;
    }

    document.querySelectorAll(".file-row.drop-target").forEach(item => item.classList.remove("drop-target"));
    row?.classList.toggle("drop-target", row.dataset.dir === "true");
    panel.classList.add("drag-active");
    $("#file-drop-target").textContent = t("files.dropProgress", {
      count: draggedFilePaths.length,
      dir: remoteDirectory,
    });
    $("#file-drop-hint").classList.remove("hidden");
  });
}
