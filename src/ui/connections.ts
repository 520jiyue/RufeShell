import {
  api,
  dialogs,
  friendlyError,
  getErrorCode,
} from "../api.ts";
import { getLanguage, onLanguageChange, t } from "../i18n/index.ts";
import { icon } from "../icons.ts";
import {
  getActiveSession,
  getConnectionMeta,
  loadWorkbenchState,
  flushWorkbenchState,
  persistWorkbenchState,
  setConnectionMeta,
  state,
} from "../state.ts";
import type {
  Connection,
  ConnectionSortMode,
  LocalShellKind,
  LocalShellPrivilege,
  SshConfigEntry,
  Status,
} from "../types.ts";
import { $, escapeHtml, notify } from "../utils.ts";
import { openConnectionDialog } from "./dialogs.ts";
import { recordSidebarState } from "./layout.ts";
import { setSelectValue } from "./selects.ts";
import { connectSsh } from "./sshAuth.ts";
import { createSession, loadTerminalRuntime, openLocalTerminalSession } from "./sessions.ts";

const collator = new Intl.Collator("zh-CN");
const cards = new Map<string, { node: HTMLElement; key: string }>();

function liveProfiles(): Map<string, Status> {
  const result = new Map<string, Status>();
  for (const { profile, status } of state.sessions.values()) {
    if (status !== "closed" && !result.has(profile.id)) result.set(profile.id, status);
  }
  return result;
}

export function syncConnectionStatuses(): void {
  const active = liveProfiles();
  for (const [id, { node }] of cards) {
    const status = active.get(id);
    if (!status && !node.classList.contains("has-session")) continue;
    node.classList.toggle("has-session", Boolean(status));
    const dot = node.querySelector<HTMLElement>(".connection-live-dot");
    if (!status) {
      dot?.remove();
    } else if (!dot || !dot.classList.contains(status)) {
      const indicator = dot ?? document.createElement("span");
      indicator.className = `connection-live-dot ${status}`;
      indicator.title = t("sidebar.liveSession");
      if (!dot) $(".server-icon", node).append(indicator);
    }
  }
}

