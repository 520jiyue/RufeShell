import { api, dialogs, friendlyError } from "../api.ts";
import { formatLocaleClock, onLanguageChange, t } from "../i18n/index.ts";
import { icon } from "../icons.ts";
import {
  getActiveSession,
  isWslSession,
  persistWorkbenchState,
  state,
  supportsLinuxOps,
  supportsOps,
  supportsSftp,
} from "../state.ts";
import type {
  AlertRule,
  DockerComposeProject,
  DockerContainer,
  DockerImage,
  FileLockReport,
  ForwardKind,
  ForwardRuleInfo,
  ListeningPort,
  MetricsPoint,
  OpsTab,
  ProcessDetail,
  Session,
  SystemdUnit,
} from "../types.ts";
import { $, escapeHtml, formatBytes, notify } from "../utils.ts";
import { clearRows, renderRows } from "./rows.ts";
import { setSelectValue } from "./selects.ts";

let cachedPorts: ListeningPort[] = [];
type LockPanel = "ops" | "quick";
interface LockScan {
  report: FileLockReport | null;
  busy: boolean;
  error: string;
}

function newLockScan(): LockScan {
  return { report: null, busy: false, error: "" };
}

const lockScans = { ops: newLockScan(), quick: newLockScan() };
let opsSessionId = "";
let opsDistro: string | undefined;
let opsRequest = 0;
let lastLockPath = "";
let cachedProcesses: ProcessDetail[] = [];
let cachedServices: SystemdUnit[] = [];
let cachedDocker: DockerContainer[] = [];
let cachedDockerImages: DockerImage[] = [];
let cachedComposeProjects: DockerComposeProject[] = [];
let cachedForwards: ForwardRuleInfo[] = [];
let cachedWslDistros: string[] | null = null;
let activeDockerView: "containers" | "images" | "compose" = "containers";
let onDockerExec: (parent: Session, containerId: string, containerName: string) => void = () => {};
let activeLogFetcher: (() => Promise<string>) | null = null;
let activeLogRawText = "";
let activeLogFileName = "ops-runtime.log";
let activeLogTimer: number | undefined;
let activeLogBusy = false;
let logRequest = 0;

export function setDockerExecHandler(
  handler: (parent: Session, containerId: string, containerName: string) => void,
): void {
  onDockerExec = handler;
}

function renderWslDistroOptions(session: Session): void {
  const select = $<HTMLSelectElement>("#ops-wsl-distro");
  const distros = cachedWslDistros ?? [];
  const current = session.wslDistro ?? "";
  select.innerHTML = [
    `<option value="">${escapeHtml(t("ops.wslDistroDefault"))}</option>`,
    ...distros.map(
      name => `<option value="${escapeHtml(name)}">${escapeHtml(name)}</option>`,
    ),
  ].join("");
  setSelectValue(select, current && distros.includes(current) ? current : "");
}

async function syncWslDistroSelector(session: Session): Promise<void> {
  const wrap = $("#ops-wsl-distro-wrap");
  if (!isWslSession(session)) {
    wrap.classList.add("hidden");
    return;
  }
  wrap.classList.remove("hidden");
  renderWslDistroOptions(session);
  if (cachedWslDistros === null) {
    try {
      cachedWslDistros = await api.listWslDistros();
      if (getActiveSession()?.id === session.id && isWslSession(session)) {
        renderWslDistroOptions(session);
      }
    } catch {
      cachedWslDistros = [];
    }
  }
}

function renderChartSvg(
  values: number[],
  maxVal: number,
  color: string,
  secondaryValues?: number[],
  secondaryColor?: string,
): string {
  const safeMax = Math.max(1, maxVal);
  const makePoints = (arr: number[]) =>
    arr
      .map((val, idx) => {
        const x = arr.length <= 1 ? 0 : (idx / (arr.length - 1)) * 100;
        const y = 38 - Math.min(1, Math.max(0, val / safeMax)) * 34;
        return `${x.toFixed(2)},${y.toFixed(2)}`;
      })
      .join(" ");

  const p1 = makePoints(values);
  const area1 = values.length ? `0,40 ${p1} 100,40` : "";
  const p2 = secondaryValues ? makePoints(secondaryValues) : "";

  return `
    <svg class="ops-trend-svg" viewBox="0 0 100 40" preserveAspectRatio="none">
      ${area1 ? `<polygon points="${area1}" fill="${color}" fill-opacity="0.16" />` : ""}
      ${p1 ? `<polyline points="${p1}" fill="none" stroke="${color}" stroke-width="1.6" vector-effect="non-scaling-stroke" />` : ""}
      ${p2 && secondaryColor ? `<polyline points="${p2}" fill="none" stroke="${secondaryColor}" stroke-width="1.5" vector-effect="non-scaling-stroke" />` : ""}
    </svg>
  `;
}

