import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { chromium } from "playwright";
import { createServer } from "vite";

// Run the real frontend with synthetic sessions. Never start Tauri or contact a host.
let server, browser;
before(async () => {
  server = await createServer({ server: { host: "127.0.0.1", port: 0, strictPort: false, hmr: false } });
  await server.listen();
  browser = await chromium.launch({ channel: process.platform === "win32" ? "msedge" : undefined });
});
after(async () => {
  await browser?.close();
  await server?.close();
});

async function workbench(t, language = "zh-CN") {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  t.after(() => page.close());
  page.setDefaultTimeout(5000);
  await page.goto(server.resolvedUrls.local[0], { waitUntil: "networkidle" });
  await page.evaluate(async language => {
    const { setLanguage } = await import("/src/i18n/index.ts");
    setLanguage(language);
    const { api } = await import("/src/api.ts");
    const { state } = await import("/src/state.ts");
    state.workbench.settings.language = language;
    const { createSession } = await import("/src/ui/sessions.ts");
    api.listDirectory = async () => [];
    api.resolveRemotePath = async () => "/home";
    api.terminalResize = async () => {};
    api.saveWorkbenchState = async () => {};
    state.workbench.settings.layout.metrics_visible = false;
    await createSession("A", { name: "alpha", host: "alpha.example", username: "test", port: 22, id: "alpha" });
  }, language);
  return page;
}

for (const [language, label] of [["zh-CN", "记住窗口大小和位置"], ["en", "Remember window size and position"]]) {
  test(`window memory defaults on and only changes on save (${language})`, async t => {
    const page = await workbench(t, language);
    await page.evaluate(async () => {
      const { api } = await import("/src/api.ts");
      api.saveWorkbenchState = async wb => { window.rememberWindow = wb.settings.remember_window; };
    });
    const toggle = page.getByRole("checkbox", { name: label, exact: true });
    const open = page.locator("#open-settings");
    const save = page.locator('#settings-form [type="submit"]');
    await open.click();
    assert.ok(await toggle.isChecked());
    await toggle.uncheck();
    await page.keyboard.press("Escape");
    await open.click();
    assert.ok(await toggle.isChecked());
    for (const enabled of [false, true]) {
      await toggle.setChecked(enabled);
      await save.click();
      assert.equal(await page.evaluate(() => window.rememberWindow), enabled);
      await open.click();
      assert.equal(await toggle.isChecked(), enabled);
    }
  });
}

test("late process results cannot replace another host's actions", async t => {
  const page = await workbench(t);
  const result = await page.evaluate(async () => {
    const { state } = await import("/src/state.ts");
    const { api } = await import("/src/api.ts");
    const { refreshActiveOpsTab } = await import("/src/ui/ops.ts");
    const a = state.sessions.get("A");
    a.mode = "ops";
    a.opsTab = "processes";
    state.sessions.set("B", { ...a, id: "B", profile: { ...a.profile, host: "beta.example" } });
    const row = pid => ({ pid, command: "sample", user: "test", memory_bytes: 8, cpu_percent: 1, stat: "S" });
    const list = document.querySelector("#ops-proc-list");
    api.listProcessesDetailed = async () => [row(111)];
    await refreshActiveOpsTab();
    const slow = Promise.withResolvers();
    api.listProcessesDetailed = id => id === "A" ? slow.promise : Promise.resolve([row(222)]);
    const first = refreshActiveOpsTab();
    state.activeId = "B";
    const second = refreshActiveOpsTab();
    const cleared = !list.querySelector("button");
    await second;
    slow.resolve([row(111)]);
    await first;
    document.querySelector("#ops-proc-search").dispatchEvent(new Event("input"));
    let confirmation, call;
    window.confirm = text => { confirmation = text; return true; };
    api.killProcess = async (id, pid) => { call = [id, pid]; };
    list.querySelector("[data-proc-kill]").click();
    return { cleared, confirmation, call };
  });
  assert.equal(result.cleared, true);
  assert.match(result.confirmation, /beta\.example/);
  assert.deepEqual(result.call, ["B", 222]);
});

