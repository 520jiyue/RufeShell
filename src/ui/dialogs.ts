import { api, dialogs, friendlyError } from "../api.ts";
import { t } from "../i18n/index.ts";
import { defaultConnectionMeta, flushWorkbenchState, getActiveSession, getConnectionMeta, state } from "../state.ts";
import type { AuthKind, Connection, ProxyKind, Session } from "../types.ts";
import { icon } from "../icons.ts";
import { initSshAuth } from "./sshAuth.ts";
import { setSelectDisabled, setSelectValue } from "./selects.ts";
import { $, notify } from "../utils.ts";

export interface DialogCallbacks {
  onConnectionSaved: () => void;
}

let callbacks: DialogCallbacks = {
  onConnectionSaved: () => {},
};

let editingConnectionId: string | null = null;
let jumpIds: string[] = [];
let originalEditorText = "";
let editorLineEnding = "\n";

function syncProxyFields(): void {
  const disabled = $<HTMLSelectElement>('[name="proxy_kind"]').value === "none";
  const fields = $("#proxy-fields");
  fields.classList.toggle("hidden", disabled);
  fields.querySelectorAll("input").forEach(input => { input.disabled = disabled; });
}

function setAuthFieldsVisibility(auth: AuthKind, isEditing: boolean): void {
  $("#password-field").classList.toggle("hidden", auth !== "password");
  $("#private-key-field").classList.toggle("hidden", auth !== "private_key");
  $<HTMLInputElement>('[name="password"]').required = auth === "password" && !isEditing;
}

export function openConnectionDialog(profileToEdit?: Connection): void {
  const form = $<HTMLFormElement>("#connection-form");
  form.reset();
  editingConnectionId = profileToEdit?.id ?? null;

  const isEditing = Boolean(profileToEdit);
  const route = profileToEdit && getConnectionMeta(profileToEdit.id);
  $<HTMLDetailsElement>(".connection-routing").open = Boolean(route?.agent_forward || route?.proxy);
  jumpIds = [...(route?.jump_profile_ids ?? [])];
  $<HTMLInputElement>('[name="host_key_alias"]').value = route?.host_key_alias ?? "";
  $<HTMLDetailsElement>("#ssh-route").open = Boolean(jumpIds.length || route?.host_key_alias);
  renderJumpHosts();
  $("#connection-dialog-eyebrow").textContent = isEditing ? t("conn.eyebrowEdit") : t("conn.eyebrowNew");
  $("#connection-dialog-title").textContent = t(isEditing ? "conn.titleEdit" : "conn.titleNew");
  $("#connection-submit-btn").textContent = t(isEditing ? "conn.updateBtn" : "conn.saveBtn");
  $("#password-label-text").textContent = t(isEditing ? "conn.passwordEdit" : "conn.password");
  $<HTMLInputElement>('[name="password"]').placeholder = t(
    isEditing ? "conn.passwordEditPlaceholder" : "conn.passwordPlaceholder",
  );
  $("#key-passphrase-label-text").textContent = t(
    isEditing ? "conn.keyPassphraseEdit" : "conn.keyPassphrase",
  );
  $<HTMLInputElement>('[name="private_key_passphrase"]').placeholder = t(
    isEditing ? "conn.keyPassphraseEditPlaceholder" : "conn.keyPassphrasePlaceholder",
  );

  if (profileToEdit) {
    const meta = getConnectionMeta(profileToEdit.id);
    $<HTMLInputElement>('[name="name"]').value = profileToEdit.name;
    $<HTMLInputElement>('[name="host"]').value = profileToEdit.host;
    $<HTMLInputElement>('[name="port"]').value = String(profileToEdit.port);
    $<HTMLInputElement>('[name="username"]').value = profileToEdit.username;
    $<HTMLInputElement>(`[name="auth"][value="${profileToEdit.auth}"]`).checked = true;
    $<HTMLInputElement>('[name="private_key_path"]').value = profileToEdit.private_key_path ?? "";
    $<HTMLInputElement>('[name="group"]').value = meta.group;
    $<HTMLInputElement>('[name="tags"]').value = meta.tags.join(", ");
    $<HTMLInputElement>('[name="timeout"]').value = meta.connect_timeout_secs
      ? String(meta.connect_timeout_secs)
      : "";
    $<HTMLInputElement>('[name="favorite"]').checked = meta.favorite;
    $<HTMLInputElement>('[name="auto_reconnect"]').checked = meta.auto_reconnect ?? true;
    $<HTMLInputElement>('[name="agent_forward"]').checked = meta.agent_forward;
    setSelectValue($<HTMLSelectElement>('[name="proxy_kind"]'), meta.proxy?.kind ?? "none");
    $<HTMLInputElement>('[name="proxy_host"]').value = meta.proxy?.host ?? "";
    $<HTMLInputElement>('[name="proxy_port"]').value = String(meta.proxy?.port ?? 8080);
    $<HTMLInputElement>('[name="proxy_username"]').value = meta.proxy?.username ?? "";
    setAuthFieldsVisibility(profileToEdit.auth, true);
  } else {
    $<HTMLInputElement>('[name="port"]').value = "22";
    $<HTMLInputElement>('[name="auth"][value="password"]').checked = true;
    $<HTMLInputElement>('[name="auto_reconnect"]').checked = true;
    setSelectValue($<HTMLSelectElement>('[name="proxy_kind"]'), "none");
    $<HTMLInputElement>('[name="proxy_port"]').value = "8080";
    setAuthFieldsVisibility("password", false);
  }
  syncProxyFields();

  $("#form-error").textContent = "";
  $<HTMLDialogElement>("#connection-dialog").showModal();
  $<HTMLInputElement>('[name="name"]').focus();
}