function renderTrendsView(session: Session): void {
  const series: MetricsPoint[] = state.metricsSeries.get(session.id) ?? [];
  const peaks = state.metricsPeaks.get(session.id) ?? {
    cpu: 0,
    memory: 0,
    disk: 0,
    rxRate: 0,
    txRate: 0,
  };
  const latest = series[series.length - 1];
  const maxNet = Math.max(1024, peaks.rxRate, peaks.txRate);

  const rulesHtml = state.workbench.settings.alert_rules
    .map(
      rule => `
        <div class="alert-rule-row" data-alert-id="${escapeHtml(rule.id)}">
          <label class="check-pill">
            <input type="checkbox" data-rule-enabled="${escapeHtml(rule.id)}" ${rule.enabled ? "checked" : ""} />
            <select data-rule-metric="${escapeHtml(rule.id)}">
              <option value="cpu" ${rule.metric === "cpu" ? "selected" : ""}>${escapeHtml(t("ops.metricOptCpu"))}</option>
              <option value="memory" ${rule.metric === "memory" ? "selected" : ""}>${escapeHtml(t("ops.metricOptMem"))}</option>
              <option value="disk" ${rule.metric === "disk" ? "selected" : ""}>${escapeHtml(t("ops.metricOptDisk"))}</option>
              <option value="swap" ${rule.metric === "swap" ? "selected" : ""}>${escapeHtml(t("ops.metricOptSwap"))}</option>
            </select>
          </label>
          <span class="rule-op">&gt;</span>
          <input type="number" min="10" max="99" value="${rule.threshold}" data-rule-threshold="${escapeHtml(rule.id)}" />
          <span>%</span>
          <span class="rule-cool-label">${escapeHtml(t("ops.alertCooldown"))}</span>
          <input type="number" min="5" max="3600" value="${rule.cooldown_secs}" data-rule-cooldown="${escapeHtml(rule.id)}" />
          <span>${escapeHtml(t("ops.alertSec"))}</span>
          <button type="button" class="icon-button" data-rule-del="${escapeHtml(rule.id)}" title="${escapeHtml(t("ops.alertRuleDel"))}">${icon("trash")}</button>
        </div>
      `,
    )
    .join("");

  const logsHtml = state.alertLogs
    .slice(0, 20)
    .map(
      log => `
        <div class="alert-log-row">
          <span class="alert-badge">${escapeHtml(log.metric.toUpperCase())}</span>
          <span>${t("ops.alertLogItem", { server: escapeHtml(log.server_name), value: log.value.toFixed(1), threshold: log.threshold })}</span>
          <small>${formatLocaleClock(new Date(log.timestamp * 1000))}</small>
        </div>
      `,
    )
    .join("") || `<div class="empty-drawer small-pad">${escapeHtml(t("ops.alertNoLogs"))}</div>`;

  $("#ops-trends-panel").innerHTML = `
    <div class="ops-trends-grid">
      <div class="ops-chart-card">
        <div class="ops-chart-head">
          <span>${escapeHtml(t("ops.trendCpuTitle", { count: series.length }))}</span>
          <strong>${escapeHtml(t("ops.trendCurrentPeak", { cur: latest ? latest.cpu.toFixed(1) : "0.0", peak: peaks.cpu.toFixed(1) }))}</strong>
        </div>
        ${renderChartSvg(series.map(p => p.cpu), 100, "var(--accent)")}
      </div>
      <div class="ops-chart-card">
        <div class="ops-chart-head">
          <span>${escapeHtml(t("ops.trendMemTitle"))}</span>
          <strong>${escapeHtml(t("ops.trendCurrentPeak", { cur: latest ? latest.memory.toFixed(1) : "0.0", peak: peaks.memory.toFixed(1) }))}</strong>
        </div>
        ${renderChartSvg(series.map(p => p.memory), 100, "var(--sky)")}
      </div>
      <div class="ops-chart-card">
        <div class="ops-chart-head">
          <span>${escapeHtml(t("ops.trendNetTitle"))}</span>
          <strong>${escapeHtml(t("ops.trendNetNow", { rx: formatBytes(peaks.rxRate), tx: formatBytes(peaks.txRate) }))}</strong>
        </div>
        ${renderChartSvg(
          series.map(p => p.rxRate),
          maxNet,
          "var(--sky)",
          series.map(p => p.txRate),
          "var(--violet)",
        )}
      </div>
      <div class="ops-chart-card">
        <div class="ops-chart-head">
          <span>${escapeHtml(t("ops.trendDiskTitle"))}</span>
          <strong>${escapeHtml(t("ops.trendCurrentPeak", { cur: latest ? latest.disk.toFixed(1) : "0.0", peak: peaks.disk.toFixed(1) }))}</strong>
        </div>
        ${renderChartSvg(series.map(p => p.disk), 100, "var(--warn)")}
      </div>
    </div>

    <div class="ops-alerts-grid">
      <section class="ops-subcard">
        <div class="ops-subcard-head">
          <h3>${icon("bell")} ${escapeHtml(t("ops.alertRulesTitle"))}</h3>
          <button id="add-alert-rule-btn" type="button" class="subtle">${icon("plus")} ${escapeHtml(t("ops.alertAddRule"))}</button>
        </div>
        <div id="alert-rules-list">${rulesHtml}</div>
      </section>
      <section class="ops-subcard">
        <div class="ops-subcard-head">
          <h3>${escapeHtml(t("ops.alertLogsTitle"))}</h3>
          <button id="clear-alert-logs-btn" type="button" class="subtle">${escapeHtml(t("ops.alertClear"))}</button>
        </div>
        <div class="alert-logs-list">${logsHtml}</div>
      </section>
    </div>
  `;

  $("#add-alert-rule-btn").addEventListener("click", () => {
    const newRule: AlertRule = {
      id: `alert-${Date.now()}`,
      metric: "cpu",
      threshold: 85,
      cooldown_secs: 60,
      enabled: true,
    };
    state.workbench.settings.alert_rules.push(newRule);
    void persistWorkbenchState();
    renderTrendsView(session);
  });

  $("#clear-alert-logs-btn").addEventListener("click", () => {
    state.alertLogs = [];
    renderTrendsView(session);
  });

  $("#alert-rules-list").addEventListener("change", event => {
    const target = event.target as HTMLElement;
    const id =
      target.dataset.ruleEnabled ??
      target.dataset.ruleMetric ??
      target.dataset.ruleThreshold ??
      target.dataset.ruleCooldown;
    if (!id) return;
    const rule = state.workbench.settings.alert_rules.find(r => r.id === id);
    if (!rule) return;

    if (target.dataset.ruleEnabled) rule.enabled = (target as HTMLInputElement).checked;
    if (target.dataset.ruleMetric) rule.metric = (target as HTMLSelectElement).value as AlertRule["metric"];
    if (target.dataset.ruleThreshold) rule.threshold = Math.max(10, Math.min(99, Number((target as HTMLInputElement).value) || 85));
    if (target.dataset.ruleCooldown) rule.cooldown_secs = Math.max(5, Math.min(3600, Number((target as HTMLInputElement).value) || 60));
    void persistWorkbenchState();
  });

  $("#alert-rules-list").addEventListener("click", event => {
    const del = (event.target as HTMLElement).closest<HTMLButtonElement>("[data-rule-del]");
    if (!del) return;
    state.workbench.settings.alert_rules = state.workbench.settings.alert_rules.filter(
      r => r.id !== del.dataset.ruleDel,
    );
    void persistWorkbenchState();
    renderTrendsView(session);
  });
}

function renderProcessesList(reset = false): void {
  const query = $<HTMLInputElement>("#ops-proc-search").value.trim().toLowerCase();
  const sort = $<HTMLSelectElement>("#ops-proc-sort").value;

  const filtered = cachedProcesses
    .filter(p => {
      if (!query) return true;
      return `${p.pid} ${p.user} ${p.command}`.toLowerCase().includes(query);
    })
    .sort((a, b) => {
      if (sort === "mem") return b.memory_bytes - a.memory_bytes;
      if (sort === "pid") return a.pid - b.pid;
      if (sort === "name") return a.command.localeCompare(b.command);
      return b.cpu_percent - a.cpu_percent;
    });

  $("#ops-proc-count").textContent = query ? `${filtered.length} / ${cachedProcesses.length}` : String(filtered.length);
  renderRows($("#ops-proc-list"), filtered, 44, p => `
    <div class="ops-table-row proc-cols" data-row-key="${p.pid}:${escapeHtml(p.command)}">
      <span class="mono">${p.pid}</span>
      <span class="ops-cmd-cell" title="${escapeHtml(p.user)}">${escapeHtml(p.user)}</span>
      <span class="mono ${p.cpu_percent >= 50 ? "text-warn" : ""}">${p.cpu_percent.toFixed(1)}%</span>
      <span class="mono">${formatBytes(p.memory_bytes)}</span>
      <span class="mono">${escapeHtml(p.stat)}</span>
      <span class="ops-cmd-cell" title="${escapeHtml(p.command)}">${escapeHtml(p.command)}</span>
      <div class="ops-row-actions">
        <button type="button" class="subtle" data-proc-term="${p.pid}" data-cmd="${escapeHtml(p.command)}" title="${escapeHtml(t("ops.procEndTitle"))}">${escapeHtml(t("ops.procEnd"))}</button>
        <button type="button" class="subtle danger-ghost" data-proc-kill="${p.pid}" data-cmd="${escapeHtml(p.command)}" title="${escapeHtml(t("ops.procKillTitle"))}">${escapeHtml(t("ops.procKill"))}</button>
      </div>
    </div>
  `, `<div class="empty-drawer">${escapeHtml(t("ops.procEmpty"))}</div>`, reset);
}

function renderServicesList(): void {
  const query = $<HTMLInputElement>("#ops-svc-search").value.trim().toLowerCase();
  const filter = $<HTMLSelectElement>("#ops-svc-filter").value;

  const filtered = cachedServices.filter(svc => {
    if (filter !== "all" && svc.active !== filter) return false;
    if (!query) return true;
    return `${svc.unit} ${svc.description}`.toLowerCase().includes(query);
  });

  $("#ops-svc-list").innerHTML =
    filtered
      .map(svc => {
        const running = svc.active === "active";
        return `
          <div class="ops-table-row svc-cols">
            <span class="mono" title="${escapeHtml(svc.unit)}">${escapeHtml(svc.unit)}</span>
            <span><span class="state-pill ${svc.active}">${escapeHtml(svc.active)}/${escapeHtml(svc.sub)}</span></span>
            <span class="ops-cmd-cell" title="${escapeHtml(svc.description)}">${escapeHtml(svc.description)}</span>
            <div class="ops-row-actions">
              <button type="button" class="subtle" data-svc-logs="${escapeHtml(svc.unit)}">${escapeHtml(t("common.logs"))}</button>
              ${
                running
                  ? `<button type="button" class="subtle" data-svc-act="restart" data-unit="${escapeHtml(svc.unit)}">${escapeHtml(t("common.restart"))}</button>
                     <button type="button" class="subtle danger-ghost" data-svc-act="stop" data-unit="${escapeHtml(svc.unit)}">${escapeHtml(t("common.stop"))}</button>`
                  : `<button type="button" class="primary" data-svc-act="start" data-unit="${escapeHtml(svc.unit)}">${escapeHtml(t("common.start"))}</button>`
              }
            </div>
          </div>
        `;
      })
      .join("") || `<div class="empty-drawer">${escapeHtml(t("ops.svcEmpty"))}</div>`;
}

function parseDockerStatus(statusText: string): { main: string; detail: string; health: string } {
  let text = statusText.trim();
  let health = "";
  const healthMatch = text.match(/\((healthy|unhealthy|health: starting)\)$/i);
  if (healthMatch) {
    health = healthMatch[1];
    text = text.slice(0, healthMatch.index).trim();
  }
  const exitedMatch = text.match(/^(Exited\s+\(\d+\))\s+(.+)$/i);
  if (exitedMatch) {
    return { main: exitedMatch[1], detail: exitedMatch[2], health };
  }
  return { main: text || "—", detail: "", health };
}