test("switching WSL distributions invalidates pending file lock scans", async t => {
  const page = await workbench(t);
  const result = await page.evaluate(async () => {
    const { state } = await import("/src/state.ts");
    const { api } = await import("/src/api.ts");
    const { refreshActiveOpsTab } = await import("/src/ui/ops.ts");
    const session = state.sessions.get("A");
    Object.assign(session, { kind: "local", localShell: "wsl", wslDistro: "one", mode: "ops", opsTab: "locks" });
    api.listWslDistros = async () => ["one", "two"];
    const slow = Promise.withResolvers();
    api.detectFileLocks = (_id, _path, distro) => distro === "one"
      ? slow.promise
      : Promise.resolve({ source: "two", holders: [] });
    await refreshActiveOpsTab();
    const scan = document.querySelector("#ops-locks-scan");
    const path = document.querySelector("#ops-locks-path");
    path.value = "/tmp/first";
    scan.click();
    session.wslDistro = "two";
    await refreshActiveOpsTab();
    const enabled = !scan.disabled;
    path.value = "/tmp/second";
    scan.click();
    slow.resolve({ source: "one", holders: [] });
    await slow.promise;
    return [enabled, document.querySelector("#ops-locks-banner").textContent];
  });
  assert.equal(result[0], true);
  assert.match(result[1], /two/);
});

for (const language of ["zh-CN", "en"]) {
  test(`file lock actions target the OS that reported the PID (${language})`, async t => {
    const page = await workbench(t, language);
    const result = await page.evaluate(async () => {
      const { state } = await import("/src/state.ts");
      const { api } = await import("/src/api.ts");
      const { refreshActiveOpsTab } = await import("/src/ui/ops.ts");
      const session = state.sessions.get("A");
      Object.assign(session, { kind: "local", localShell: "wsl", wslDistro: "Ubuntu", mode: "ops", opsTab: "locks" });
      const calls = [], confirmations = [];
      api.listWslDistros = async () => ["Ubuntu"];
      api.detectFileLocks = async (_id, path) => ({
        source: path.startsWith("C:") ? "restart_manager" : "lsof",
        target_path: path,
        holders: [{ pid: 4242, name: "sample", matched_paths: [path] }],
      });
      api.killLocalProcess = async (...args) => calls.push(["local", ...args]);
      api.killProcess = async (...args) => calls.push(["session", ...args]);
      window.confirm = message => { confirmations.push(message); return true; };
      const input = document.querySelector("#ops-locks-path");
      const scan = document.querySelector("#ops-locks-scan");
      const run = async path => {
        input.value = path;
        input.dispatchEvent(new Event("input"));
        scan.click();
        await new Promise(resolve => setTimeout(resolve, 0));
        document.querySelector("#ops-locks-list [data-lock-kill]").click();
        await new Promise(resolve => setTimeout(resolve, 0));
      };
      await refreshActiveOpsTab();
      await run("C:\\demo.db");
      await run("/tmp/demo.db");
      Object.assign(session, { kind: "ssh", localShell: undefined, wslDistro: undefined });
      await refreshActiveOpsTab();
      await run("/srv/demo.db");
      return { calls, confirmations };
    });
    assert.deepEqual(result.calls, [
      ["local", 4242, true],
      ["session", "A", 4242, true, "Ubuntu"],
      ["session", "A", 4242, true, undefined],
    ]);
    assert.match(result.confirmations[0], /Windows/);
    assert.match(result.confirmations[1], /Ubuntu/);
    assert.match(result.confirmations[2], /alpha\.example/);
  });

  test(`quick lock actions disappear on edit and cannot return from an old scan (${language})`, async t => {
    const page = await workbench(t, language);
    await page.evaluate(async () => {
      const { api } = await import("/src/api.ts");
      const { state } = await import("/src/state.ts");
      state.activeId = null;
      window.pending = Promise.withResolvers();
      api.detectFileLocks = async (id, path) => {
        if (id !== null) throw new Error("Expected a local scan");
        if (path.endsWith("slow")) await window.pending.promise;
        if (path.endsWith("missing")) throw new Error("Missing file");
        return { source: "restart_manager", target_path: path, holders: [
          { pid: 4242, name: "sample", matched_paths: [path] },
        ] };
      };
    });
    await page.locator("#open-file-locks").click();
    const input = page.locator("#quick-locks-path");
    const kill = page.locator("#quick-locks-list [data-lock-kill]");
    await input.fill("C:\\first");
    await input.press("Enter");
    await kill.waitFor();
    await input.fill("C:\\slow");
    assert.equal(await kill.count(), 0);
    await input.press("Enter");
    await input.fill("C:\\missing");
    await input.press("Enter");
    await page.evaluate(() => window.pending.resolve());
    await page.locator("#quick-locks-banner").filter({ hasText: "Missing file" }).waitFor();
    assert.equal(await kill.count(), 0);
  });
}