function showSshConfigPreview(): void {
  const dialog = document.createElement("dialog");
  dialog.className = "wide-dialog ssh-config-preview";
  dialog.innerHTML = `<div class="modal-shell">
    <div class="modal-head"><h2>${t("sidebar.sshConfigPreview")}</h2>
      <button class="icon-button" type="button" aria-label="${t("common.close")}">${icon("x")}</button></div>
    <div class="modal-toolbar"><button class="subtle" type="button" id="ssh-default">~/.ssh/config</button>
      <button class="subtle" type="button" id="ssh-choose">${t("conn.chooseFile")}</button></div>
    <form class="ssh-config-form"><div class="ssh-config-list"></div>
      <p class="form-error ssh-config-result" role="status"></p>
      <div class="dialog-actions"><button class="subtle" type="button">${t("common.cancel")}</button>
        <button class="primary" type="submit" disabled>${t("sidebar.sshConfigImportSelected")}</button></div>
    </form></div>`;
  document.body.append(dialog);
  const list = dialog.querySelector<HTMLElement>(".ssh-config-list")!;
  const result = dialog.querySelector<HTMLElement>(".ssh-config-result")!;
  const submit = dialog.querySelector<HTMLButtonElement>('button[type="submit"]')!;
  const sources = dialog.querySelectorAll<HTMLButtonElement>(".modal-toolbar button");
  let entries: SshConfigEntry[] = [];
  let path: string | null = null;
  async function preview(file: string | null): Promise<void> {
    sources.forEach(button => button.disabled = true);
    submit.type = "submit";
    submit.textContent = t("sidebar.sshConfigImportSelected");
    submit.onclick = null;
    submit.disabled = true;
    result.classList.add("form-error");
    result.textContent = "";
    list.replaceChildren();
    try {
      entries = await api.previewSshConfig(file);
      path = file;
      list.innerHTML = entries.map((entry, index) => {
        const existing = [...state.connections.values()].find(p => p.name.toLowerCase() === entry.alias.toLowerCase());
        const duplicate = existing && existing.host === entry.host && existing.port === entry.port && existing.username === entry.username;
        const details = [...entry.warnings];
        if (entry.auth === "keyboard_interactive") details.push(t("conn.authInteractive"));
        if (existing) details.push(t(duplicate ? "import.duplicate" : "import.conflict"));
        if (entry.jumps.length) details.push(t("sidebar.sshConfigJumps", { jumps: entry.jumps.join(" → ") }));
        if (entry.host_key_alias) details.push("HostKeyAlias " + entry.host_key_alias);
        const identities = entry.identity_files.map(key => `<option>${escapeHtml(key)}</option>`).join("");
        const disabledAttr = entry.blocked ? "disabled" : "";
        return `<div class="ssh-config-row ${entry.blocked ? "is-blocked" : ""}">
          <input type="checkbox" aria-label="${escapeHtml(entry.alias)}" value="${index}" ${entry.blocked ? "disabled" : "checked"}>
          <span><input type="text" aria-label="${t("conn.name")}" value="${escapeHtml(entry.alias)}" ${disabledAttr}>
            <small>${escapeHtml(entry.username)}@${escapeHtml(entry.host)}:${entry.port}</small>
            ${identities ? `<select aria-label="IdentityFile" ${disabledAttr}>${identities}</select>` : ""}
            ${entry.forward_agent ? `<label class="check-pill"><input name="agent" type="checkbox" ${disabledAttr}>${t("sidebar.sshConfigAgent")}</label>` : ""}
            <small class="ssh-config-details">${escapeHtml(details.join(" · "))}</small></span></div>`;
      }).join("");
      if (!entries.length) result.textContent = t("sidebar.sshConfigEmpty");
      submit.disabled = !entries.some(entry => !entry.blocked);
    } catch (error) {
      result.textContent = friendlyError(error);
    } finally {
      sources.forEach(button => button.disabled = false);
    }
  }
  dialog.onclose = () => dialog.remove();
  dialog.querySelectorAll<HTMLButtonElement>(".modal-head button, .dialog-actions .subtle").forEach(button => button.onclick = () => dialog.close());
  sources[0].onclick = () => void preview(null);
  sources[1].onclick = async () => {
    const file = await dialogs.pickSshConfigPath();
    if (typeof file === "string") await preview(file);
  };
  dialog.querySelector("form")!.onsubmit = async event => {
    event.preventDefault();
    if (submit.disabled) return;
    const selections = [...list.querySelectorAll<HTMLInputElement>(".ssh-config-row > input:checked")].map(input => {
      const row = input.parentElement!;
      return {
        entry: entries[Number(input.value)],
        name: row.querySelector<HTMLInputElement>('input[type="text"]')!.value,
        identity: row.querySelector("select")?.value ?? null,
        forward_agent: row.querySelector<HTMLInputElement>('[name="agent"]')?.checked ?? false,
      };
    });
    if (!selections.length) { result.textContent = t("sidebar.sshConfigSelectOne"); return; }
    submit.disabled = true;
    sources.forEach(button => button.disabled = true);
    try {
      await flushWorkbenchState();
      const response = await api.importSshConfig(path, selections);
      await loadWorkbenchState();
      await loadConnections();
      const skipped = response.skipped.map(item => item.alias + " · " + t(`import.${item.reason}`)).join("\n");
      result.textContent = t("sidebar.sshConfigComplete", { count: response.imported, skipped });
      result.classList.remove("form-error");
      submit.type = "button";
      submit.disabled = false;
      submit.textContent = t("common.close");
      submit.onclick = () => dialog.close();
    } catch (error) {
      result.textContent = friendlyError(error);
      sources.forEach(button => button.disabled = false);
      submit.disabled = false;
    }
  };
  dialog.showModal();
  void preview(null);
}

function sortConnections(profiles: Connection[], metadata: Map<string, ReturnType<typeof getConnectionMeta>>): Connection[] {
  return [...profiles].sort((a, b) => {
    const ma = metadata.get(a.id)!;
    const mb = metadata.get(b.id)!;
    if (state.connectionSort === "favorite") {
      if (ma.favorite !== mb.favorite) return ma.favorite ? -1 : 1;
      return collator.compare(a.name, b.name);
    }
    if (state.connectionSort === "group") {
      const ga = ma.group || "zzz";
      const gb = mb.group || "zzz";
      const cmp = collator.compare(ga, gb);
      return cmp !== 0 ? cmp : collator.compare(a.name, b.name);
    }
    if (state.connectionSort === "recent") {
      return (b.updated_at ?? 0) - (a.updated_at ?? 0);
    }
    return collator.compare(a.name, b.name);
  });
}