function renderDockerPorts(portsText: string): string {
  const raw = portsText.trim();
  if (!raw) return `<span class="docker-port-empty">${escapeHtml(t("ops.dockerNoPorts"))}</span>`;
  const items = raw
    .split(",")
    .map(p => p.trim())
    .filter(Boolean);
  const shown = items.slice(0, 3);
  const more = items.length - shown.length;
  return `
    <div class="docker-ports-wrap" title="${escapeHtml(raw)}">
      ${shown
        .map(p => `<span class="docker-port-chip">${escapeHtml(p.replaceAll("->", " → "))}</span>`)
        .join("")}
      ${more > 0 ? `<span class="docker-port-more">+${more}</span>` : ""}
    </div>
  `;
}

function renderDockerList(): void {
  const query = $<HTMLInputElement>("#ops-docker-search").value.trim().toLowerCase();
  const stateFilter = $<HTMLSelectElement>("#ops-docker-filter")?.value ?? "all";
  const runningTotal = cachedDocker.filter(c => c.state.toLowerCase() === "running").length;
  const summaryEl = document.querySelector<HTMLElement>("#ops-docker-summary");
  if (summaryEl) {
    summaryEl.textContent = t("ops.dockerSummary", { running: runningTotal, total: cachedDocker.length });
  }

  const filtered = cachedDocker.filter(c => {
    const isRunning = c.state.toLowerCase() === "running";
    if (stateFilter === "running" && !isRunning) return false;
    if (stateFilter === "stopped" && isRunning) return false;
    if (!query) return true;
    return `${c.name} ${c.image} ${c.id}`.toLowerCase().includes(query);
  });

  $("#ops-docker-list").innerHTML =
    filtered
      .map(c => {
        const running = c.state.toLowerCase() === "running";
        const { main, detail, health } = parseDockerStatus(c.status);
        const healthBadge = health
          ? `<span class="docker-health-tag ${health.toLowerCase().includes("unhealthy") ? "is-bad" : ""}">${escapeHtml(health)}</span>`
          : "";
        const subText = detail ? `<small class="muted-block">${escapeHtml(detail)}</small>` : "";
        const resHtml =
          running && c.cpu_percent !== "—"
            ? `
              <div class="docker-res-cell">
                <span class="docker-cpu-pill">CPU ${escapeHtml(c.cpu_percent)}</span>
                <small class="mono muted-block">${escapeHtml(c.memory_usage)}</small>
              </div>
            `
            : '<span class="docker-port-empty">—</span>';

        return `
          <div class="ops-table-row docker-cols">
            <div class="docker-name-cell">
              <div class="docker-name-top">
                <span class="status-dot ${running ? "" : "closed"}"></span>
                <strong title="${escapeHtml(c.name)}">${escapeHtml(c.name)}</strong>
              </div>
              <small class="mono muted-block" title="${escapeHtml(c.image)}">${escapeHtml(c.image)}</small>
            </div>
            <div class="docker-status-cell">
              <div class="docker-status-top">
                <span class="state-pill ${running ? "active" : "inactive"}">${escapeHtml(main)}</span>
                ${healthBadge}
              </div>
              ${subText}
            </div>
            ${resHtml}
            ${renderDockerPorts(c.ports)}
            <div class="ops-row-actions">
              ${
                running
                  ? `<button type="button" class="primary" data-docker-exec="${escapeHtml(c.id)}" data-name="${escapeHtml(c.name)}" title="${escapeHtml(t("ops.dockerExecTitle"))}">${escapeHtml(t("ops.dockerExec"))}</button>`
                  : `<button type="button" class="primary" data-docker-act="start" data-id="${escapeHtml(c.id)}" data-name="${escapeHtml(c.name)}">${escapeHtml(t("common.start"))}</button>`
              }
              <button type="button" class="subtle" data-docker-logs="${escapeHtml(c.id)}" data-name="${escapeHtml(c.name)}">${escapeHtml(t("common.logs"))}</button>
              ${
                running
                  ? `<button type="button" class="subtle" data-docker-act="restart" data-id="${escapeHtml(c.id)}" data-name="${escapeHtml(c.name)}">${escapeHtml(t("common.restart"))}</button>
                     <button type="button" class="subtle danger-ghost" data-docker-act="stop" data-id="${escapeHtml(c.id)}" data-name="${escapeHtml(c.name)}">${escapeHtml(t("common.stop"))}</button>`
                  : ""
              }
              <button type="button" class="subtle danger-ghost" data-docker-act="${running ? "remove_force" : "remove"}" data-id="${escapeHtml(c.id)}" data-name="${escapeHtml(c.name)}">${escapeHtml(t("common.delete"))}</button>
            </div>
          </div>
        `;
      })
      .join("") || `<div class="empty-drawer">${escapeHtml(t("ops.dockerEmpty"))}</div>`;
}

function renderForwardsList(): void {
  $("#ops-fwd-list").innerHTML =
    cachedForwards
      .map(rule => {
        const kindLabel =
          rule.kind === "local"
            ? t("ops.fwdLabelLocal")
            : rule.kind === "remote"
              ? t("ops.fwdLabelRemote")
              : t("ops.fwdLabelDynamic");
        const routeText =
          rule.kind === "dynamic"
            ? `${rule.bind_host}:${rule.bind_port} ${t("ops.fwdSocksProxy")}`
            : `${rule.bind_host}:${rule.bind_port} → ${rule.target_host}:${rule.target_port}`;
        return `
          <div class="ops-table-row fwd-cols">
            <span class="state-pill ${rule.active ? "active" : "inactive"}">${escapeHtml(kindLabel)}</span>
            <span class="mono">${escapeHtml(routeText)}</span>
            <span class="ops-fwd-meta">${escapeHtml(t("ops.fwdConns", { count: rule.active_connections }))} · ↑${formatBytes(rule.bytes_sent)} ↓${formatBytes(rule.bytes_received)}</span>
            <div class="ops-row-actions">
              ${
                rule.active
                  ? `<button type="button" class="subtle" data-fwd-stop="${rule.id}">${escapeHtml(t("common.stop"))}</button>`
                  : `<button type="button" class="primary" data-fwd-start="${rule.id}">${escapeHtml(t("common.start"))}</button>`
              }
              <button type="button" class="subtle danger-ghost" data-fwd-del="${rule.id}">${escapeHtml(t("common.delete"))}</button>
            </div>
          </div>
        `;
      })
      .join("") || `<div class="empty-drawer">${escapeHtml(t("ops.fwdEmpty"))}</div>`;
}

function renderPortsList(): void {
  const query = $<HTMLInputElement>("#ops-ports-search").value.trim().toLowerCase();
  const protoFilter = $<HTMLSelectElement>("#ops-ports-proto").value;
  const filtered = cachedPorts.filter(item => {
    if (protoFilter !== "all" && item.protocol !== protoFilter) return false;
    if (!query) return true;
    return `${item.protocol} ${item.port} ${item.local_address} ${item.pid ?? ""} ${item.process_name}`
      .toLowerCase()
      .includes(query);
  });
  $("#ops-ports-summary").textContent = t("ops.portsSummary", { count: filtered.length });
  $("#ops-ports-list").innerHTML =
    filtered
      .map(item => {
        const canKill = item.pid !== null && item.pid > 4;
        const procLabel = item.process_name || "—";
        return `
          <div class="ops-table-row ports-cols">
            <span class="state-pill ${item.protocol === "TCP" ? "active" : "inactive"}">${escapeHtml(item.protocol)}</span>
            <strong class="mono">${item.port}</strong>
            <span class="mono" title="${escapeHtml(item.local_address)}">${escapeHtml(item.local_address)}</span>
            <span class="mono">${item.pid ?? "—"}</span>
            <span class="mono" title="${escapeHtml(procLabel)}">${escapeHtml(procLabel)}</span>
            <div class="ops-row-actions">
              ${
                canKill
                  ? `<button type="button" class="subtle danger-ghost" data-port-kill="${item.pid}" data-port="${item.port}" data-cmd="${escapeHtml(procLabel)}">${escapeHtml(t("ops.portsKill"))}</button>`
                  : `<span class="muted">—</span>`
              }
            </div>
          </div>
        `;
      })
      .join("") || `<div class="empty-drawer">${escapeHtml(t("ops.portsEmpty"))}</div>`;
}

