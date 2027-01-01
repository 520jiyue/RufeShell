import { Channel, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open, save } from "@tauri-apps/plugin-dialog";
import { t } from "./i18n/index.ts";
import type {
  AppErrorCode,
  AppErrorPayload,
  AuthChallenge,
  ConflictPolicy,
  Connection,
  ConnectionDraft,
  ConnectionMeta,
  DockerComposeProject,
  DockerContainer,
  DockerImage,
  ElevationStatus,
  FileDiffEntry,
  FileLockReport,
  ForwardRuleDraft,
  ForwardRuleInfo,
  ListeningPort,
  LocalEntry,
  LocalShellKind,
  ProcessDetail,
  RemoteEntry,
  SessionEvent,
  Status,
  SystemMetrics,
  SystemdUnit,
  SshConfigEntry,
  SshConfigImportResult,
  TransferConflict,
  TransferDirection,
  TransferTask,
  WorkbenchState,
} from "./types.ts";

const APP_ERROR_CODES = new Set<AppErrorCode>([
  "validation",
  "storage",
  "credential",
  "password_required",
  "passphrase_required",
  "passphrase_invalid",
  "authentication_failed",
  "host_key_unknown",
  "connection_cancelled",
  "challenge_expired",
  "invalid_route",
  "default_ssh_config_missing",
  "interactive_failed",
  "agent_unavailable",
  "agent_rejected",
  "host_key_confirmation",
  "ssh",
  "sftp",
  "session_not_found",
  "io",
]);

function isAppErrorCode(value: unknown): value is AppErrorCode {
  return typeof value === "string" && APP_ERROR_CODES.has(value as AppErrorCode);
}

export function parseAppError(error: unknown): AppErrorPayload | null {
  if (error && typeof error === "object" && "code" in error) {
    const record = error as Record<string, unknown>;
    if (isAppErrorCode(record.code)) {
      return {
        code: record.code,
        message: typeof record.message === "string" ? record.message : undefined,
        detail: typeof record.detail === "string" ? record.detail : undefined,
      };
    }
  }
  if (typeof error === "string" && error.startsWith("{")) {
    try {
      const parsed: unknown = JSON.parse(error);
      if (parsed && typeof parsed === "object" && "code" in parsed) {
        return parseAppError(parsed);
      }
    } catch {
      // Not JSON; fall through to raw string handling
    }
  }
  return null;
}

export function getErrorCode(error: unknown): AppErrorCode | null {
  return parseAppError(error)?.code ?? null;
}

export function friendlyError(error: unknown): string {
  const parsed = parseAppError(error);
  if (parsed) {
    const detail = parsed.detail ?? parsed.message ?? "";
    switch (parsed.code) {
      case "password_required":
        return t("err.passwordRequired");
      case "passphrase_required":
        return t("err.passphraseRequired");
      case "passphrase_invalid":
        return t("err.passphraseInvalid");
      case "authentication_failed":
        return t("err.authFailed");
      case "host_key_unknown":
        return t("err.hostKeyUnknown");
      case "connection_cancelled":
        return t("err.connectionCancelled");
      case "challenge_expired":
        return t("err.challengeExpired");
      case "invalid_route":
        return t("err.invalidRoute");
      case "default_ssh_config_missing":
        return t("err.defaultSshConfigMissing");
      case "interactive_failed":
        return t("err.interactiveFailed");
      case "agent_unavailable":
        return t("err.agentUnavailable");
      case "agent_rejected":
        return t("err.agentRejected");
      case "session_not_found":
        return t("err.sessionNotFound");
      case "storage":
        return parsed.detail ? t("err.storage", { detail: parsed.detail }) : detail;
      case "credential":
        return parsed.detail ? t("err.credential", { detail: parsed.detail }) : detail;
      case "ssh":
        return parsed.detail ? t("err.ssh", { detail: parsed.detail }) : detail;
      case "sftp":
        return parsed.detail ? t("err.sftp", { detail: parsed.detail }) : detail;
      case "io":
        return parsed.detail ? t("err.io", { detail: parsed.detail }) : detail;
      case "validation":
        return detail;
      case "host_key_confirmation":
        return t("host.changedTitle");
    }
  }
  if (error instanceof Error) {
    return error.message;
  }
  return String(error);
}