test("a released lock cannot terminate another process with the same PID", async t => {
  const page = await workbench(t, "en");
  await page.evaluate(async () => {
    const { api } = await import("/src/api.ts");
    let scans = 0;
    window.kills = [];
    api.killLocalProcess = async pid => window.kills.push(pid);
    api.detectFileLocks = async (_id, path) => ({
      source: "restart_manager",
      target_path: path,
      holders: [{ pid: 4242, name: ++scans === 1 ? "original" : "replacement", matched_paths: [path] }],
    });
  });
  await page.locator("#open-file-locks").click();
  await page.locator("#quick-locks-path").fill("C:\\demo.db");
  await page.locator("#quick-locks-scan").click();
  page.once("dialog", dialog => dialog.accept());
  await page.locator("#quick-locks-list [data-lock-kill]").click();
  await page.locator("#quick-locks-banner").filter({ hasText: "No process was stopped" }).waitFor();
  assert.match(await page.locator("#quick-locks-list").textContent(), /replacement/);
  assert.deepEqual(await page.evaluate(() => window.kills), []);
});

test("Alt+1 runs once in xterm and never in other input fields", async t => {
  const page = await workbench(t);
  await page.evaluate(async () => {
    const { setSnippetSendHandler } = await import("/src/ui/snippets.ts");
    window.calls = [];
    setSnippetSendHandler(async (session, _command, execute) => window.calls.push([session.id, execute]));
  });
  await page.locator("#connection-search").press("Alt+1");
  assert.deepEqual(await page.evaluate(() => window.calls), []);
  await page.locator(".xterm-helper-textarea").focus();
  await page.keyboard.down("Alt");
  await page.keyboard.down("1");
  await page.keyboard.down("1");
  await page.keyboard.up("1");
  await page.keyboard.up("Alt");
  assert.deepEqual(await page.evaluate(() => window.calls), [["A", true]]);
});

test("disabling a proxy excludes hidden fields from validation and submission", async t => {
  const page = await workbench(t);
  const result = await page.evaluate(async () => {
    const { openConnectionDialog } = await import("/src/ui/dialogs.ts");
    openConnectionDialog();
    const form = document.querySelector("#connection-form");
    const { proxy_kind, proxy_port, proxy_password } = form.elements;
    const select = kind => {
      proxy_kind.value = kind;
      proxy_kind.dispatchEvent(new Event("change"));
    };
    select("http");
    proxy_port.value = "70000";
    proxy_password.value = "example";
    const invalid = !proxy_port.checkValidity();
    select("none");
    const data = new FormData(form);
    return [invalid, proxy_port.checkValidity(), data.has("proxy_port"), data.has("proxy_password")];
  });
  assert.deepEqual(result, [true, true, false, false]);
});