let visibleActionsCard: HTMLElement | null = null;
let hoveredActionsCard: HTMLElement | null = null;
let lastInputWasKeyboard = false;

function hideConnectionActions(): void {
  visibleActionsCard?.classList.remove("actions-visible");
  visibleActionsCard = null;
}

function showConnectionActions(card: HTMLElement | null): void {
  if (!card || !card.isConnected) {
    hideConnectionActions();
    return;
  }
  if (visibleActionsCard === card) return;
  hideConnectionActions();
  visibleActionsCard = card;
  card.classList.add("actions-visible");
}

function dismissConnectionActions(card: HTMLElement): void {
  if (hoveredActionsCard === card) hoveredActionsCard = null;
  hideConnectionActions();
  card.querySelector<HTMLButtonElement>(".connection-open")?.focus({ preventScroll: true });
}

function renderWelcomeRecents(profiles: Connection[]): void {
  const container = $("#welcome-recents");
  if (!profiles.length) {
    container.classList.add("hidden");
    container.innerHTML = "";
    return;
  }

  container.classList.remove("hidden");
  container.innerHTML = `
    <div class="welcome-recents-head">
      <span>${t("welcome.quickConnect")}</span>
      <small>${t("welcome.savedCount", { count: state.connections.size })}</small>
    </div>
    <div class="welcome-recents-grid">
      ${profiles
        .map(profile => {
          const meta = getConnectionMeta(profile.id);
          return `
            <button type="button" class="welcome-server-card" data-welcome-connect="${escapeHtml(profile.id)}">
              <span class="welcome-server-icon">${icon("server")}</span>
              <span class="welcome-server-info">
                <strong>${meta.favorite ? "★ " : ""}${escapeHtml(profile.name)}</strong>
                <small>${escapeHtml(profile.username)}@${escapeHtml(profile.host)}:${profile.port}</small>
              </span>
              <span class="auth-chip">${profile.auth === "keyboard_interactive" ? t("conn.authInteractive") : profile.auth === "private_key" ? t("welcome.authKey") : t("welcome.authPwd")}</span>
            </button>
          `;
        })
        .join("")}
    </div>
  `;
}