function lockTypeLabel(appType: string): string {
  switch (appType) {
    case "main_window":
      return t("ops.locksTypeMain");
    case "other_window":
      return t("ops.locksTypeWindow");
    case "service":
      return t("ops.locksTypeService");
    case "explorer":
      return t("ops.locksTypeExplorer");
    case "console":
      return t("ops.locksTypeConsole");
    case "critical":
      return t("ops.locksTypeCritical");
    case "linux":
      return t("ops.locksTypeLinux");
    default:
      return t("ops.locksTypeUnknown");
  }
}

function renderLocksReport(prefix: LockPanel): void {
  const { report, busy, error } = lockScans[prefix];
  $<HTMLButtonElement>(`#${prefix}-locks-scan`).disabled = busy;
  const summary = $(`#${prefix}-locks-summary`);
  const banner = $(`#${prefix}-locks-banner`);
  const list = $(`#${prefix}-locks-list`);
  if (!report) {
    summary.textContent = busy ? t("ops.locksScanning") : "";
    banner.textContent = error;
    banner.classList.toggle("hidden", !error);
    banner.classList.toggle("is-warn", Boolean(error));
    const remote = prefix === "ops" && getActiveSession()?.kind === "ssh";
    list.innerHTML = `<div class="locks-dropzone">
      ${icon("lock")}
      <strong>${escapeHtml(t(remote ? "ops.locksRemoteHint" : "ops.locksDropzoneTitle"))}</strong>
      <span>${escapeHtml(t(remote ? "ops.locksDropRemoteUnsupported" : "ops.locksIdleHint"))}</span>
    </div>`;
    return;
  }

  const isLocalSource = report.source === "restart_manager";
  summary.textContent = t("ops.locksSummary", { count: report.holders.length });

  const metaParts: string[] = [
    t("ops.locksSource", { source: isLocalSource ? "Windows Restart Manager" : report.source }),
    !report.is_dir ? t("ops.locksTargetFile")
      : isLocalSource ? t("ops.locksScannedFiles", { count: report.scanned_files })
      : t(report.source === "fuser" ? "ops.locksDirOnly" : "ops.locksDirRecursive"),
  ];
  if (error) metaParts.push(error);
  if (report.truncated) metaParts.push(t("ops.locksPartial"));
  if (report.is_dir && !report.holders.length) {
    metaParts.push(t(isLocalSource ? "ops.locksDirWindowsHint" : "ops.locksDirLinuxHint"));
  }
  banner.textContent = metaParts.join(" · ");
  banner.classList.toggle("is-warn", Boolean(error) || report.truncated || (report.is_dir && !report.holders.length));
  banner.classList.remove("hidden");

  if (!report.holders.length) {
    list.innerHTML = `<div class="empty-drawer">${escapeHtml(t("ops.locksEmpty"))}</div>`;
    return;
  }

  list.innerHTML = report.holders
    .map(holder => {
      const canKill = holder.pid > 4;
      const revealTarget = isLocalSource
        ? holder.executable_path || holder.matched_paths[0] || report.target_path
        : "";
      const metaItems: string[] = [];
      if (holder.service_name) metaItems.push(`${t("ops.locksServicePrefix")}: ${holder.service_name}`);
      if (holder.executable_path) metaItems.push(holder.executable_path);
      if (holder.user) metaItems.push(`${t("ops.locksUserPrefix")}: ${holder.user}`);
      if (holder.fd) metaItems.push(`FD: ${holder.fd}`);
      const metaText = metaItems.join(" · ");
      const pathText = holder.matched_paths.length
        ? holder.matched_paths.join("\n")
        : report.target_path;
      const firstPath = holder.matched_paths[0] ?? report.target_path;
      const extraCount = Math.max(0, holder.matched_paths.length - 1);

      return `
        <div class="ops-table-row locks-cols">
          <span class="mono">${holder.pid}</span>
          <div class="lock-proc-cell">
            <div class="lock-proc-title">
              <strong title="${escapeHtml(holder.name)}">${escapeHtml(holder.name)}</strong>
              ${holder.critical ? `<span class="lock-critical-badge">${escapeHtml(t("ops.locksCriticalBadge"))}</span>` : ""}
            </div>
            ${metaText ? `<span class="lock-meta mono" title="${escapeHtml(metaText)}">${escapeHtml(metaText)}</span>` : ""}
          </div>
          <span class="state-pill ${holder.critical ? "failed" : "active"}">${escapeHtml(lockTypeLabel(holder.app_type))}</span>
          <div class="lock-paths-cell" title="${escapeHtml(pathText)}">
            <span class="mono">${escapeHtml(firstPath)}</span>
            ${extraCount > 0 ? `<small class="lock-meta">${escapeHtml(t("ops.locksMorePaths", { count: extraCount }))}</small>` : ""}
          </div>
          <div class="ops-row-actions">
            ${
              revealTarget
                ? `<button type="button" class="subtle" data-lock-reveal="${escapeHtml(revealTarget)}">${escapeHtml(t("ops.locksReveal"))}</button>`
                : ""
            }
            <button type="button" class="subtle" data-lock-copy-pid="${holder.pid}">${escapeHtml(t("ops.locksCopyPid"))}</button>
            ${
              canKill
                ? `<button type="button" class="subtle danger-ghost" data-lock-kill="${holder.pid}">${escapeHtml(t("ops.portsKill"))}</button>`
                : ""
            }
          </div>
        </div>
      `;
    })
    .join("");
}

function resetLockScan(prefix: LockPanel): void {
  lockScans[prefix] = newLockScan();
  renderLocksReport(prefix);
}

// All sessions share these DOM nodes. Drop both rows and filter sources before
// awaiting a new target, including when the previous request is still pending.
function bindOpsTarget(id: string, distro: string | undefined): void {
  if (opsSessionId === id && opsDistro === distro) return;
  opsSessionId = id;
  opsDistro = distro;
  cachedPorts = [];
  cachedProcesses = [];
  cachedServices = [];
  cachedDocker = [];
  cachedDockerImages = [];
  cachedComposeProjects = [];
  cachedForwards = [];
  resetLockScan("ops");
  $<HTMLInputElement>("#ops-locks-path").value = "";
  document.querySelectorAll<HTMLElement>("#ops-view .ops-table-list, #ops-view .ops-summary-pill")
    .forEach(clearRows);
}

function opsTargetLabel(session: Session): string {
  const { name, username, host, port } = session.profile;
  return session.kind === "ssh"
    ? `${name} · ${username}@${host}:${port}`
    : session.wslDistro ? `${name} · ${session.wslDistro}` : name;
}

async function runFileLockScan(prefix: LockPanel, targetPath?: string): Promise<void> {
  const session = prefix === "ops" ? getActiveSession() : null;
  if (prefix === "ops" && (!session || session.mode !== "ops" || session.opsTab !== "locks"
    || session.id !== opsSessionId)) return;
  if (lockScans[prefix].busy && targetPath === undefined) return;
  const input = $<HTMLInputElement>(`#${prefix}-locks-path`);
  const path = (targetPath ?? input.value).trim();
  if (targetPath !== undefined) input.value = path;
  const scan = newLockScan();
  lockScans[prefix] = scan;
  if (!path) {
    scan.error = t("ops.locksPathRequired");
    renderLocksReport(prefix);
    input.focus();
    return;
  }
  const id = session?.id ?? null;
  const distro = session && isWslSession(session) ? session.wslDistro : undefined;
  const isCurrent = () => lockScans[prefix] === scan && (!session ||
    (getActiveSession() === session && session.id === id && opsDistro === distro));
  scan.busy = true;
  renderLocksReport(prefix);
  try {
    const report = await api.detectFileLocks(id, path, distro);
    if (!isCurrent()) return;
    scan.report = report;
    if (report.source === "restart_manager") lastLockPath = path;
  } catch (error) {
    if (isCurrent()) scan.error = friendlyError(error);
  } finally {
    scan.busy = false;
    if (lockScans[prefix] === scan) renderLocksReport(prefix);
  }
}

function setDropOverlayState(
  containerSelector: string,
  overlaySelector: string,
  nameSelector: string,
  paths: string[] | null,
): void {
  const container = $(containerSelector);
  const overlay = $(overlaySelector);
  if (!container || !overlay) return;
  if (!paths) {
    container.classList.remove("drag-active");
    overlay.classList.add("hidden");
    return;
  }
  container.classList.add("drag-active");
  const target = paths[0] ?? "";
  const fileName = target.split(/[\\/]/).filter(Boolean).pop() ?? target;
  $(nameSelector).textContent =
    paths.length > 1
      ? t("ops.locksDropMulti", { name: fileName, count: paths.length })
      : fileName;
  overlay.classList.remove("hidden");
}