test("switching between dual pane and terminal keeps the last successful remote directory", async t => {
  const page = await workbench(t);
  const result = await page.evaluate(async () => {
    const { api } = await import("/src/api.ts");
    const { state } = await import("/src/state.ts");
    const { setSessionMode } = await import("/src/ui/sessions.ts");
    const { loadDirectory } = await import("/src/ui/files.ts");
    const slow = Promise.withResolvers();
    const tick = () => new Promise(resolve => setTimeout(resolve, 0));
    api.localQuickPaths = async () => [];
    api.listLocalDirectory = async () => ["/local", []];
    api.listDirectory = async (_id, path) => {
      if (path === "/old") return slow.promise;
      if (path === "/missing") throw new Error("missing");
      return [{ path: path + "/file", name: "file", size: 1, is_dir: false }];
    };
    const previous = loadDirectory("A", "/old");
    setSessionMode("dual");
    await tick();
    const input = document.querySelector("#dual-remote-path");
    for (const path of ["/new", "/missing"]) {
      input.value = path;
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter" }));
      await tick();
    }
    slow.resolve([]);
    await previous;
    const restored = document.querySelector("#dual-remote-list [data-remote-path]")?.dataset.remotePath;
    setSessionMode("terminal");
    await tick();
    return [restored, state.sessions.get("A").path, document.querySelector("#remote-path").value,
      document.querySelector(".file-name")?.dataset.path];
  });
  assert.deepEqual(result, ["/new/file", "/new", "/new", "/new/file"]);
});

test("late service logs cannot replace the latest selected service", async t => {
  const page = await workbench(t);
  const result = await page.evaluate(async () => {
    const { api } = await import("/src/api.ts");
    const { state } = await import("/src/state.ts");
    const { refreshActiveOpsTab } = await import("/src/ui/ops.ts");
    Object.assign(state.sessions.get("A"), { mode: "ops", opsTab: "services" });
    api.listSystemdServices = async () => ["first", "second"].map(unit =>
      ({ unit, active: "active", sub: "running", description: unit }));
    const slow = Promise.withResolvers();
    api.readSystemdLogs = async (_id, unit) => unit === "first" ? slow.promise : "current";
    await refreshActiveOpsTab();
    document.querySelector('[data-svc-logs="first"]').click();
    document.querySelector('[data-svc-logs="second"]').click();
    await new Promise(resolve => setTimeout(resolve, 0));
    slow.resolve("late");
    await new Promise(resolve => setTimeout(resolve, 0));
    return document.querySelector("#ops-log-content").textContent;
  });
  assert.equal(result, "current");
});

test("broadcast pauses on an unselected tab and leaves terminal replies on their source", async t => {
  const page = await workbench(t);
  const calls = await page.evaluate(async () => {
    const { state } = await import("/src/state.ts");
    const { api } = await import("/src/api.ts");
    const { activateSession, createSession } = await import("/src/ui/sessions.ts");
    const { sendSessionInput, sendTerminalReply } = await import("/src/ui/broadcast.ts");
    const writes = [];
    api.terminalInput = async (id, data) => { writes.push([id, data]); };
    for (const id of ["B", "C"]) {
      await createSession(id, { id, name: id, username: "test", host: "demo.example", port: 22 });
    }
    activateSession("A");
    document.querySelector("#quick-broadcast-settings").click();
    const form = document.querySelector("#broadcast-input-dialog form");
    for (const id of ["A", "B"]) form.querySelector('[name="target"][value="' + id + '"]').click();
    form.elements.live.click();
    form.requestSubmit();
    await sendSessionInput(state.sessions.get("A"), "one");
    activateSession("C");
    await sendSessionInput(state.sessions.get("C"), "two");
    activateSession("B");
    await sendTerminalReply(state.sessions.get("B"), "reply");
    await sendSessionInput(state.sessions.get("B"), "three");
    return writes;
  });
  assert.deepEqual(calls, [["A", "one"], ["B", "one"], ["C", "two"], ["B", "reply"], ["A", "three"], ["B", "three"]]);
});

