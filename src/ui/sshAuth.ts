import { api, friendlyError } from "../api.ts";
import { t } from "../i18n/index.ts";
import { getConnectionMeta, state } from "../state.ts";
import type { AuthChallenge, Connection } from "../types.ts";
import { $ } from "../utils.ts";

interface Attempt {
  id: string;
  target: string;
  cancel: () => void;
}

// A reconnect can ask for a code while another host is waiting for trust.
// Keep each answer attached to its own IPC channel and challenge ID.
const questions = new Map<Attempt, AuthChallenge>();
let current: Attempt | undefined;

function dismiss(attempt: Attempt): void {
  questions.delete(attempt);
  if (current !== attempt) return;
  current = undefined;
  $("#auth-interactive-prompts").replaceChildren();
  $<HTMLInputElement>("#connection-password").value = "";
  $<HTMLDialogElement>("#connect-dialog").close();
  showNext();
}

function showNext(): void {
  if (current || !questions.size) return;
  const [attempt, challenge] = questions.entries().next().value!;
  current = attempt;
  const dialog = $<HTMLDialogElement>("#connect-dialog");
  const { profile, hop, total } = challenge;
  const isKey = challenge.kind === "host_key";
  const isCredential = challenge.kind === "credential";
  const password = $<HTMLInputElement>("#connection-password");
  const remember = $<HTMLInputElement>("#remember-password");
  const submit = $<HTMLButtonElement>("#accept-once");
  const save = $<HTMLButtonElement>("#accept-save");
  const container = $("#auth-interactive-prompts");
  const endpoint = profile.username + "@" + profile.host + ":" + profile.port;
  const alias = challenge.host_key_alias ? " · " + challenge.host_key_alias : "";
  $("#auth-route").textContent = t(hop === total ? "auth.target" : "auth.hop", { hop, total, name: attempt.target });
  $("#connect-target").textContent = endpoint + alias;
  $("#connect-error").textContent = "";
  $("#host-dialog-title").textContent = t("auth.title");
  dialog.querySelectorAll(".security-notice, .host-details, .dialog-footnote").forEach(el => el.classList.toggle("hidden", !isKey));
  $("#password-entry").classList.toggle("hidden", !isCredential);
  $("#auth-interactive").classList.toggle("hidden", challenge.kind !== "interactive");
  container.replaceChildren();
  password.value = "";
  remember.checked = false;
  submit.disabled = save.disabled = false;
  save.classList.toggle("hidden", !isKey);
  submit.textContent = t(isKey ? "host.acceptOnce" : "auth.submit");
  submit.classList.toggle("primary", !isKey);
  submit.classList.toggle("subtle", isKey);
  if (isKey) {
    const key = challenge.key;
    $("#host-dialog-title").textContent = t(key.changed ? "host.changedTitle" : "host.title");
    $("#host-notice").textContent = key.changed
      ? t("host.changedNotice", { fp: key.previous_fingerprint ?? "" })
      : t("host.unknownNotice");
    $("#host-algorithm").textContent = key.algorithm;
    $("#host-fingerprint").textContent = key.fingerprint;
  } else if (isCredential) {
    const isKeyFile = profile.auth === "private_key";
    $("#connection-password-label").textContent = t(isKeyFile ? "host.keyPassphrase" : "host.loginPwd");
    password.placeholder = t(isKeyFile ? "host.keyPassphrasePlaceholder" : "host.loginPwdPlaceholder");
    $("#remember-password-label").textContent = t(isKeyFile ? "host.rememberPassphrase" : "host.rememberPwd");
    $("#connect-error").textContent = friendlyError({ code: challenge.reason });
  } else {
    $("#auth-interactive-title").textContent = challenge.name;
    $("#auth-interactive-instructions").textContent = challenge.instructions;
    for (const prompt of challenge.prompts) {
      const label = document.createElement("label");
      label.textContent = prompt.prompt;
      const input = document.createElement("input");
      input.type = prompt.echo ? "text" : "password";
      input.autocomplete = "off";
      input.spellcheck = false;
      label.append(input);
      container.append(label);
    }
  }
  dialog.showModal();
  dialog.scrollTop = 0;
  if (isCredential) password.focus();
  if (challenge.kind === "interactive") container.querySelector("input")?.focus();
}

async function answer(saveKey: boolean): Promise<void> {
  const attempt = current;
  if (!attempt) return;
  const challenge = questions.get(attempt);
  const submit = $<HTMLButtonElement>("#accept-once");
  const save = $<HTMLButtonElement>("#accept-save");
  if (!challenge || submit.disabled) return;
  let responses: string[] = [];
  let remember = false;
  if (challenge.kind === "host_key") {
    remember = saveKey;
  } else if (challenge.kind === "credential") {
    const password = $<HTMLInputElement>("#connection-password");
    if (!password.value) return password.focus();
    responses = [password.value];
    remember = $<HTMLInputElement>("#remember-password").checked;
  } else {
    responses = Array.from(document.querySelectorAll<HTMLInputElement>("#auth-interactive-prompts input"), input => input.value);
  }
  submit.disabled = save.disabled = true;
  try {
    await api.answerAuthChallenge(attempt.id, challenge.challenge_id, responses, remember);
    if (questions.get(attempt) === challenge) dismiss(attempt);
  } catch (error) {
    if (questions.get(attempt) !== challenge) return;
    $("#connect-error").textContent = friendlyError(error);
    submit.disabled = save.disabled = false;
  }
}

export function initSshAuth(): void {
  const dialog = $<HTMLDialogElement>("#connect-dialog");
  dialog.addEventListener("cancel", event => {
    event.preventDefault();
    current?.cancel();
  });
  dialog.querySelectorAll("[data-auth-cancel]").forEach(button => button.addEventListener("click", () => current?.cancel()));
  dialog.addEventListener("keydown", event => {
    if (event.key === "Enter" && !event.isComposing && event.target instanceof HTMLInputElement) {
      event.preventDefault();
      void answer(false);
    }
  });
  $("#accept-once").addEventListener("click", () => void answer(false));
  $("#accept-save").addEventListener("click", () => void answer(true));
}

export async function connectSsh(profile: Connection, signal?: AbortSignal): Promise<string> {
  let finished = false;
  const attempt: Attempt = {
    id: crypto.randomUUID(),
    target: profile.name,
    cancel() {
      if (finished) return;
      finished = true;
      dismiss(attempt);
      void api.cancelConnection(attempt.id).catch(() => undefined);
    },
  };
  const timeout = getConnectionMeta(profile.id).connect_timeout_secs ?? state.workbench.settings.connect_timeout_secs;
  signal?.addEventListener("abort", attempt.cancel, { once: true });
  try {
    const sessionId = await api.connectSaved(profile.id, timeout, attempt.id, challenge => {
      if (finished) return;
      dismiss(attempt);
      questions.set(attempt, challenge);
      showNext();
    });
    if (finished) {
      await api.disconnect(sessionId).catch(() => undefined);
      state.pendingOutput.delete(sessionId);
      throw { code: "connection_cancelled" };
    }
    return sessionId;
  } finally {
    finished = true;
    signal?.removeEventListener("abort", attempt.cancel);
    dismiss(attempt);
  }
}