export function renderConnections(): void {
  hideConnectionActions();
  hoveredActionsCard = null;
  const profiles = [...state.connections.values()];
  const metadata = new Map(profiles.map(profile => [profile.id, getConnectionMeta(profile.id)]));
  const sorted = sortConnections(profiles, metadata);
  renderWelcomeRecents(sorted.slice(0, 4));

  const groupSelect = $<HTMLSelectElement>("#connection-group-filter");
  const groups = [...new Set([...metadata.values()].map(meta => meta.group.trim()).filter(Boolean))].sort(collator.compare);
  const prevFilter = state.connectionGroupFilter;
  groupSelect.innerHTML =
    `<option value="all">${escapeHtml(t("sidebar.allGroups"))}</option><option value="favorites">${escapeHtml(t("sidebar.onlyFavorites"))}</option>` +
    groups.map(group => `<option value="group:${escapeHtml(group)}">${escapeHtml(group)}</option>`).join("");
  if (
    prevFilter === "all" ||
    prevFilter === "favorites" ||
    (prevFilter.startsWith("group:") && groups.includes(prevFilter.slice(6)))
  ) {
    setSelectValue(groupSelect, prevFilter);
  } else {
    state.connectionGroupFilter = "all";
    setSelectValue(groupSelect, "all");
  }

  const query = state.connectionFilter.trim().toLowerCase();
  const list = sorted.filter(profile => {
    const meta = metadata.get(profile.id)!;
    if (state.connectionGroupFilter === "favorites" && !meta.favorite) return false;
    if (
      state.connectionGroupFilter.startsWith("group:") &&
      meta.group.trim() !== state.connectionGroupFilter.slice(6)
    ) {
      return false;
    }
    if (!query) return true;
    const searchable = `${profile.name} ${profile.host} ${profile.username} ${meta.group} ${meta.tags.join(" ")}`.toLowerCase();
    return searchable.includes(query);
  });

  const container = $("#connection-list");
  const visible = new Set(list.map(profile => profile.id));
  for (const [id, card] of cards) {
    if (!visible.has(id)) card.node.remove();
    if (!state.connections.has(id)) cards.delete(id);
  }
  if (!list.length) {
    container.innerHTML = `<div class="empty-connections">${t(profiles.length ? "sidebar.noMatchServers" : "sidebar.emptyServers")}</div>`;
    return;
  }
  container.querySelector(".empty-connections")?.remove();

  let cursor = container.firstElementChild;
  for (const profile of list) {
    const meta = metadata.get(profile.id)!;
    const key = JSON.stringify([getLanguage(), profile.name, profile.host, profile.port, profile.username,
      profile.auth, meta.favorite, meta.group, meta.tags]);
    let card = cards.get(profile.id);
    if (!card || card.key !== key) {
      const authTag = profile.auth === "private_key" ? "KEY" : profile.auth === "keyboard_interactive" ? "KBI" : "PWD";
      const tagsHtml = [
        meta.group ? `<span class="conn-group-badge">${escapeHtml(meta.group)}</span>` : "",
        ...meta.tags.slice(0, 2).map(tag => `<span class="conn-tag-badge">${escapeHtml(tag)}</span>`),
      ]
        .filter(Boolean)
        .join("");

      const template = document.createElement("template");
      template.innerHTML = `
        <article class="connection-card" data-profile="${escapeHtml(profile.id)}">
          <button type="button" class="connection-open" title="${escapeHtml(t("sidebar.connectHost", { host: profile.host }))}">
            <span class="server-icon">${icon("server")}</span>
            <span class="connection-copy">
              <span class="connection-title-row">
                <span class="connection-title-main">
                  <strong>${escapeHtml(profile.name)}</strong>
                  ${meta.favorite ? `<span class="connection-favorite-mark" title="${escapeHtml(t("sidebar.favoriteState"))}" aria-label="${escapeHtml(t("sidebar.favoriteState"))}">${icon("star")}</span>` : ""}
                </span>
                <span class="connection-auth-tag">${authTag}</span>
              </span>
              <small>${escapeHtml(profile.username)}@${escapeHtml(profile.host)}:${profile.port}</small>
              ${tagsHtml ? `<span class="connection-badges">${tagsHtml}</span>` : ""}
            </span>
          </button>
          <div class="connection-card-actions">
            <button type="button" class="icon-button fav-connection ${meta.favorite ? "is-fav" : ""}" title="${escapeHtml(t(meta.favorite ? "sidebar.unfavorite" : "sidebar.favorite"))}" data-fav="${escapeHtml(profile.id)}">${icon("star")}</button>
            <button type="button" class="icon-button edit-connection" title="${escapeHtml(t("sidebar.editConn"))}" data-edit="${escapeHtml(profile.id)}">${icon("edit")}</button>
            <button type="button" class="icon-button dup-connection" title="${escapeHtml(t("sidebar.dupConn"))}" data-dup="${escapeHtml(profile.id)}">${icon("copy")}</button>
            <button type="button" class="icon-button delete-connection" title="${escapeHtml(t("sidebar.delConn"))}" data-delete="${escapeHtml(profile.id)}">${icon("trash")}</button>
          </div>
        </article>
      `;
      const node = template.content.firstElementChild as HTMLElement;
      if (card?.node === cursor) cursor = cursor.nextElementSibling;
      card?.node.remove();
      card = { node, key };
      cards.set(profile.id, card);
    }
    if (card.node === cursor) cursor = cursor.nextElementSibling;
    else container.insertBefore(card.node, cursor);
  }
  syncConnectionStatuses();
}

async function startConnection(profile: Connection): Promise<void> {
  if (state.connecting) return;
  state.connecting = true;
  const card = cards.get(profile.id)?.node;
  card?.classList.add("connecting-card");

  try {
    await loadTerminalRuntime();
    const id = await connectSsh(profile);
    await createSession(id, profile);
    notify(t("sidebar.quickConnected"));
  } catch (error) {
    if (getErrorCode(error) !== "connection_cancelled") notify(friendlyError(error), true);
  } finally {
    state.connecting = false;
    card?.classList.remove("connecting-card");
  }
}