test("large directories support keyboard navigation and local filtering without extra requests", async t => {
  const page = await workbench(t);
  await page.evaluate(async () => {
    const { api } = await import("/src/api.ts");
    const { loadDirectory } = await import("/src/ui/files.ts");
    window.listCalls = 0;
    api.listDirectory = async () => {
      window.listCalls++;
      return Array.from({ length: 5000 }, (_, i) => ({
        name: "item-" + i, path: "/dir/item-" + i, size: 128, is_dir: false,
      }));
    };
    await loadDirectory("A", "/dir");
  });
  const input = page.locator(".file-filter");
  const rows = page.locator(".file-row");
  assert.ok(await rows.count() < 80);
  await input.press("ArrowDown");
  await page.keyboard.press("End");
  const current = page.locator(".file-name:focus");
  assert.equal(await current.getAttribute("data-path"), "/dir/item-4999");
  await page.keyboard.press("ArrowUp");
  assert.equal(await current.getAttribute("data-path"), "/dir/item-4998");
  await page.keyboard.press("Home");
  assert.equal(await current.getAttribute("data-path"), "/dir/item-0");
  await page.keyboard.press("Control+f");
  assert.equal(await input.evaluate(el => el === document.activeElement), true);
  await input.fill("ITEM-4279");
  assert.equal(await rows.count(), 1);
  assert.equal(await rows.first().getAttribute("data-path"), "/dir/item-4279");
  await input.press("Escape");
  assert.equal(await input.inputValue(), "");
  assert.equal(await page.locator(".file-count").textContent(), "5000");
  assert.equal(await page.evaluate(() => window.listCalls), 1);
});

test("process actions still address the correct row after scrolling and filtering", async t => {
  const page = await workbench(t, "en");
  await page.evaluate(async () => {
    const { api } = await import("/src/api.ts");
    const { state } = await import("/src/state.ts");
    const { setSessionMode } = await import("/src/ui/sessions.ts");
    api.listProcessesDetailed = async () => Array.from({ length: 2000 }, (_, i) => ({
      pid: i + 100, command: "job-" + i, cpu_percent: 0, memory_bytes: 512, user: "demo", stat: "R",
    }));
    state.sessions.get("A").opsTab = "processes";
    setSessionMode("ops");
  });
  const list = page.locator("#ops-proc-list");
  await list.evaluate(el => { el.scrollTop = el.scrollHeight; });
  await list.locator('[data-proc-kill="2099"]').waitFor();
  assert.ok(await list.locator(".proc-cols").count() < 80);
  await page.keyboard.press("Control+f");
  assert.equal(await page.evaluate(() => document.activeElement.id), "ops-proc-search");
  await page.keyboard.press("F5");
  await list.locator('[data-proc-kill="2099"]').waitFor();
  await page.locator("#ops-proc-search").fill("job-1783");
  assert.equal(await list.locator("[data-proc-kill]").getAttribute("data-proc-kill"), "1883");
  await page.locator("#ops-proc-search").fill("");
  assert.equal(await list.evaluate(el => el.scrollTop), 0);
  assert.equal(await list.locator("[data-proc-kill]").first().getAttribute("data-proc-kill"), "100");
});

test("quick command drafts survive history navigation and stay with their session", async t => {
  const page = await workbench(t);
  await page.evaluate(async () => {
    const { state } = await import("/src/state.ts");
    state.workbench.history = [{ command: "previous" }];
  });
  const input = page.locator("#quick-command-input");
  await input.fill("draft A");
  await input.press("ArrowUp");
  assert.equal(await input.inputValue(), "previous");
  await input.press("ArrowDown");
  assert.equal(await input.inputValue(), "draft A");
  await page.evaluate(async () => {
    const { createSession } = await import("/src/ui/sessions.ts");
    await createSession("B", { id: "B", name: "beta", username: "demo", host: "beta.example", port: 22 });
  });
  assert.equal(await input.inputValue(), "");
  await input.fill("draft B");
  await page.locator('[data-activate="A"]').click();
  assert.equal(await input.inputValue(), "draft A");
  await page.locator('[data-activate="B"]').click();
  assert.equal(await input.inputValue(), "draft B");
});

test("terminal search selects the right cells after wide characters", async t => {
  const page = await workbench(t);
  await page.evaluate(async () => {
    const { state } = await import("/src/state.ts");
    const terminal = state.sessions.get("A").terminal;
    await new Promise(resolve => terminal.write("输出内容：中文 demo", resolve));
  });
  await page.locator("#terminal-search-btn").click();
  const input = page.locator("#terminal-search-input");
  await input.fill("中文 demo");
  await input.press("Enter");
  await page.locator("#terminal-search-count").filter({ hasText: "1 / 1" }).waitFor();
  const selected = await page.evaluate(async () =>
    (await import("/src/state.ts")).state.sessions.get("A").terminal.getSelection());
  assert.equal(selected, "中文 demo");
});