function renderJumpHosts(): void {
  const choice = $<HTMLSelectElement>("#jump-choice");
  const list = $("#jump-list");
  list.replaceChildren();
  choice.replaceChildren();
  const label = (profile: Connection) => profile.name + " · " + profile.username + "@" + profile.host + ":" + profile.port;
  for (const profile of state.connections.values()) {
    if (profile.id !== editingConnectionId && !jumpIds.includes(profile.id)) {
      choice.add(new Option(label(profile), profile.id));
    }
  }
  const canAdd = choice.length > 0 && jumpIds.length < 8;
  if (!choice.length) choice.add(new Option(t("conn.jumpEmpty"), ""));
  setSelectDisabled(choice, !canAdd);
  $<HTMLButtonElement>("#jump-add").disabled = choice.disabled;
  jumpIds.forEach((id, index) => {
    const profile = state.connections.get(id);
    const row = document.createElement("div");
    const text = document.createElement("span");
    text.textContent = (index + 1) + ". " + (profile ? label(profile) : t("conn.jumpMissing"));
    row.append(text);
    for (const action of ["up", "down", "remove"] as const) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "icon-button";
      button.title = t(action === "remove" ? "conn.jumpRemove" : action === "up" ? "conn.jumpMoveUp" : "conn.jumpMoveDown");
      button.setAttribute("aria-label", button.title);
      button.innerHTML = icon(action === "remove" ? "trash" : action === "up" ? "chevronUp" : "chevronDown");
      button.disabled = (action === "up" && index === 0) || (action === "down" && index === jumpIds.length - 1);
      button.onclick = () => {
        jumpIds.splice(index, 1);
        if (action !== "remove") jumpIds.splice(index + (action === "up" ? -1 : 1), 0, id);
        renderJumpHosts();
      };
      row.append(button);
    }
    list.append(row);
  });
}

function setEditorMode(readOnly: boolean): void {
  const name = $("#editor-dialog").dataset.name ?? "";
  $("#editor-title").textContent = readOnly ? t("editor.quickViewName", { name }) : name;
  $<HTMLTextAreaElement>("#file-editor").readOnly = readOnly;
  $("#editor-hint").textContent = t(readOnly ? "editor.readOnly" : "editor.footer");
  $("#save-remote-file").textContent = t(readOnly ? "common.edit" : "editor.saveBtn");
}