export function toggleSidebar(): void {
  state.sidebarCollapsed = !state.sidebarCollapsed;
  $("#app-shell").classList.toggle("sidebar-collapsed", state.sidebarCollapsed);
  const toggleBtn = $<HTMLButtonElement>("#toggle-sidebar");
  toggleBtn.classList.toggle("active", !state.sidebarCollapsed);
  toggleBtn.title = t(state.sidebarCollapsed ? "titlebar.expandSidebar" : "titlebar.collapseSidebar");
  recordSidebarState();

  const session = getActiveSession();
  if (session) {
    requestAnimationFrame(() => session.fit.fit());
    window.setTimeout(() => session.fit.fit(), 220);
  }
}

export async function loadConnections(): Promise<void> {
  const profiles = await api.listConnections();
  state.connections.clear();
  for (const profile of profiles) {
    state.connections.set(profile.id, profile);
  }
  renderConnections();
}

let pendingLocalShell: LocalShellKind | null = null;

function getLocalPrivilegeMode(): LocalShellPrivilege {
  const mode = state.workbench.settings.local_shell_privilege;
  if (mode === "standard" || mode === "admin") return mode;
  return "ask";
}

function getLocalShellLabel(kind: LocalShellKind): string {
  if (kind === "power_shell") return t("session.localPwsh");
  if (kind === "cmd") return t("session.localCmd");
  return t("session.localWsl");
}

function launchLocalShellWithPrivilege(kind: LocalShellKind, privilege: "standard" | "admin"): void {
  const effectiveElevated = state.isElevated || privilege === "admin";
  void openLocalTerminalSession(kind, effectiveElevated);
}

function openLocalShellPrivilegeDialog(kind: LocalShellKind): void {
  pendingLocalShell = kind;
  const label = getLocalShellLabel(kind);
  $("#local-priv-title").textContent = t("localPriv.title", { shell: label });
  $("#local-priv-desc").textContent = t("localPriv.desc");
  $("#local-priv-standard-hint").textContent = t("localPriv.standardHint");
  $("#local-priv-admin-hint").textContent = t("localPriv.adminHint");
  $<HTMLInputElement>("#local-priv-remember").checked = false;
  $<HTMLDialogElement>("#local-shell-privilege-dialog").showModal();
}

export function syncLocalAdminToggle(): void {
  const btn = $<HTMLButtonElement>("#local-admin-toggle");
  const label = $<HTMLSpanElement>("#local-admin-label");
  const mode = getLocalPrivilegeMode();
  const isAdminEffective = state.isElevated || mode === "admin";

  btn.classList.toggle("active", isAdminEffective);
  btn.classList.toggle("is-ask", !state.isElevated && mode === "ask");
  btn.classList.toggle("is-standard", !state.isElevated && mode === "standard");
  btn.classList.toggle("is-admin", isAdminEffective);

  if (state.isElevated) {
    label.textContent = t(state.canDeelevate ? "sidebar.privAppAdmin" : "sidebar.privSystemAdmin");
    btn.title = t(
      state.canDeelevate
        ? "sidebar.localAdminSwitchTitle"
        : "sidebar.localSystemAdminTitle",
    );
  } else {
    const key =
      mode === "admin"
        ? "sidebar.privAdmin"
        : mode === "standard"
          ? "sidebar.privStandard"
          : "sidebar.privAsk";
    label.textContent = t(key);
    btn.title = t("sidebar.privCycleTitle");
  }
}