test("saved connection cards retain focus and update their live status", async t => {
  const page = await workbench(t);
  const result = await page.evaluate(async () => {
    const { state } = await import("/src/state.ts");
    const { renderConnections, syncConnectionStatuses } = await import("/src/ui/connections.ts");
    state.connections.set("alpha", state.sessions.get("A").profile);
    renderConnections();
    const card = document.querySelector('[data-profile="alpha"]');
    const button = card.querySelector(".connection-open");
    button.focus();
    renderConnections();
    const live = card.classList.contains("has-session");
    state.sessions.get("A").status = "closed";
    syncConnectionStatuses();
    return [live, card.classList.contains("has-session"), button === document.activeElement];
  });
  assert.deepEqual(result, [true, false, true]);
});

test("editing ordinary chmod bits preserves special permissions", async t => {
  const page = await workbench(t);
  await page.evaluate(async () => {
    const { api } = await import("/src/api.ts");
    const { loadDirectory } = await import("/src/ui/files.ts");
    api.listDirectory = async () => [{ name: "shared", path: "/shared", is_dir: true }];
    api.getRemotePermissions = async () => 0o1755;
    api.setRemotePermissions = async (...args) => { window.chmod = args; };
    await loadDirectory("A", "/");
  });
  await page.locator(".file-name").click({ button: "right" });
  await page.locator('[data-action="chmod"]').click();
  await page.locator("#chmod-dialog").waitFor();
  assert.equal(await page.locator("#chmod-octal").inputValue(), "1755");
  await page.locator('[data-chmod-bit="0020"]').check();
  await page.locator('#chmod-form [type="submit"]').click();
  assert.deepEqual(await page.evaluate(() => window.chmod), ["A", "/shared", 0o1775]);
});

test("a delayed permission request cannot open a dialog on another host", async t => {
  const page = await workbench(t);
  const open = await page.evaluate(async () => {
    const { api } = await import("/src/api.ts");
    const { state } = await import("/src/state.ts");
    const { loadDirectory } = await import("/src/ui/files.ts");
    const slow = Promise.withResolvers();
    api.listDirectory = async () => [{ name: "file", path: "/file", is_dir: false, size: 1 }];
    api.getRemotePermissions = () => slow.promise;
    await loadDirectory("A", "/");
    document.querySelector(".file-name").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true }));
    document.querySelector('[data-action="chmod"]').click();
    state.sessions.set("B", { ...state.sessions.get("A"), id: "B" });
    state.activeId = "B";
    slow.resolve(0o644);
    await slow.promise;
    return document.querySelector("#chmod-dialog").open;
  });
  assert.equal(open, false);
});

test("the remote editor preserves CRLF and avoids unchanged writes", async t => {
  const page = await workbench(t);
  const writes = await page.evaluate(async () => {
    const { api } = await import("/src/api.ts");
    const { state } = await import("/src/state.ts");
    const { openRemoteFile } = await import("/src/ui/dialogs.ts");
    const result = [];
    api.readTextFile = async () => "first\r\nsecond\r\n";
    api.writeTextFile = async (...args) => { result.push(args); };
    for (const change of [false, true]) {
      await openRemoteFile(state.sessions.get("A"), "/file", "file", "edit");
      if (change) document.querySelector("#file-editor").value += "third\n";
      document.querySelector("#save-remote-file").click();
      await new Promise(resolve => setTimeout(resolve, 0));
    }
    return result;
  });
  assert.deepEqual(writes, [["A", "/file", "first\r\nsecond\r\nthird\r\n"]]);
});

