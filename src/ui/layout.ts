import { t } from "../i18n/index.ts";
import {
  FILES_MAX_WIDTH,
  FILES_MIN_WIDTH,
  METRICS_MAX_WIDTH,
  METRICS_MIN_WIDTH,
  SIDEBAR_DEFAULT_WIDTH,
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_MIN_WIDTH,
} from "../layoutSettings.ts";
import { persistWorkbenchState, state } from "../state.ts";
import { $, attachHorizontalResizer } from "../utils.ts";

type PanelKind = "metrics" | "files";

function sidebarWidthBounds(): { minimum: number; maximum: number } {
  const workspace = $(".workspace");
  const workspaceWidth = workspace.clientWidth || window.innerWidth;
  return {
    minimum: SIDEBAR_MIN_WIDTH,
    maximum: Math.max(SIDEBAR_MIN_WIDTH, Math.min(SIDEBAR_MAX_WIDTH, workspaceWidth - 520)),
  };
}

function applySidebarWidth(): void {
  const layout = state.workbench.settings.layout;
  const { minimum, maximum } = sidebarWidthBounds();
  layout.sidebar_width = Math.round(Math.min(maximum, Math.max(minimum, layout.sidebar_width)));
  $(".workspace").style.setProperty("--sidebar-width", `${layout.sidebar_width}px`);
  const resizer = $("#sidebar-resizer");
  resizer.setAttribute("aria-valuemin", String(minimum));
  resizer.setAttribute("aria-valuemax", String(maximum));
  resizer.setAttribute("aria-valuenow", String(layout.sidebar_width));
}

function applyPanelState(kind: PanelKind, visible: boolean, width: number): void {
  const panel = $(kind === "metrics" ? "#metrics-panel" : "#files-panel");
  const resizer = $(kind === "metrics" ? "#metrics-resizer" : "#files-resizer");
  const toggle = $<HTMLButtonElement>(kind === "metrics" ? "#toggle-metrics" : "#toggle-files");
  panel.style.width = `${Math.round(width)}px`;
  panel.classList.toggle("hidden", !visible);
  resizer.classList.toggle("hidden", !visible);
  toggle.classList.toggle("active", visible);
  toggle.title = t(
    kind === "metrics"
      ? visible ? "session.hideMetrics" : "session.showMetrics"
      : visible ? "session.hideFiles" : "session.showFiles",
  );
}

export function applyPersistedLayout(): void {
  const layout = state.workbench.settings.layout;
  state.sidebarCollapsed = layout.sidebar_collapsed;
  $("#app-shell").classList.toggle("sidebar-collapsed", layout.sidebar_collapsed);
  const sidebarToggle = $<HTMLButtonElement>("#toggle-sidebar");
  sidebarToggle.classList.toggle("active", !layout.sidebar_collapsed);
  sidebarToggle.title = t(
    layout.sidebar_collapsed ? "titlebar.expandSidebar" : "titlebar.collapseSidebar",
  );
  applySidebarWidth();
  applyPanelState("metrics", layout.metrics_visible, layout.metrics_width);
  applyPanelState("files", layout.files_visible, layout.files_width);
}

export function recordSidebarState(): void {
  const layout = state.workbench.settings.layout;
  layout.sidebar_collapsed = state.sidebarCollapsed;
  void persistWorkbenchState();
}

export function recordPanelVisibility(kind: PanelKind, visible: boolean): void {
  const layout = state.workbench.settings.layout;
  if (kind === "metrics") layout.metrics_visible = visible;
  else layout.files_visible = visible;
  void persistWorkbenchState();
}

export function recordPanelWidth(kind: PanelKind): void {
  const layout = state.workbench.settings.layout;
  const panel = $(kind === "metrics" ? "#metrics-panel" : "#files-panel");
  const minimum = kind === "metrics" ? METRICS_MIN_WIDTH : FILES_MIN_WIDTH;
  const maximum = kind === "metrics" ? METRICS_MAX_WIDTH : FILES_MAX_WIDTH;
  const width = Math.round(Math.min(maximum, Math.max(minimum, panel.getBoundingClientRect().width)));
  if (kind === "metrics") layout.metrics_width = width;
  else layout.files_width = width;
  void persistWorkbenchState();
}

export function initLayoutPersistence(): void {
  const resizer = $("#sidebar-resizer");
  attachHorizontalResizer({
    resizer,
    panel: $("#sidebar"),
    direction: 1,
    minWidth: SIDEBAR_MIN_WIDTH,
    maxWidth: SIDEBAR_MAX_WIDTH,
    getAvailableWidth: () => Math.max(0, $(".workspace").clientWidth - 220),
    onFinish: () => {
      state.workbench.settings.layout.sidebar_width = $("#sidebar").getBoundingClientRect().width;
      applySidebarWidth();
      recordSidebarState();
      const active = state.sessions.get(state.activeId ?? "");
      if (active) {
        requestAnimationFrame(() => active.fit.fit());
        window.setTimeout(() => active.fit.fit(), 220);
      }
    },
  });

  resizer.addEventListener("keydown", event => {
    const { minimum, maximum } = sidebarWidthBounds();
    let next = state.workbench.settings.layout.sidebar_width;
    if (event.key === "ArrowLeft") next -= event.shiftKey ? 24 : 8;
    else if (event.key === "ArrowRight") next += event.shiftKey ? 24 : 8;
    else if (event.key === "Home") next = SIDEBAR_DEFAULT_WIDTH;
    else return;
    event.preventDefault();
    state.workbench.settings.layout.sidebar_width = Math.min(maximum, Math.max(minimum, next));
    applySidebarWidth();
    recordSidebarState();
    const active = state.sessions.get(state.activeId ?? "");
    if (active) requestAnimationFrame(() => active.fit.fit());
  });

  window.addEventListener("resize", applySidebarWidth);
}