export function clearFileLockDrop(): void {
  setDropOverlayState("#ops-locks-panel", "#ops-locks-drop-overlay", "#ops-locks-drop-name", null);
  setDropOverlayState("#file-locks-dialog .locks-dialog-body", "#quick-locks-drop-overlay", "#quick-locks-drop-name", null);
}

export function setFileLockDropHover(paths: string[], quickDialog = false): void {
  if (quickDialog) {
    setDropOverlayState("#file-locks-dialog .locks-dialog-body", "#quick-locks-drop-overlay", "#quick-locks-drop-name", paths);
    return;
  }
  setDropOverlayState("#ops-locks-panel", "#ops-locks-drop-overlay", "#ops-locks-drop-name", paths);
}

export function handleQuickFileLockDrop(paths: string[]): void {
  clearFileLockDrop();
  if (!paths.length) return;
  const target = paths[0];
  if (paths.length > 1) {
    const fileName = target.split(/[\\/]/).filter(Boolean).pop() ?? target;
    notify(t("ops.locksDropMulti", { name: fileName, count: paths.length }));
  }
  void runFileLockScan("quick", target);
}

export function handleFileLockDrop(paths: string[]): void {
  clearFileLockDrop();
  const session = getActiveSession();
  if (!session || !paths.length) return;
  if (session.kind === "ssh") {
    notify(t("ops.locksDropRemoteUnsupported"), true);
    return;
  }
  const target = paths[0];
  if (paths.length > 1) {
    const fileName = target.split(/[\\/]/).filter(Boolean).pop() ?? target;
    notify(t("ops.locksDropMulti", { name: fileName, count: paths.length }));
  }
  void runFileLockScan("ops", target);
}

async function handleLockListClick(event: Event, prefix: LockPanel): Promise<void> {
  const scan = lockScans[prefix];
  const report = scan.report;
  if (!report || scan.busy) return;
  const session = prefix === "ops" ? getActiveSession() : null;
  const id = session?.id ?? null;
  const distro = session && isWslSession(session) ? session.wslDistro : undefined;
  const isCurrent = () => lockScans[prefix] === scan && (prefix === "quick"
    ? $<HTMLDialogElement>("#file-locks-dialog").open
    : session && getActiveSession() === session && session.id === id && id === opsSessionId
      && session.mode === "ops" && session.opsTab === "locks" && distro === opsDistro
      && (!isWslSession(session) || session.wslDistro === distro));
  if (!isCurrent()) return;
  // WSL can return Windows PIDs for Windows paths.
  const windows = report.source === "restart_manager";
  if (windows ? session?.kind === "ssh" : !session || !supportsLinuxOps(session)) return;
  const target = event.target as HTMLElement;
  const revealBtn = target.closest<HTMLButtonElement>("[data-lock-reveal]");
  if (revealBtn) {
    try {
      await api.revealLocalPath(revealBtn.dataset.lockReveal!);
    } catch (error) {
      notify(friendlyError(error), true);
    }
    return;
  }
  const copyBtn = target.closest<HTMLButtonElement>("[data-lock-copy-pid]");
  if (copyBtn) {
    try {
      await navigator.clipboard.writeText(copyBtn.dataset.lockCopyPid!);
      notify(t("ops.locksPidCopied", { pid: copyBtn.dataset.lockCopyPid! }));
    } catch {
      notify(t("ops.locksPidCopyFailed"), true);
    }
    return;
  }
  const killBtn = target.closest<HTMLButtonElement>("[data-lock-kill]");
  if (!killBtn) return;
  const pid = Number(killBtn.dataset.lockKill);
  const holder = report.holders.find(item => item.pid === pid);
  if (!holder || pid <= 4) return;
  const cmd = holder.name;
  const targetLabel = windows ? t("ops.locksWindows") : opsTargetLabel(session!);
  const confirmText = holder.critical
    ? t("ops.locksConfirmCritical", { pid, cmd })
    : t("ops.procConfirm", {
        action: t("ops.locksForceStop"),
        pid,
        cmd,
      });
  if (!window.confirm([targetLabel, report.target_path, confirmText].join("\n"))) return;
  // A process can exit or release the file while the user reads the confirmation.
  scan.busy = true;
  scan.report = null;
  scan.error = "";
  renderLocksReport(prefix);
  try {
    const fresh = await api.detectFileLocks(id, report.target_path, distro);
    if (!isCurrent()) return;
    const match = fresh.holders.find(item => item.pid === pid);
    if (fresh.source !== report.source || !match || match.name !== cmd
      || match.executable_path !== holder.executable_path || match.critical !== holder.critical) {
      scan.report = fresh;
      scan.error = t("ops.locksChanged");
      return;
    }
    if (windows) await api.killLocalProcess(pid, true);
    else if (id) await api.killProcess(id, pid, true, distro);
    if (!isCurrent()) return;
    notify(t("ops.locksStopped", { pid }));
    await runFileLockScan(prefix, report.target_path);
  } catch (error) {
    if (isCurrent()) scan.error = friendlyError(error);
  } finally {
    scan.busy = false;
    if (scan === lockScans[prefix]) renderLocksReport(prefix);
  }
}

function renderDockerImagesList(): void {
  const query = $<HTMLInputElement>("#ops-docker-images-search").value.trim().toLowerCase();
  const filtered = cachedDockerImages.filter(img => {
    if (!query) return true;
    return `${img.repository} ${img.tag} ${img.id}`.toLowerCase().includes(query);
  });
  $("#ops-docker-images-summary").textContent = t("ops.dockerImagesSummary", {
    count: filtered.length,
  });
  $("#ops-docker-images-list").innerHTML =
    filtered
      .map(img => {
        const label =
          img.tag && img.tag !== "<none>" ? `${img.repository}:${img.tag}` : img.id;
        return `
          <div class="ops-table-row docker-img-cols">
            <strong title="${escapeHtml(img.repository)}">${escapeHtml(img.repository)}</strong>
            <span class="state-pill inactive mono">${escapeHtml(img.tag)}</span>
            <span class="mono">${escapeHtml(img.id)}</span>
            <span class="mono">${escapeHtml(img.size)}</span>
            <span class="muted">${escapeHtml(img.created)}</span>
            <div class="ops-row-actions">
              <button type="button" class="subtle danger-ghost" data-img-del="${escapeHtml(img.id)}" data-name="${escapeHtml(label)}">${escapeHtml(t("common.delete"))}</button>
            </div>
          </div>
        `;
      })
      .join("") || `<div class="empty-drawer">${escapeHtml(t("ops.dockerImagesEmpty"))}</div>`;
}

function renderComposeProjectsList(): void {
  const query = $<HTMLInputElement>("#ops-docker-compose-search").value.trim().toLowerCase();
  const filtered = cachedComposeProjects.filter(project => {
    if (!query) return true;
    return `${project.name} ${project.status} ${project.config_files}`
      .toLowerCase()
      .includes(query);
  });
  $("#ops-docker-compose-summary").textContent = t("ops.composeSummary", {
    count: filtered.length,
  });
  $("#ops-docker-compose-list").innerHTML =
    filtered
      .map(project => {
        const hasRunning = project.status.toLowerCase().includes("running");
        return `
          <div class="ops-table-row docker-compose-cols">
            <strong title="${escapeHtml(project.name)}">${escapeHtml(project.name)}</strong>
            <span class="state-pill ${hasRunning ? "active" : "inactive"}">${escapeHtml(project.status || "—")}</span>
            <span class="mono" title="${escapeHtml(project.config_files)}">${escapeHtml(project.config_files || "—")}</span>
            <div class="ops-row-actions">
              <button type="button" class="subtle" data-compose-logs="${escapeHtml(project.name)}">${escapeHtml(t("common.logs"))}</button>
              <button type="button" class="primary" data-compose-act="start" data-project="${escapeHtml(project.name)}">${escapeHtml(t("common.start"))}</button>
              <button type="button" class="subtle" data-compose-act="restart" data-project="${escapeHtml(project.name)}">${escapeHtml(t("common.restart"))}</button>
              <button type="button" class="subtle danger-ghost" data-compose-act="stop" data-project="${escapeHtml(project.name)}">${escapeHtml(t("common.stop"))}</button>
              <button type="button" class="subtle danger-ghost" data-compose-act="down" data-project="${escapeHtml(project.name)}">Down</button>
            </div>
          </div>
        `;
      })
      .join("") || `<div class="empty-drawer">${escapeHtml(t("ops.composeEmpty"))}</div>`;
}