export function initConnections(): void {
  syncLocalAdminToggle();
  onLanguageChange(() => {
    syncLocalAdminToggle();
    renderConnections();
    $<HTMLButtonElement>("#toggle-sidebar").title = t(
      state.sidebarCollapsed ? "titlebar.expandSidebar" : "titlebar.collapseSidebar",
    );
  });
  $("#add-connection").addEventListener("click", () => openConnectionDialog());
  $("#welcome-add").addEventListener("click", () => openConnectionDialog());
  $("#toggle-sidebar").addEventListener("click", toggleSidebar);

  document.addEventListener(
    "keydown",
    () => {
      lastInputWasKeyboard = true;
    },
    true,
  );
  document.addEventListener(
    "pointerdown",
    () => {
      lastInputWasKeyboard = false;
    },
    true,
  );
  const isCardKeyboardFocused = (card: HTMLElement | null): boolean =>
    Boolean(
      card &&
        lastInputWasKeyboard &&
        document.activeElement instanceof Node &&
        card.contains(document.activeElement),
    );
  const connectionList = $("#connection-list");
  connectionList.addEventListener("pointermove", event => {
    if ((event as PointerEvent).pointerType === "touch") return;
    const card = (event.target as Element | null)?.closest<HTMLElement>(".connection-card") ?? null;
    hoveredActionsCard = card;
    showConnectionActions(card);
  });
  connectionList.addEventListener("pointerleave", () => {
    hoveredActionsCard = null;
    if (!isCardKeyboardFocused(visibleActionsCard)) {
      hideConnectionActions();
    }
  });
  connectionList.addEventListener("focusin", event => {
    if (!lastInputWasKeyboard) return;
    const card = (event.target as Element | null)?.closest<HTMLElement>(".connection-card");
    showConnectionActions(card ?? null);
  });
  connectionList.addEventListener("focusout", event => {
    const card = (event.target as Element | null)?.closest<HTMLElement>(".connection-card");
    if (!card) return;
    const nextFocus = (event as FocusEvent).relatedTarget;
    window.setTimeout(() => {
      const current = visibleActionsCard;
      if (!current) return;
      if (current === card && nextFocus instanceof Node && card.contains(nextFocus)) return;
      if (current === hoveredActionsCard) return;
      const active = document.activeElement;
      if (active instanceof Node && current.contains(active)) return;
      hideConnectionActions();
    }, 0);
  });
  connectionList.addEventListener(
    "scroll",
    () => {
      if (!isCardKeyboardFocused(visibleActionsCard)) {
        hideConnectionActions();
      }
    },
    true,
  );
  window.addEventListener("blur", () => {
    hoveredActionsCard = null;
    hideConnectionActions();
  });

  $("#local-admin-toggle").addEventListener("click", () => {
    if (state.isElevated) {
      if (state.canDeelevate) {
        $<HTMLButtonElement>("#admin-launch-btn").click();
      } else {
        notify(t("titlebar.adminSystemLockedNotify"));
      }
      return;
    }
    const order: LocalShellPrivilege[] = ["ask", "standard", "admin"];
    const next = order[(order.indexOf(getLocalPrivilegeMode()) + 1) % order.length];
    state.workbench.settings.local_shell_privilege = next;
    syncLocalAdminToggle();
    void persistWorkbenchState();
  });

  const handlePrivilegeChoice = (choice: "standard" | "admin") => {
    const kind = pendingLocalShell;
    pendingLocalShell = null;
    if ($<HTMLInputElement>("#local-priv-remember").checked) {
      state.workbench.settings.local_shell_privilege = choice;
      syncLocalAdminToggle();
      void persistWorkbenchState();
    }
    $<HTMLDialogElement>("#local-shell-privilege-dialog").close();
    if (kind) {
      launchLocalShellWithPrivilege(kind, choice);
    }
  };

  $("#local-priv-standard").addEventListener("click", () => handlePrivilegeChoice("standard"));
  $("#local-priv-admin").addEventListener("click", () => handlePrivilegeChoice("admin"));

  document.querySelectorAll<HTMLButtonElement>("[data-local-shell]").forEach(btn =>
    btn.addEventListener("click", () => {
      const kind = btn.dataset.localShell as LocalShellKind;
      if (state.isElevated) {
        launchLocalShellWithPrivilege(kind, "admin");
        return;
      }
      const mode = getLocalPrivilegeMode();
      if (mode === "ask") {
        openLocalShellPrivilegeDialog(kind);
        return;
      }
      launchLocalShellWithPrivilege(kind, mode);
    }),
  );

  $<HTMLInputElement>("#connection-search").addEventListener("input", event => {
    state.connectionFilter = (event.target as HTMLInputElement).value;
    renderConnections();
  });

  $("#connection-search").addEventListener("keydown", event => {
    if (event.isComposing || event.key !== "ArrowDown") return;
    event.preventDefault();
    document.querySelector<HTMLButtonElement>("#connection-list .connection-open")?.focus();
  });
  $<HTMLSelectElement>("#connection-group-filter").addEventListener("change", event => {
    state.connectionGroupFilter = (event.target as HTMLSelectElement).value;
    renderConnections();
  });

  $<HTMLSelectElement>("#connection-sort").addEventListener("change", event => {
    state.connectionSort = (event.target as HTMLSelectElement).value as ConnectionSortMode;
    renderConnections();
  });

  $("#export-connections").addEventListener("click", async () => {
    const path = await dialogs.pickExportPath();
    if (!path) return;
    try {
      await flushWorkbenchState();
      const count = await api.exportConnections(path);
      notify(t("sidebar.exportSuccess", { count }));
    } catch (error) {
      notify(friendlyError(error), true);
    }
  });

  $("#import-connections").addEventListener("click", async () => {
    const path = await dialogs.pickImportPath();
    if (typeof path !== "string") return;
    try {
      await flushWorkbenchState();
      const count = await api.importConnections(path);
      await loadWorkbenchState();
      await loadConnections();
      notify(count > 0 ? t("sidebar.importSuccess", { count }) : t("sidebar.importEmpty"));
    } catch (error) {
      notify(friendlyError(error), true);
    }
  });

  $("#import-ssh-config").addEventListener("click", showSshConfigPreview);

  $("#welcome-recents").addEventListener("click", event => {
    const btn = (event.target as HTMLElement).closest<HTMLButtonElement>("[data-welcome-connect]");
    if (!btn) return;
    const profile = state.connections.get(btn.dataset.welcomeConnect!);
    if (profile) void startConnection(profile);
  });

  $("#connection-list").addEventListener("click", async event => {
    const target = event.target as HTMLElement;
    const actionButton = target.closest<HTMLButtonElement>(".connection-card-actions button");
    const actionCard = actionButton?.closest<HTMLElement>(".connection-card");
    if (actionCard) dismissConnectionActions(actionCard);

    const favBtn = target.closest<HTMLButtonElement>("[data-fav]");
    if (favBtn) {
      const id = favBtn.dataset.fav!;
      const meta = getConnectionMeta(id);
      setConnectionMeta(id, { ...meta, favorite: !meta.favorite });
      renderConnections();
      return;
    }

    const editBtn = target.closest<HTMLButtonElement>("[data-edit]");
    if (editBtn) {
      const profile = state.connections.get(editBtn.dataset.edit!);
      if (profile) openConnectionDialog(profile);
      return;
    }

    const dupBtn = target.closest<HTMLButtonElement>("[data-dup]");
    if (dupBtn) {
      try {
        await flushWorkbenchState();
        const copy = await api.duplicateConnection(dupBtn.dataset.dup!);
        await loadWorkbenchState();
        state.connections.set(copy.id, copy);
        renderConnections();
        notify(t("sidebar.dupSuccess", { name: copy.name }));
      } catch (error) {
        notify(friendlyError(error), true);
      }
      return;
    }

    const deleteButton = target.closest<HTMLButtonElement>("[data-delete]");
    if (deleteButton) {
      const profile = state.connections.get(deleteButton.dataset.delete!);
      if (!profile) return;
      const dependents = [...state.connections.values()]
        .filter(item => item.id !== profile.id && getConnectionMeta(item.id).jump_profile_ids.includes(profile.id))
        .map(item => item.name);
      const confirmMsg = dependents.length
        ? t("sidebar.delConfirmJumpInUse", {
          name: profile.name,
          dependents: dependents.join(getLanguage() === "zh-CN" ? "、" : ", "),
        })
        : t("sidebar.delConfirm", { name: profile.name });
      if (!window.confirm(confirmMsg)) return;
      try {
        await flushWorkbenchState();
        await api.deleteConnection(profile.id);
        state.connections.delete(profile.id);
        delete state.workbench.connection_meta[profile.id];
        renderConnections();
        notify(t("sidebar.delSuccess", { name: profile.name }));
      } catch (error) {
        notify(friendlyError(error), true);
      }
      return;
    }

    const card = target.closest<HTMLElement>("[data-profile]");
    if (card) {
      const profile = state.connections.get(card.dataset.profile!);
      if (profile) void startConnection(profile);
    }
  });
}