test("concurrent transfer conflicts each receive their own answer", async t => {
  const page = await workbench(t);
  await page.evaluate(async () => {
    const { api } = await import("/src/api.ts");
    const { state } = await import("/src/state.ts");
    const { startFileDownload } = await import("/src/ui/transfers.ts");
    window.queued = [];
    api.inspectTransferConflicts = async (_id, _direction, [[name]]) => [
      { file_name: name, target_exists: true, source_size: 4, target_size: 8, part_bytes: 0 },
    ];
    api.enqueueTransfer = async task => {
      window.queued.push([task.localPath, task.conflictPolicy]);
      return { id: task.localPath, revision: 1, status: "queued", speed_bps: 0 };
    };
    window.done = Promise.all(["first", "second"].map(name =>
      startFileDownload(state.sessions.get("A"), "/" + name, name)));
  });
  const item = page.locator("#conflict-list strong");
  assert.equal(await item.textContent(), "first");
  await page.locator('[data-conflict-choice="cancel"]').click();
  await item.filter({ hasText: "second" }).waitFor();
  await page.locator('[data-conflict-choice="rename"]').click();
  assert.deepEqual(await page.evaluate(async () => { await window.done; return window.queued; }), [["second", "rename"]]);
});

test("switching WSL distros clears old charts, alerts and late metric errors", async t => {
  const page = await workbench(t);
  const result = await page.evaluate(async () => {
    const { state } = await import("/src/state.ts");
    const { api } = await import("/src/api.ts");
    const { refreshActiveOpsTab } = await import("/src/ui/ops.ts");
    const { fetchAndRenderMetrics } = await import("/src/ui/metrics.ts");
    const s = state.sessions.get("A");
    Object.assign(s, { kind: "local", localShell: "wsl", wslDistro: "one", mode: "ops", opsTab: "trends" });
    api.listWslDistros = async () => ["one", "two"];
    state.metricsSeries.set("A", [{ cpu: 95, memory: 90, disk: 60, rxRate: 0, txRate: 0 }]);
    state.metricsPeaks.set("A", state.metricsSeries.get("A")[0]);
    state.alertCooldowns.set("A:cpu", 100);
    state.alertCooldowns.set("B:cpu", 200);
    const pending = Promise.withResolvers();
    api.systemMetrics = () => pending.promise;
    await refreshActiveOpsTab();
    const first = fetchAndRenderMetrics(s);
    const select = document.querySelector("#ops-wsl-distro");
    select.value = "two";
    api.systemMetrics = () => new Promise(() => {});
    select.dispatchEvent(new Event("change"));
    pending.reject(new Error("old distro"));
    await first;
    return [s.wslDistro, state.metricsSeries.has("A"), state.metricsPeaks.has("A"),
      [...state.alertCooldowns.keys()], s.metricsElement.textContent.includes("old distro")];
  });
  assert.deepEqual(result, ["two", false, false, ["B:cpu"], false]);
});

for (const language of ["zh-CN", "en"]) {
  test(`SFTP retries the failed path and protects previews and edits (${language})`, async t => {
    const page = await workbench(t, language);
    await page.evaluate(async () => {
      const { api } = await import("/src/api.ts");
      const { loadDirectory } = await import("/src/ui/files.ts");
      let failed = false;
      api.listDirectory = async (_id, path) => {
        if (path !== "/docs") return [];
        if (!failed) {
          failed = true;
          throw new Error("Temporary failure");
        }
        return [{ name: "test.txt", path: "/docs/test.txt", size: 4, is_dir: false }];
      };
      api.readTextFile = async () => "test";
      window.writes = [];
      api.writeTextFile = async (...args) => { window.writes.push(args); };
      await loadDirectory("A", "/docs");
    });
    await page.locator(".retry-files").click();
    await page.locator(".file-name").press("Enter");
    const editor = page.locator("#file-editor");
    await editor.waitFor();
    assert.equal(await editor.isEditable(), false);
    await editor.press("Control+s");
    assert.deepEqual(await page.evaluate(() => window.writes), []);
    await page.locator("#save-remote-file").click();
    await editor.fill("changed");
    page.once("dialog", dialog => dialog.dismiss());
    await editor.press("Escape");
    assert.equal(await editor.inputValue(), "changed");
    await editor.press("Control+s");
    await editor.waitFor({ state: "hidden" });
    assert.deepEqual(await page.evaluate(() => window.writes), [["A", "/docs/test.txt", "changed"]]);
  });
}