export async function refreshActiveOpsTab(): Promise<void> {
  const session = getActiveSession();
  if (!session || session.mode !== "ops" || !supportsOps(session)) return;
  const request = ++opsRequest;
  const id = session.id;
  const distro = isWslSession(session) ? session.wslDistro : undefined;
  bindOpsTarget(id, distro);

  const linuxOps = supportsLinuxOps(session);
  const hasSftp = supportsSftp(session);
  document
    .querySelector<HTMLButtonElement>('[data-ops-tab="trends"]')
    ?.classList.toggle("hidden", !linuxOps);
  document
    .querySelector<HTMLButtonElement>('[data-ops-tab="services"]')
    ?.classList.toggle("hidden", !linuxOps);
  document
    .querySelector<HTMLButtonElement>('[data-ops-tab="docker"]')
    ?.classList.toggle("hidden", !linuxOps);
  document
    .querySelector<HTMLButtonElement>('[data-ops-tab="forwards"]')
    ?.classList.toggle("hidden", !hasSftp);

  if (!linuxOps && !["ports", "locks", "processes"].includes(session.opsTab)) {
    session.opsTab = "ports";
  } else if (!hasSftp && session.opsTab === "forwards") {
    session.opsTab = "docker";
  }

  void syncWslDistroSelector(session);

  const tab = session.opsTab;
  document.querySelectorAll<HTMLButtonElement>("[data-ops-tab]").forEach(btn =>
    btn.classList.toggle("active", btn.dataset.opsTab === tab),
  );
  ["trends", "ports", "locks", "processes", "services", "docker", "forwards"].forEach(name =>
    $(`#ops-${name}-panel`).classList.toggle("hidden", name !== tab),
  );

  if (tab === "trends") {
    renderTrendsView(session);
    return;
  }

  const isCurrent = () => request === opsRequest && getActiveSession() === session
    && session.id === id && session.mode === "ops" && session.opsTab === tab
    && (!isWslSession(session) || session.wslDistro === distro);
  const panel = $(tab === "docker" ? `#ops-docker-${activeDockerView}-view` : `#ops-${tab}-panel`);
  const refresh = panel.querySelector<HTMLButtonElement>('button[id$="-refresh"]');
  if (refresh) {
    refresh.disabled = true;
    panel.setAttribute("aria-busy", "true");
    panel.dataset.refreshRequest = String(request);
  }
  try {
    if (tab === "ports") {
      const ports = await api.listListeningPorts(id, distro);
      if (!isCurrent()) return;
      cachedPorts = ports;
      renderPortsList();
    } else if (tab === "locks") {
      const isRemoteSsh = session.kind === "ssh";
      $("#ops-locks-pick-file").classList.toggle("hidden", isRemoteSsh);
      $("#ops-locks-pick-dir").classList.toggle("hidden", isRemoteSsh);
      const input = $<HTMLInputElement>("#ops-locks-path");
      if (!input.value.trim() && lastLockPath && !isRemoteSsh) {
        input.value = lastLockPath;
      }
      renderLocksReport("ops");
    } else if (tab === "processes") {
      const processes = await api.listProcessesDetailed(id, distro);
      if (!isCurrent()) return;
      cachedProcesses = processes;
      renderProcessesList();
    } else if (tab === "services" && linuxOps) {
      const services = await api.listSystemdServices(id, distro);
      if (!isCurrent()) return;
      cachedServices = services;
      renderServicesList();
    } else if (tab === "docker" && linuxOps) {
      document.querySelectorAll<HTMLButtonElement>("[data-docker-view]").forEach(btn =>
        btn.classList.toggle("active", btn.dataset.dockerView === activeDockerView),
      );
      (["containers", "images", "compose"] as const).forEach(view =>
        $(`#ops-docker-${view}-view`).classList.toggle("hidden", view !== activeDockerView),
      );
      if (activeDockerView === "containers") {
        const containers = await api.listDockerContainers(id, distro);
        if (!isCurrent()) return;
        cachedDocker = containers;
        renderDockerList();
      } else if (activeDockerView === "images") {
        const images = await api.listDockerImages(id, distro);
        if (!isCurrent()) return;
        cachedDockerImages = images;
        renderDockerImagesList();
      } else {
        const projects = await api.listDockerComposeProjects(id, distro);
        if (!isCurrent()) return;
        cachedComposeProjects = projects;
        renderComposeProjectsList();
      }
    } else if (tab === "forwards" && hasSftp) {
      const forwards = await api.listForwards(id);
      if (!isCurrent()) return;
      cachedForwards = forwards;
      renderForwardsList();
    }
  } catch (error) {
    if (isCurrent()) notify(friendlyError(error), true);
  } finally {
    if (refresh && panel.dataset.refreshRequest === String(request)) {
      refresh.disabled = false;
      panel.removeAttribute("aria-busy");
      delete panel.dataset.refreshRequest;
    }
  }
}

export function refreshTrendsIfVisible(sessionId: string): void {
  const session = getActiveSession();
  if (session && session.id === sessionId && session.mode === "ops" && session.opsTab === "trends") {
    renderTrendsView(session);
  }
}

function stopOpsLogPolling(): void {
  if (activeLogTimer !== undefined) {
    window.clearInterval(activeLogTimer);
    activeLogTimer = undefined;
  }
}

function highlightLineHtml(line: string, queryLower: string): { html: string; hits: number } {
  if (!queryLower) return { html: escapeHtml(line), hits: 0 };
  const lower = line.toLowerCase();
  let cursor = 0;
  let hits = 0;
  let html = "";
  while (true) {
    const idx = lower.indexOf(queryLower, cursor);
    if (idx < 0) {
      html += escapeHtml(line.slice(cursor));
      break;
    }
    html += escapeHtml(line.slice(cursor, idx));
    html += `<mark class="ops-log-mark">${escapeHtml(line.slice(idx, idx + queryLower.length))}</mark>`;
    hits += 1;
    cursor = idx + queryLower.length;
  }
  return { html, hits };
}

function renderOpsLogsContent(): void {
  const pre = $("#ops-log-content");
  const countEl = $("#ops-log-match-count");
  const raw = activeLogRawText;
  if (!raw.trim()) {
    pre.textContent = t("opsLog.empty");
    countEl.textContent = t("opsLog.matchSummary", { lines: 0 });
    return;
  }
  const query = $<HTMLInputElement>("#ops-log-filter").value.trim().toLowerCase();
  const onlyMatches = $<HTMLInputElement>("#ops-log-only-matches").checked;
  const allLines = raw.split(/\r?\n/);

  if (!query) {
    pre.textContent = raw;
    countEl.textContent = t("opsLog.matchSummary", { lines: allLines.length });
    return;
  }

  let totalHits = 0;
  const rendered: string[] = [];
  for (const line of allLines) {
    const { html, hits } = highlightLineHtml(line, query);
    totalHits += hits;
    if (!onlyMatches || hits > 0) {
      rendered.push(html);
    }
  }
  pre.innerHTML = rendered.join("\n") || escapeHtml(t("opsLog.empty"));
  countEl.textContent = t("opsLog.matchHits", { lines: rendered.length, hits: totalHits });
}

async function refreshOpsLogsModal(forceScrollBottom = false): Promise<void> {
  if (!activeLogFetcher || activeLogBusy) return;
  const fetcher = activeLogFetcher;
  const dialog = $<HTMLDialogElement>("#ops-log-dialog");
  if (!dialog.open) return;
  activeLogBusy = true;
  try {
    const pre = $("#ops-log-content");
    const nearBottom =
      forceScrollBottom || pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 28;
    const content = await fetcher();
    if (fetcher !== activeLogFetcher || !dialog.open) return;
    activeLogRawText = content;
    renderOpsLogsContent();
    if (nearBottom) {
      pre.scrollTop = pre.scrollHeight;
    }
  } catch (error) {
    if (fetcher === activeLogFetcher && dialog.open) notify(friendlyError(error), true);
  } finally {
    if (fetcher === activeLogFetcher) activeLogBusy = false;
  }
}

