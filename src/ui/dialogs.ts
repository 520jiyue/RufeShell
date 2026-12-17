import { api, dialogs, friendlyError } from "../api.ts";
import { t } from "../i18n/index.ts";
import { flushWorkbenchState, getConnectionMeta, state } from "../state.ts";
import type { AuthKind, Connection, ProxyKind, Session } from "../types.ts";
import { icon } from "../icons.ts";
import { initSshAuth } from "./sshAuth.ts";
import { syncSelectUI } from "./selects.ts";
import { $, notify } from "../utils.ts";

export interface DialogCallbacks {
  onConnectionSaved: () => void;
}

let callbacks: DialogCallbacks = {
  onConnectionSaved: () => {},
};

let editingConnectionId: string | null = null;
let jumpIds: string[] = [];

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
    $<HTMLSelectElement>('[name="proxy_kind"]').value = meta.proxy?.kind ?? "none";
    $<HTMLInputElement>('[name="proxy_host"]').value = meta.proxy?.host ?? "";
    $<HTMLInputElement>('[name="proxy_port"]').value = String(meta.proxy?.port ?? 8080);
    $<HTMLInputElement>('[name="proxy_username"]').value = meta.proxy?.username ?? "";
    setAuthFieldsVisibility(profileToEdit.auth, true);
  } else {
    $<HTMLInputElement>('[name="port"]').value = "22";
    $<HTMLInputElement>('[name="auth"][value="password"]').checked = true;
    $<HTMLInputElement>('[name="auto_reconnect"]').checked = true;
    $<HTMLSelectElement>('[name="proxy_kind"]').value = "none";
    $<HTMLInputElement>('[name="proxy_port"]').value = "8080";
    setAuthFieldsVisibility("password", false);
  }
  $("#proxy-fields").classList.toggle("hidden", $<HTMLSelectElement>('[name="proxy_kind"]').value === "none");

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
  choice.disabled = !choice.length || jumpIds.length >= 8;
  if (!choice.length) choice.add(new Option(t("conn.jumpEmpty"), ""));
  syncSelectUI(choice);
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

export async function openRemoteFile(
  session: Session,
  path: string,
  name: string,
  mode: "view" | "edit" = "edit",
): Promise<void> {
  if (state.busy) return;
  state.busy = true;
  try {
    const text = await api.readTextFile(session.id, path);
    const dialog = $<HTMLDialogElement>("#editor-dialog");
    dialog.dataset.session = session.id;
    dialog.dataset.path = path;
    $("#editor-title").textContent = mode === "view" ? t("editor.quickViewName", { name }) : name;
    $("#editor-path").textContent = path;
    const editor = $<HTMLTextAreaElement>("#file-editor");
    editor.value = text;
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
  if (!session || !remotePath || state.busy) return;

  state.busy = true;
  $("#editor-error").textContent = "";
  const saveButton = $<HTMLButtonElement>("#save-remote-file");
  saveButton.disabled = true;

  try {
    await api.writeTextFile(session.id, remotePath, $<HTMLTextAreaElement>("#file-editor").value);
    dialog.close();
    notify(t("editor.saved"));
  } catch (error) {
    $("#editor-error").textContent = friendlyError(error);
  } finally {
    state.busy = false;
    saveButton.disabled = false;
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
  $<HTMLSelectElement>('[name="proxy_kind"]').addEventListener("change", event => {
    $("#proxy-fields").classList.toggle("hidden", (event.currentTarget as HTMLSelectElement).value === "none");
  });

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
      const profile = editingConnectionId
        ? await api.updateConnection(editingConnectionId, draft, password)
        : await api.saveConnection(draft, password);

      const previousMeta = getConnectionMeta(profile.id);
      const wasEditing = Boolean(editingConnectionId);
      editingConnectionId = profile.id;
      state.workbench.connection_meta[profile.id] = {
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
      if (proxy?.username && proxyPassword) await api.saveProxyPassword(profile.id, proxyPassword);
      else if (!proxy?.username && existingMeta?.proxy?.username) await api.saveProxyPassword(profile.id, null);
      await flushWorkbenchState(true);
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

  document.querySelectorAll<HTMLButtonElement>(".close-editor").forEach(button =>
    button.addEventListener("click", () => $<HTMLDialogElement>("#editor-dialog").close()),
  );

  $("#save-remote-file").addEventListener("click", () => void saveEditorContents());

  $<HTMLTextAreaElement>("#file-editor").addEventListener("keydown", event => {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "s") {
      event.preventDefault();
      void saveEditorContents();
    }
  });
}