export async function openRemoteFile(
  session: Session,
  path: string,
  name: string,
  mode: "view" | "edit" = "edit",
): Promise<void> {
  if (state.busy) return;
  state.busy = true;
  try {
    const id = session.id;
    const text = await api.readTextFile(id, path);
    if (getActiveSession() !== session || session.id !== id) return;
    const dialog = $<HTMLDialogElement>("#editor-dialog");
    dialog.dataset.session = session.id;
    dialog.dataset.path = path;
    dialog.dataset.name = name;
    setEditorMode(mode === "view");
    $("#editor-path").textContent = path;
    const editor = $<HTMLTextAreaElement>("#file-editor");
    // Textareas expose every line break as LF, even for remote CRLF files.
    editorLineEnding = text.match(/\r\n|\r|\n/)?.[0] ?? "\n";
    editor.value = text;
    originalEditorText = editor.value;
    $("#editor-error").textContent = "";
    dialog.showModal();
    editor.focus();
  } catch (error) {
    notify(friendlyError(error), true);
  } finally {
    state.busy = false;
  }
}

async function saveEditorContents(): Promise<void> {
  const dialog = $<HTMLDialogElement>("#editor-dialog");
  const session = state.sessions.get(dialog.dataset.session ?? "");
  const remotePath = dialog.dataset.path;
  const editor = $<HTMLTextAreaElement>("#file-editor");
  if (!dialog.open || editor.readOnly || state.busy || !remotePath) return;
  if (editor.value === originalEditorText) {
    dialog.close();
    return;
  }
  if (!session || session.status !== "connected") {
    $("#editor-error").textContent = t("term.notConnected");
    return;
  }

  state.busy = true;
  $("#editor-error").textContent = "";
  const saveButton = $<HTMLButtonElement>("#save-remote-file");
  saveButton.disabled = true;
  editor.readOnly = true;

  try {
    await api.writeTextFile(session.id, remotePath, editor.value.replaceAll("\n", editorLineEnding));
    dialog.close();
    notify(t("editor.saved"));
  } catch (error) {
    $("#editor-error").textContent = friendlyError(error);
  } finally {
    state.busy = false;
    saveButton.disabled = false;
    editor.readOnly = false;
  }
}