export const api = {
  listConnections: () => invoke<Connection[]>("list_connections"),
  saveConnection: (
    draft: ConnectionDraft,
    password: string | null,
    meta?: ConnectionMeta,
    proxyPassword?: string | null,
  ) =>
    invoke<Connection>("save_connection", {
      draft,
      password,
      meta: meta ?? null,
      proxyPassword: proxyPassword ?? null,
    }),
  updateConnection: (
    id: string,
    draft: ConnectionDraft,
    password: string | null,
    meta?: ConnectionMeta,
    proxyPassword?: string | null,
  ) =>
    invoke<Connection>("update_connection", {
      id,
      draft,
      password,
      meta: meta ?? null,
      proxyPassword: proxyPassword ?? null,
    }),
  duplicateConnection: (id: string) =>
    invoke<Connection>("duplicate_connection", { id }),
  deleteConnection: (id: string) => invoke<void>("delete_connection", { id }),
  exportConnections: (path: string) => invoke<number>("export_connections", { path }),
  importConnections: (path: string) => invoke<number>("import_connections", { path }),
  previewSshConfig: (path?: string | null) =>
    invoke<SshConfigEntry[]>("preview_ssh_config", { path: path ?? null }),
  importSshConfig: (path: string | null, selections: Array<{
    entry: SshConfigEntry; name: string; identity: string | null; forward_agent: boolean;
  }>) => invoke<SshConfigImportResult>("import_ssh_config", { path, selections }),
  saveProxyPassword: (profileId: string, password: string | null) =>
    invoke<void>("save_proxy_password", { profileId, password }),
  loadWorkbenchState: () => invoke<WorkbenchState>("load_workbench_state"),
  saveWorkbenchState: (workbenchState: WorkbenchState) =>
    invoke<void>("save_workbench_state", { workbenchState }),
  saveTextLog: (path: string, content: string) =>
    invoke<number>("save_text_log", { path, content }),
  connectSaved: (profileId: string, timeoutSecs: number, attemptId: string, onPrompt: (message: AuthChallenge) => void) =>
    invoke<string>("connect_saved", { profileId, timeoutSecs, attemptId, challenges: new Channel(onPrompt) }),
  answerAuthChallenge: (attemptId: string, challengeId: string, responses: string[], remember: boolean) =>
    invoke<void>("answer_auth_challenge", { attemptId, challengeId, reply: { responses, remember } }),
  cancelConnection: (attemptId: string) => invoke<void>("cancel_connection", { attemptId }),
  isElevated: () => invoke<boolean>("is_elevated"),
  elevationStatus: () => invoke<ElevationStatus>("elevation_status"),
  relaunchAsAdmin: () => invoke<void>("relaunch_as_admin"),
  relaunchAsStandard: () => invoke<void>("relaunch_as_standard"),
  hideToTray: () => invoke<void>("hide_to_tray"),
  exitApp: () => invoke<void>("exit_app"),
  syncTrayLanguage: (language: string) => invoke<void>("sync_tray_language", { language }),
  appVersion: () => invoke<string>("app_version"),
  openLocalTerminal: (kind: LocalShellKind, elevated = false) =>
    invoke<string>("open_local_terminal", { kind, elevated }),
  sessionStatus: (sessionId: string) => invoke<Status>("session_status", { sessionId }),
  terminalInput: (sessionId: string, data: string) =>
    invoke<void>("terminal_input", { sessionId, data }),
  terminalResize: (sessionId: string, columns: number, rows: number) =>
    invoke<void>("terminal_resize", { sessionId, columns, rows }),
  disconnect: (sessionId: string) => invoke<void>("disconnect", { sessionId }),
  listDirectory: (sessionId: string, path: string) =>
    invoke<RemoteEntry[]>("list_directory", { sessionId, path }),
  resolveRemotePath: (sessionId: string, path: string) =>
    invoke<string>("resolve_remote_path", { sessionId, path }),
  classifyLocalPaths: (paths: string[]) =>
    invoke<{ files: string[]; dirs: string[] }>("classify_local_paths", { paths }),
  downloadFile: (sessionId: string, remotePath: string, localPath: string) =>
    invoke<number>("download_file", { sessionId, remotePath, localPath }),
  uploadFile: (sessionId: string, localPath: string, remotePath: string) =>
    invoke<number>("upload_file", { sessionId, localPath, remotePath }),
  readTextFile: (sessionId: string, remotePath: string) =>
    invoke<string>("read_text_file", { sessionId, remotePath }),
  writeTextFile: (
    sessionId: string,
    remotePath: string,
    text: string,
    createBackup?: boolean,
  ) =>
    invoke<void>("write_text_file", {
      sessionId,
      remotePath,
      text,
      createBackup: createBackup ?? null,
    }),
  createRemoteFile: (sessionId: string, path: string) =>
    invoke<void>("create_remote_file", { sessionId, path }),
  createRemoteDirectory: (sessionId: string, path: string) =>
    invoke<void>("create_remote_directory", { sessionId, path }),
  renameRemoteEntry: (sessionId: string, oldPath: string, newPath: string) =>
    invoke<void>("rename_remote_entry", { sessionId, oldPath, newPath }),
  deleteRemoteEntry: (sessionId: string, path: string, recursive: boolean) =>
    invoke<void>("delete_remote_entry", { sessionId, path, recursive }),
  getRemotePermissions: (sessionId: string, path: string) =>
    invoke<number>("get_remote_permissions", { sessionId, path }),
  setRemotePermissions: (sessionId: string, path: string, mode: number) =>
    invoke<void>("set_remote_permissions", { sessionId, path, mode }),

  // Transfer queue
  listTransfers: () => invoke<TransferTask[]>("list_transfers"),
  inspectTransferConflicts: (
    sessionId: string,
    direction: TransferDirection,
    pairs: [string, string][],
  ) =>
    invoke<TransferConflict[]>("inspect_transfer_conflicts", {
      sessionId,
      direction,
      pairs,
    }),
  enqueueTransfer: (params: {
    sessionId: string;
    direction: TransferDirection;
    localPath: string;
    remotePath: string;
    conflictPolicy: ConflictPolicy;
  }) => invoke<TransferTask>("enqueue_transfer", params),
  enqueueDirectoryTransfer: (params: {
    sessionId: string;
    direction: TransferDirection;
    localDir: string;
    remoteDir: string;
    conflictPolicy: ConflictPolicy;
  }) => invoke<TransferTask[]>("enqueue_directory_transfer", params),
  pauseTransfer: (id: string) => invoke<TransferTask>("pause_transfer", { id }),
  resumeTransfer: (id: string) => invoke<TransferTask>("resume_transfer", { id }),
  cancelTransfer: (id: string) => invoke<TransferTask>("cancel_transfer", { id }),
  clearFinishedTransfers: () => invoke<TransferTask[]>("clear_finished_transfers"),

  // Local FS & dual-pane diff
  localQuickPaths: () => invoke<[string, string][]>("local_quick_paths"),
  listLocalDirectory: (path: string) =>
    invoke<[string, LocalEntry[]]>("list_local_directory", { path }),
  compareLocalRemote: (sessionId: string, localDir: string, remoteDir: string) =>
    invoke<FileDiffEntry[]>("compare_local_remote", { sessionId, localDir, remoteDir }),

  // Port forwarding
  listForwards: (sessionId?: string | null) =>
    invoke<ForwardRuleInfo[]>("list_forwards", { sessionId: sessionId ?? null }),
  addForward: (sessionId: string, draft: ForwardRuleDraft) =>
    invoke<ForwardRuleInfo>("add_forward", { sessionId, draft }),
  startForward: (id: string) => invoke<ForwardRuleInfo>("start_forward", { id }),
  stopForward: (id: string) => invoke<ForwardRuleInfo>("stop_forward", { id }),
  removeForward: (id: string) => invoke<void>("remove_forward", { id }),

  // Host Ops
  listWslDistros: () => invoke<string[]>("list_wsl_distros"),
  listProcessesDetailed: (sessionId: string, distro?: string | null) =>
    invoke<ProcessDetail[]>("list_processes_detailed", { sessionId, distro: distro || null }),
  killProcess: (sessionId: string, pid: number, force: boolean, distro?: string | null) =>
    invoke<void>("kill_process", { sessionId, pid, force, distro: distro || null }),
  listSystemdServices: (sessionId: string, distro?: string | null) =>
    invoke<SystemdUnit[]>("list_systemd_services", { sessionId, distro: distro || null }),
  controlSystemdService: (
    sessionId: string,
    unit: string,
    action: string,
    distro?: string | null,
  ) =>
    invoke<void>("control_systemd_service", {
      sessionId,
      unit,
      action,
      distro: distro || null,
    }),
  readSystemdLogs: (sessionId: string, unit: string, lines = 120, distro?: string | null) =>
    invoke<string>("read_systemd_logs", { sessionId, unit, lines, distro: distro || null }),
  listDockerContainers: (sessionId: string, distro?: string | null) =>
    invoke<DockerContainer[]>("list_docker_containers", { sessionId, distro: distro || null }),
  controlDockerContainer: (
    sessionId: string,
    containerId: string,
    action: string,
    distro?: string | null,
  ) =>
    invoke<void>("control_docker_container", {
      sessionId,
      containerId,
      action,
      distro: distro || null,
    }),
  readDockerLogs: (
    sessionId: string,
    containerId: string,
    tail = 150,
    distro?: string | null,
  ) =>
    invoke<string>("read_docker_logs", {
      sessionId,
      containerId,
      tail,
      distro: distro || null,
    }),
  openDockerExec: (sessionId: string, containerId: string, distro?: string | null) =>
    invoke<string>("open_docker_exec", { sessionId, containerId, distro: distro || null }),
  listDockerImages: (sessionId: string, distro?: string | null) =>
    invoke<DockerImage[]>("list_docker_images", { sessionId, distro: distro || null }),
  removeDockerImage: (
    sessionId: string,
    imageId: string,
    force = false,
    distro?: string | null,
  ) =>
    invoke<void>("remove_docker_image", {
      sessionId,
      imageId,
      force,
      distro: distro || null,
    }),
  listDockerComposeProjects: (sessionId: string, distro?: string | null) =>
    invoke<DockerComposeProject[]>("list_docker_compose_projects", {
      sessionId,
      distro: distro || null,
    }),
  controlDockerCompose: (
    sessionId: string,
    project: string,
    action: string,
    distro?: string | null,
  ) =>
    invoke<void>("control_docker_compose", {
      sessionId,
      project,
      action,
      distro: distro || null,
    }),
  readDockerComposeLogs: (
    sessionId: string,
    project: string,
    tail = 200,
    distro?: string | null,
  ) =>
    invoke<string>("read_docker_compose_logs", {
      sessionId,
      project,
      tail,
      distro: distro || null,
    }),
  listListeningPorts: (sessionId: string, distro?: string | null) =>
    invoke<ListeningPort[]>("list_listening_ports", { sessionId, distro: distro || null }),
  detectFileLocks: (sessionId: string | null, path: string, distro?: string | null) =>
    invoke<FileLockReport>("detect_file_locks", { sessionId, path, distro: distro || null }),
  killLocalProcess: (pid: number, force: boolean) =>
    invoke<void>("kill_local_process", { pid, force }),
  revealLocalPath: (path: string) =>
    invoke<void>("reveal_local_path", { path }),

  systemMetrics: (sessionId: string, distro?: string | null) =>
    invoke<SystemMetrics>("system_metrics", { sessionId, distro: distro || null }),
};

