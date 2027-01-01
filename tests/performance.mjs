import { chromium } from "playwright";
import { createServer, preview } from "vite";
import assert from "node:assert/strict";

// Run after npm run build. Uses synthetic data only and never opens a Tauri session.
const browser = await chromium.launch({ channel: process.platform === "win32" ? "msedge" : undefined });
const host = "127.0.0.1";
let production, dev;
try {
  production = await preview({ preview: { host, port: 4189, strictPort: false } });
  const initial = await browser.newPage();
  await initial.goto(production.resolvedUrls.local[0], { waitUntil: "networkidle" });
  console.log("Initial JS bytes", await initial.evaluate(() => performance.getEntriesByType("resource")
    .filter(item => item.name.endsWith(".js")).reduce((sum, item) => sum + item.decodedBodySize, 0)));
  await initial.close();

  dev = await createServer({
    cacheDir: "node_modules/.vite-perf",
    server: { host, port: 5189, strictPort: false, hmr: false },
    plugins: [{
      name: "simulated-terminal-events",
      enforce: "pre",
      transform(code, id) {
        if (id.endsWith("/src/api.ts")) {
          return code.replace('return safeListen<SessionEvent>("session-event", handler);',
            'window.simulateOutput = handler; return Promise.resolve(() => {});');
        }
      },
    }],
  });
  await dev.listen();
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.goto(dev.resolvedUrls.local[0], { waitUntil: "networkidle" });
  const result = await page.evaluate(async () => {
    const { api } = await import("/src/api.ts");
    const { state } = await import("/src/state.ts");
    const { createSession, setSessionMode } = await import("/src/ui/sessions.ts");
    const { loadDirectory } = await import("/src/ui/files.ts");
    const { refreshActiveOpsTab } = await import("/src/ui/ops.ts");
    const { renderConnections } = await import("/src/ui/connections.ts");
    const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
    const report = {};
    const measure = async (name, selector, action) => {
      const times = [];
      for (let i = 0; i < 3; ++i) {
        await frame();
        const start = performance.now();
        await action();
        const element = document.querySelector(selector);
        const height = element.scrollHeight;
        times.push(performance.now() - start);
        if (!height) throw new Error(name + " not visible");
        report[name] = { rows: element.childElementCount, ms: Math.round(times.slice().sort((a,b) => a-b)[1] ?? times[0]) };
      }
    };
    api.listDirectory = async () => [];
    api.resolveRemotePath = async () => "/home";
    api.terminalResize = api.saveWorkbenchState = async () => {};
    state.workbench.settings.layout.metrics_visible = false;
    state.workbench.settings.layout.files_visible = true;
    const profile = { name: "demo", host: "test.example", username: "demo", port: 22, id: "demo" };
    await createSession("A", profile);
    await frame();
    await frame();
    const session = state.sessions.get("A");
    const write = session.terminal.write.bind(session.terminal);
    let writes = 0, bytes = 0;
    session.terminal.write = (data, cb) => {
      ++writes;
      bytes += data.length;
      write(data, cb);
    };
    const sample = { kind: "output", session_id: "A", data: btoa("line\r\n") };
    const start = performance.now();
    for (let i = 0; i < 4000; ++i) window.simulateOutput(sample);
    const dispatchMs = performance.now() - start;
    await frame();
    await new Promise(resolve => write("", resolve));
    report.burst = { writes, bytes, dispatchMs: Math.round(dispatchMs) };
    const files = Array.from({length: 5000}, (_, i) => ({
      name: "item-" + i, path: "/home/item-" + i, size: 128, is_dir: false,
    }));
    api.listDirectory = async () => files;
    await measure("directory", ".file-list", () => loadDirectory("A", "/home"));
    for (let i = 0; i < 500; ++i) state.connections.set(String(i), { ...profile, id: String(i), name: "node-" + i });
    renderConnections();
    await measure("connections", "#connection-list", () => renderConnections());
    const processes = files.map((f, i) => ({
      pid: i + 10, command: f.name, user: "test", memory_bytes: 800, cpu_percent: i % 96, stat: "S",
    }));
    api.listProcessesDetailed = async () => processes;
    session.opsTab = "processes";
    setSessionMode("ops");
    await frame();
    await measure("processes", "#ops-proc-list", () => refreshActiveOpsTab());
    return report;
  });
  console.log(result);
  assert.equal(result.burst.bytes, 24000);
  assert.ok(result.burst.writes < 100);
  assert.ok(result.directory.rows < 100 && result.processes.rows < 100);
  assert.deepEqual(errors, []);
} finally {
  await browser.close();
  await dev?.close();
  await production?.close();
}