async function openOpsLogs(
  session: Session,
  title: string,
  read: (id: string) => Promise<string>,
  fileName = "ops-runtime.log",
): Promise<void> {
  const request = ++logRequest;
  const tabRequest = opsRequest;
  const id = session.id;
  const isCurrent = () => request === logRequest && tabRequest === opsRequest
    && getActiveSession() === session && session.id === id && session.mode === "ops";
  const fetcher = () => read(id);
  let content: string;
  try {
    content = await fetcher();
  } catch (error) {
    if (isCurrent()) notify(friendlyError(error), true);
    return;
  }
  if (!isCurrent()) return;
  stopOpsLogPolling();
  activeLogBusy = false;
  activeLogFetcher = fetcher;
  activeLogRawText = content;
  activeLogFileName = fileName.replace(/[^A-Za-z0-9_.-]+/g, "_");
  $<HTMLInputElement>("#ops-log-auto").checked = false;
  $<HTMLInputElement>("#ops-log-filter").value = "";
  $<HTMLInputElement>("#ops-log-only-matches").checked = false;
  $("#ops-log-title").textContent = title;
  renderOpsLogsContent();
  const pre = $("#ops-log-content");
  $<HTMLDialogElement>("#ops-log-dialog").showModal();
  pre.scrollTop = pre.scrollHeight;
}