export const dialogs = {
  pickPrivateKey: () => open({ multiple: false, title: t("dialog.pickKey") }),
  pickUploadFile: () => open({ multiple: true, title: t("dialog.pickUploadFiles") }),
  pickUploadDirectory: () => open({ directory: true, multiple: false, title: t("dialog.pickUploadDir") }),
  pickDownloadDirectory: () => open({ directory: true, multiple: false, title: t("dialog.pickDownloadDir") }),
  pickLockFile: () => open({ multiple: false, title: t("ops.locksPickFile") }),
  pickLockDirectory: () => open({ directory: true, multiple: false, title: t("ops.locksPickDir") }),
  pickSavePath: (defaultPath: string) => save({ defaultPath, title: t("dialog.pickSaveFile") }),
  pickExportPath: () =>
    save({
      defaultPath: "rufeshell-connections.json",
      title: t("dialog.pickExport"),
      filters: [{ name: t("dialog.filterJson"), extensions: ["json"] }],
    }),
  pickImportPath: () =>
    open({
      multiple: false,
      title: t("dialog.pickImport"),
      filters: [{ name: t("dialog.filterJson"), extensions: ["json"] }],
    }),
  pickSshConfigPath: () =>
    open({
      multiple: false,
      title: t("dialog.pickSshConfig"),
      filters: [{ name: "SSH config", extensions: ["*"] }],
    }),
  pickLogSavePath: (defaultName: string) =>
    save({
      defaultPath: defaultName,
      title: t("dialog.pickLogSave"),
      filters: [
        { name: t("dialog.filterLogs"), extensions: ["log", "txt"] },
        { name: t("dialog.filterAll"), extensions: ["*"] },
      ],
    }),
};