export function initDialogs(nextCallbacks: DialogCallbacks): void {
  callbacks = nextCallbacks;

  initSshAuth();
  const form = $<HTMLFormElement>("#connection-form");
  form.addEventListener("input", event => {
    if (event.target instanceof HTMLInputElement && ["host", "port", "username", "host_key_alias"].includes(event.target.name)) {
      $<HTMLInputElement>('[name="agent_forward"]').checked = false;
    }
  });
  $("#jump-add").addEventListener("click", () => {
    const id = $<HTMLSelectElement>("#jump-choice").value;
    if (id && !jumpIds.includes(id) && jumpIds.length < 8) jumpIds.push(id);
    renderJumpHosts();
  });
  $("#connection-dialog").addEventListener("close", () => {
    $<HTMLInputElement>('[name="password"]').value = "";
    $<HTMLInputElement>('[name="private_key_passphrase"]').value = "";
    $<HTMLInputElement>('[name="proxy_password"]').value = "";
  });

  document.querySelectorAll<HTMLButtonElement>(".close-dialog").forEach(button =>
    button.addEventListener("click", () => button.closest("dialog")?.close()),
  );

  document.querySelectorAll<HTMLInputElement>('[name="auth"]').forEach(input =>
    input.addEventListener("change", () => setAuthFieldsVisibility(input.value as AuthKind, Boolean(editingConnectionId))),
  );
  $<HTMLSelectElement>('[name="proxy_kind"]').addEventListener("change", syncProxyFields);

  $("#choose-key").addEventListener("click", async () => {
    const path = await dialogs.pickPrivateKey();
    if (typeof path === "string") {
      $<HTMLInputElement>('[name="private_key_path"]').value = path;
    }
  });

  form.addEventListener("submit", async event => {
    event.preventDefault();
    const form = event.currentTarget as HTMLFormElement;
    const data = new FormData(form);
    const submitBtn = $<HTMLButtonElement>("#connection-submit-btn");
    submitBtn.disabled = true;

    const auth = (data.get("auth") as AuthKind) ?? "password";
    const draft = {
      name: String(data.get("name") ?? ""),
      host: String(data.get("host") ?? ""),
      port: Number(data.get("port")),
      username: String(data.get("username") ?? ""),
      auth,
      private_key_path: (data.get("private_key_path") as string) || null,
    };
    const field = auth === "private_key" ? "private_key_passphrase" : "password";
    const password = auth === "keyboard_interactive" ? null : String(data.get(field) ?? "") || null;
    const timeoutRaw = Number(data.get("timeout"));
    const tags = String(data.get("tags") ?? "")
      .split(/[,，]/)
      .map(item => item.trim())
      .filter(Boolean);
    const existingMeta = editingConnectionId ? getConnectionMeta(editingConnectionId) : null;
    const proxyKind = String(data.get("proxy_kind") ?? "none");
    const proxy = proxyKind === "http" || proxyKind === "socks5"
      ? {
          kind: proxyKind as ProxyKind,
          host: String(data.get("proxy_host") ?? "").trim(),
          port: Number(data.get("proxy_port")),
          username: String(data.get("proxy_username") ?? "").trim(),
        }
      : null;
    const proxyPassword = (data.get("proxy_password") as string) || null;
    if (proxy && (!proxy.host || !Number.isInteger(proxy.port) || proxy.port < 1 || proxy.port > 65535)) {
      $("#form-error").textContent = t("conn.proxyInvalid");
      submitBtn.disabled = false;
      return;
    }
    if (proxy?.username && !proxyPassword && (
      !existingMeta?.proxy || existingMeta.proxy.kind !== proxy.kind ||
      existingMeta.proxy.host !== proxy.host || existingMeta.proxy.port !== proxy.port ||
      existingMeta.proxy.username !== proxy.username
    )) {
      $("#form-error").textContent = t("conn.proxyPasswordRequired");
      submitBtn.disabled = false;
      return;
    }
    const hostKeyAlias = String(data.get("host_key_alias") ?? "").trim() || null;

    try {
      if (jumpIds.some(id => !state.connections.has(id)) || (hostKeyAlias && /^#|\s/.test(hostKeyAlias))) {
        throw new Error(t("err.invalidRoute"));
      }
      const wasEditing = Boolean(editingConnectionId);
      const previousMeta = editingConnectionId ? getConnectionMeta(editingConnectionId) : defaultConnectionMeta();
      const nextMeta = {
        ...previousMeta,
        group: String(data.get("group") ?? "").trim(),
        tags,
        favorite: $<HTMLInputElement>('[name="favorite"]').checked,
        sort_order: previousMeta.sort_order,
        connect_timeout_secs:
          Number.isFinite(timeoutRaw) && timeoutRaw >= 3 ? Math.min(120, timeoutRaw) : null,
        auto_reconnect: $<HTMLInputElement>('[name="auto_reconnect"]').checked,
        agent_forward: data.has("agent_forward"),
        proxy,
        jump_profile_ids: [...jumpIds],
        host_key_alias: hostKeyAlias,
      };
      await flushWorkbenchState(true);
      const profile = editingConnectionId
        ? await api.updateConnection(editingConnectionId, draft, password, nextMeta, proxyPassword)
        : await api.saveConnection(draft, password, nextMeta, proxyPassword);

      state.workbench.connection_meta[profile.id] = nextMeta;
      state.connections.set(profile.id, profile);
      callbacks.onConnectionSaved();
      $<HTMLDialogElement>("#connection-dialog").close();
      notify(t(wasEditing ? "conn.updatedNotify" : "conn.savedNotify"));
      editingConnectionId = null;
    } catch (error) {
      $("#form-error").textContent = friendlyError(error);
    } finally {
      submitBtn.disabled = false;
    }
  });

  const editorDialog = $<HTMLDialogElement>("#editor-dialog");
  const editor = $<HTMLTextAreaElement>("#file-editor");
  const saveButton = $<HTMLButtonElement>("#save-remote-file");
  const canCloseEditor = () => !saveButton.disabled
    && (editor.value === originalEditorText || window.confirm(t("editor.discard")));
  editorDialog.addEventListener("cancel", event => {
    if (!canCloseEditor()) event.preventDefault();
  });
  editorDialog.addEventListener("close", () => {
    if (editorDialog.open) return;
    editor.value = "";
    originalEditorText = "";
  });
  document.querySelectorAll<HTMLButtonElement>(".close-editor").forEach(button =>
    button.addEventListener("click", () => {
      if (canCloseEditor()) editorDialog.close();
    }),
  );
  saveButton.addEventListener("click", () => {
    if (editor.readOnly) {
      setEditorMode(false);
      editor.focus();
    } else {
      void saveEditorContents();
    }
  });
  editorDialog.addEventListener("keydown", event => {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "s") {
      event.preventDefault();
      void saveEditorContents();
    }
  });
}