export function initOpsUI(): void {
  const logDialog = $<HTMLDialogElement>("#ops-log-dialog");
  const logAuto = $<HTMLInputElement>("#ops-log-auto");
  logDialog.addEventListener("close", () => {
    if (logDialog.open) return;
    stopOpsLogPolling();
    logAuto.checked = false;
    activeLogFetcher = null;
    activeLogRawText = "";
  });
  $("#ops-log-refresh").addEventListener("click", () => {
    void refreshOpsLogsModal(true);
  });
  $("#ops-log-filter").addEventListener("input", renderOpsLogsContent);
  $("#ops-log-only-matches").addEventListener("change", renderOpsLogsContent);
  $("#ops-log-export").addEventListener("click", async () => {
    const content = activeLogRawText;
    if (!content) return;
    try {
      const path = await dialogs.pickLogSavePath(activeLogFileName);
      if (!path) return;
      await api.saveTextLog(path, content);
      notify(t("opsLog.exported", { path }));
    } catch (error) {
      notify(friendlyError(error), true);
    }
  });
  logAuto.addEventListener("change", () => {
    stopOpsLogPolling();
    if (logAuto.checked && logDialog.open && activeLogFetcher) {
      void refreshOpsLogsModal(false);
      activeLogTimer = window.setInterval(() => {
        void refreshOpsLogsModal(false);
      }, 2000);
    }
  });
  onLanguageChange(() => {
    renderLocksReport("quick");
    const session = getActiveSession();
    if (!session) return;
    if (isWslSession(session)) renderWslDistroOptions(session);
    if (logDialog.open) renderOpsLogsContent();
    if (session.mode !== "ops") return;
    if (session.opsTab === "trends") renderTrendsView(session);
    else if (session.opsTab === "ports") renderPortsList();
    else if (session.opsTab === "locks") renderLocksReport("ops");
    else if (session.opsTab === "processes") renderProcessesList();
    else if (session.opsTab === "services") renderServicesList();
    else if (session.opsTab === "docker") {
      if (activeDockerView === "containers") renderDockerList();
      else if (activeDockerView === "images") renderDockerImagesList();
      else renderComposeProjectsList();
    } else if (session.opsTab === "forwards") renderForwardsList();
  });
  document.querySelectorAll<HTMLButtonElement>("[data-ops-tab]").forEach(btn =>
    btn.addEventListener("click", () => {
      const session = getActiveSession();
      if (!session) return;
      session.opsTab = btn.dataset.opsTab as OpsTab;
      void refreshActiveOpsTab();
    }),
  );

  // Listening ports
  $("#ops-ports-refresh").addEventListener("click", () => void refreshActiveOpsTab());
  $("#ops-ports-search").addEventListener("input", renderPortsList);
  $("#ops-ports-proto").addEventListener("change", renderPortsList);
  $("#ops-ports-list").addEventListener("click", async event => {
    const btn = (event.target as HTMLElement).closest<HTMLButtonElement>("[data-port-kill]");
    const session = getActiveSession();
    if (!btn || !session) return;
    const pid = Number(btn.dataset.portKill);
    const cmd = btn.dataset.cmd ?? "";
    if (
      !window.confirm(
        opsTargetLabel(session) + "\n" + t("ops.procConfirm", {
          action: t("ops.procActionKill"),
          pid,
          cmd: `${cmd} (:${btn.dataset.port ?? ""})`,
        }),
      )
    ) {
      return;
    }
    try {
      const distro = isWslSession(session) ? session.wslDistro : undefined;
      await api.killProcess(session.id, pid, true, distro);
      notify(t("ops.procSignaled", { pid, kind: t("ops.procSignalKill") }));
      await refreshActiveOpsTab();
    } catch (error) {
      notify(friendlyError(error), true);
    }
  });

  // File locks
  const quickDialog = $<HTMLDialogElement>("#file-locks-dialog");
  $("#open-file-locks").addEventListener("click", () => {
    const input = $<HTMLInputElement>("#quick-locks-path");
    if (!input.value.trim() && lastLockPath) input.value = lastLockPath;
    renderLocksReport("quick");
    if (!quickDialog.open) quickDialog.showModal();
    input.focus();
  });
  quickDialog.addEventListener("close", () => {
    clearFileLockDrop();
    resetLockScan("quick");
  });

  for (const prefix of ["ops", "quick"] as const) {
    const input = $<HTMLInputElement>(`#${prefix}-locks-path`);
    input.addEventListener("input", () => resetLockScan(prefix));
    input.addEventListener("keydown", event => {
      if (event.key === "Enter" && !event.isComposing) {
        event.preventDefault();
        void runFileLockScan(prefix);
      }
    });
    $(`#${prefix}-locks-scan`).addEventListener("click", () => void runFileLockScan(prefix));
    for (const kind of ["file", "dir"] as const) {
      $(`#${prefix}-locks-pick-${kind}`).addEventListener("click", async () => {
        const scan = lockScans[prefix];
        const session = getActiveSession();
        try {
          const selected = await (kind === "file" ? dialogs.pickLockFile() : dialogs.pickLockDirectory());
          if (scan !== lockScans[prefix] || typeof selected !== "string" || !selected) return;
          if (prefix === "ops" && (session !== getActiveSession() || session?.kind === "ssh")) return;
          await runFileLockScan(prefix, selected);
        } catch (error) {
          if (scan === lockScans[prefix]) notify(friendlyError(error), true);
        }
      });
    }
    $(`#${prefix}-locks-list`).addEventListener("click", event => {
      void handleLockListClick(event, prefix);
    });
  }

  // Processes
  $("#ops-proc-refresh").addEventListener("click", () => void refreshActiveOpsTab());
  $("#ops-proc-search").addEventListener("input", () => renderProcessesList(true));
  $("#ops-proc-sort").addEventListener("change", () => renderProcessesList(true));
  $("#ops-proc-list").addEventListener("click", async event => {
    const target = event.target as HTMLElement;
    const session = getActiveSession();
    if (!session) return;
    const termBtn = target.closest<HTMLButtonElement>("[data-proc-term]");
    const killBtn = target.closest<HTMLButtonElement>("[data-proc-kill]");
    const btn = termBtn ?? killBtn;
    if (!btn) return;
    const pid = Number(btn.dataset.procTerm ?? btn.dataset.procKill);
    const force = Boolean(killBtn);
    const cmd = btn.dataset.cmd ?? "";
    if (
      !window.confirm(
        opsTargetLabel(session) + "\n" + t("ops.procConfirm", {
          action: t(force ? "ops.procActionKill" : "ops.procActionTerm"),
          pid,
          cmd,
        }),
      )
    ) {
      return;
    }
    try {
      const distro = isWslSession(session) ? session.wslDistro : undefined;
      await api.killProcess(session.id, pid, force, distro);
      notify(t("ops.procSignaled", { pid, kind: t(force ? "ops.procSignalKill" : "ops.procSignalTerm") }));
      await refreshActiveOpsTab();
    } catch (error) {
      notify(friendlyError(error), true);
    }
  });

  // Systemd services
  $("#ops-svc-refresh").addEventListener("click", () => void refreshActiveOpsTab());
  $("#ops-svc-search").addEventListener("input", renderServicesList);
  $("#ops-svc-filter").addEventListener("change", renderServicesList);
  $("#ops-svc-list").addEventListener("click", async event => {
    const target = event.target as HTMLElement;
    const session = getActiveSession();
    if (!session) return;
    const logsBtn = target.closest<HTMLButtonElement>("[data-svc-logs]");
    const distro = isWslSession(session) ? session.wslDistro : undefined;
    if (logsBtn) {
      const unit = logsBtn.dataset.svcLogs!;
      await openOpsLogs(session, t("ops.svcLogTitle", { unit }),
        id => api.readSystemdLogs(id, unit, 150, distro), `${unit}.log`);
      return;
    }
    const actBtn = target.closest<HTMLButtonElement>("[data-svc-act]");
    if (actBtn) {
      const unit = actBtn.dataset.unit!;
      const action = actBtn.dataset.svcAct!;
      if (action !== "start" && !window.confirm(t("ops.svcConfirm", { unit, action }))) {
        return;
      }
      try {
        await api.controlSystemdService(session.id, unit, action, distro);
        notify(t("ops.svcActDone", { unit, action }));
        await refreshActiveOpsTab();
      } catch (error) {
        notify(friendlyError(error), true);
      }
    }
  });

  // Docker subtabs & views
  document.querySelectorAll<HTMLButtonElement>("[data-docker-view]").forEach(btn =>
    btn.addEventListener("click", () => {
      activeDockerView = btn.dataset.dockerView as "containers" | "images" | "compose";
      void refreshActiveOpsTab();
    }),
  );
  $("#ops-docker-refresh").addEventListener("click", () => void refreshActiveOpsTab());
  $("#ops-docker-search").addEventListener("input", renderDockerList);
  $("#ops-docker-filter").addEventListener("change", renderDockerList);
  $("#ops-docker-list").addEventListener("click", async event => {
    const target = event.target as HTMLElement;
    const session = getActiveSession();
    if (!session) return;
    const execBtn = target.closest<HTMLButtonElement>("[data-docker-exec]");
    const distro = isWslSession(session) ? session.wslDistro : undefined;
    if (execBtn) {
      const cid = execBtn.dataset.dockerExec!;
      const name = execBtn.dataset.name ?? cid;
      onDockerExec(session, cid, name);
      return;
    }
    const logsBtn = target.closest<HTMLButtonElement>("[data-docker-logs]");
    if (logsBtn) {
      const cid = logsBtn.dataset.dockerLogs!;
      const name = logsBtn.dataset.name!;
      await openOpsLogs(session, t("ops.dockerLogTitle", { name }),
        id => api.readDockerLogs(id, cid, 200, distro), `${name}.log`);
      return;
    }
    const actBtn = target.closest<HTMLButtonElement>("[data-docker-act]");
    if (actBtn) {
      const cid = actBtn.dataset.id!;
      const name = actBtn.dataset.name ?? cid;
      const action = actBtn.dataset.dockerAct!;
      const confirmText =
        action === "remove"
          ? t("ops.dockerDeleteConfirm", { name })
          : action === "remove_force"
            ? t("ops.dockerDeleteForceConfirm", { name })
            : action !== "start"
              ? t("ops.dockerConfirm", { action })
              : "";
      if (confirmText && !window.confirm(confirmText)) {
        return;
      }
      try {
        await api.controlDockerContainer(session.id, cid, action, distro);
        notify(t("ops.dockerActDone", { action }));
        await refreshActiveOpsTab();
      } catch (error) {
        notify(friendlyError(error), true);
      }
    }
  });

  // Docker images
  $("#ops-docker-images-refresh").addEventListener("click", () => void refreshActiveOpsTab());
  $("#ops-docker-images-search").addEventListener("input", renderDockerImagesList);
  $("#ops-docker-images-list").addEventListener("click", async event => {
    const delBtn = (event.target as HTMLElement).closest<HTMLButtonElement>("[data-img-del]");
    const session = getActiveSession();
    if (!delBtn || !session) return;
    const imageId = delBtn.dataset.imgDel!;
    const name = delBtn.dataset.name ?? imageId;
    if (!window.confirm(t("ops.dockerImageDelConfirm", { name }))) return;
    const id = session.id;
    const distro = isWslSession(session) ? session.wslDistro : undefined;
    try {
      await api.removeDockerImage(id, imageId, false, distro);
      notify(t("ops.dockerImageDelDone"));
      await refreshActiveOpsTab();
    } catch (error) {
      if (getActiveSession()?.id !== id || session.wslDistro !== distro
        || session.mode !== "ops" || session.opsTab !== "docker" || activeDockerView !== "images") return;
      if (window.confirm(t("ops.dockerImageDelForceConfirm", { name }))) {
        try {
          await api.removeDockerImage(id, imageId, true, distro);
          notify(t("ops.dockerImageDelDone"));
          await refreshActiveOpsTab();
        } catch (forceErr) {
          notify(friendlyError(forceErr), true);
        }
      } else {
        notify(friendlyError(error), true);
      }
    }
  });

  // Docker compose
  $("#ops-docker-compose-refresh").addEventListener("click", () => void refreshActiveOpsTab());
  $("#ops-docker-compose-search").addEventListener("input", renderComposeProjectsList);
  $("#ops-docker-compose-list").addEventListener("click", async event => {
    const target = event.target as HTMLElement;
    const session = getActiveSession();
    if (!session) return;
    const distro = isWslSession(session) ? session.wslDistro : undefined;
    const logsBtn = target.closest<HTMLButtonElement>("[data-compose-logs]");
    if (logsBtn) {
      const project = logsBtn.dataset.composeLogs!;
      await openOpsLogs(session, t("ops.composeLogTitle", { name: project }),
        id => api.readDockerComposeLogs(id, project, 200, distro), `${project}-compose.log`);
      return;
    }
    const actBtn = target.closest<HTMLButtonElement>("[data-compose-act]");
    if (actBtn) {
      const project = actBtn.dataset.project!;
      const action = actBtn.dataset.composeAct!;
      if (action !== "start" && !window.confirm(t("ops.composeConfirm", { project, action }))) {
        return;
      }
      try {
        await api.controlDockerCompose(session.id, project, action, distro);
        notify(t("ops.composeActDone", { project, action }));
        await refreshActiveOpsTab();
      } catch (error) {
        notify(friendlyError(error), true);
      }
    }
  });

  // Port Forwarding
  const fwdKindSelect = $<HTMLSelectElement>("#fwd-kind");
  fwdKindSelect.addEventListener("change", () => {
    const isDyn = fwdKindSelect.value === "dynamic";
    $<HTMLInputElement>("#fwd-target-host").disabled = isDyn;
    $<HTMLInputElement>("#fwd-target-port").disabled = isDyn;
  });

  $("#fwd-form").addEventListener("submit", async event => {
    event.preventDefault();
    const session = getActiveSession();
    if (!session) return;
    const kind = fwdKindSelect.value as ForwardKind;
    try {
      await api.addForward(session.id, {
        kind,
        bind_host: $<HTMLInputElement>("#fwd-bind-host").value || "127.0.0.1",
        bind_port: Number($<HTMLInputElement>("#fwd-bind-port").value),
        target_host: $<HTMLInputElement>("#fwd-target-host").value || "127.0.0.1",
        target_port: Number($<HTMLInputElement>("#fwd-target-port").value) || 0,
      });
      notify(t("ops.fwdAdded"));
      await refreshActiveOpsTab();
    } catch (error) {
      notify(friendlyError(error), true);
    }
  });

  $("#ops-fwd-list").addEventListener("click", async event => {
    const target = event.target as HTMLElement;
    const stopBtn = target.closest<HTMLButtonElement>("[data-fwd-stop]");
    const startBtn = target.closest<HTMLButtonElement>("[data-fwd-start]");
    const delBtn = target.closest<HTMLButtonElement>("[data-fwd-del]");
    try {
      if (stopBtn) {
        await api.stopForward(stopBtn.dataset.fwdStop!);
        notify(t("ops.fwdStopped"));
        await refreshActiveOpsTab();
      } else if (startBtn) {
        await api.startForward(startBtn.dataset.fwdStart!);
        notify(t("ops.fwdStarted"));
        await refreshActiveOpsTab();
      } else if (delBtn) {
        await api.removeForward(delBtn.dataset.fwdDel!);
        notify(t("ops.fwdRemoved"));
        await refreshActiveOpsTab();
      }
    } catch (error) {
      notify(friendlyError(error), true);
    }
  });
}