const noopUnlisten: UnlistenFn = () => {};

export function hasTauriRuntime(): boolean {
  return typeof window !== "undefined" && Boolean((window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__);
}

function safeListen<T>(eventName: string, handler: (payload: T) => void): Promise<UnlistenFn> {
  if (!hasTauriRuntime()) return Promise.resolve(noopUnlisten);
  return listen<T>(eventName, event => handler(event.payload));
}

export function onSessionEvent(handler: (event: SessionEvent) => void): Promise<UnlistenFn> {
  return safeListen<SessionEvent>("session-event", handler);
}

export function onSessionWarning(handler: (message: string) => void): Promise<UnlistenFn> {
  return safeListen<{ message: string }>("session-warning", payload => handler(payload.message));
}

export function onTransferEvent(handler: (task: TransferTask) => void): Promise<UnlistenFn> {
  return safeListen<TransferTask>("transfer-event", handler);
}

export function onCloseRequested(handler: () => void): Promise<UnlistenFn> {
  return safeListen<void>("app-close-requested", () => handler());
}

export const onDragDropEvent = (
  handler: Parameters<ReturnType<typeof getCurrentWebview>["onDragDropEvent"]>[0],
) => (hasTauriRuntime() ? getCurrentWebview().onDragDropEvent(handler) : Promise.resolve(noopUnlisten));
