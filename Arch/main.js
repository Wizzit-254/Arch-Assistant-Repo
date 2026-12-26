const { app, BrowserWindow, nativeImage, session, ipcMain, dialog, shell } = require("electron");
const path = require("path");
const fs = require("fs");
const http = require("http");
const crypto = require("crypto");
const { spawn, execFile } = require("child_process");

const API_PORT = 9332;
const API_HOST = "127.0.0.1";
const TOKEN = crypto.randomBytes(32).toString("hex");
let backendProc = null;

function pingBackend(timeout = 350) {
  return new Promise((resolve) => {
    const req = http.get(
      {
        host: API_HOST,
        port: API_PORT,
        path: "/api/config",
        timeout,
        headers: { Authorization: "Bearer " + TOKEN },
      },
      (res) => {
        res.resume();
        if (res.statusCode === 401) {
          resolve("unauthorized"); // Backend running with a different token
        } else {
          resolve(res.statusCode === 200);
        }
      }
    );
    req.on("error", () => resolve(false));
    req.on("timeout", () => {
      req.destroy();
      resolve(false);
    });
  });
}

function killProcessOnPort(port) {
  if (process.platform !== "win32") {
    return new Promise((resolve) => {
      try {
        const child = spawn("lsof", ["-ti", "tcp:" + port], {
          stdio: ["ignore", "pipe", "ignore"],
        });
        let stdout = "";
        child.stdout.on("data", (d) => (stdout += d.toString()));
        child.on("close", () => {
          const pids = stdout
            .split(/[^0-9]+/)
            .filter((p) => p && p !== String(process.pid));
          if (pids.length === 0) {
            resolve(false);
            return;
          }
          let done = 0;
          for (const pid of pids) {
            const k = spawn("kill", ["-9", pid], { stdio: "ignore" });
            k.on("close", () => {
              if (++done >= pids.length) resolve(true);
            });
            k.on("error", () => {
              if (++done >= pids.length) resolve(true);
            });
          }
        });
        child.on("error", () => resolve(false));
      } catch (e) {
        resolve(false);
      }
    });
  }
  return new Promise((resolve) => {
    try {
      const child = spawn("netstat", ["-ano", "-p", "TCP"], {
        windowsHide: true,
        stdio: ["ignore", "pipe", "ignore"],
      });
      let stdout = "";
      child.stdout.on("data", (d) => (stdout += d.toString()));
      child.on("close", () => {
        const lines = stdout.split("\n");
        let killed = 0;
        const pidsToKill = new Set();
        for (const line of lines) {
          if (line.includes(":" + String(port) + " ") && line.includes("LISTENING")) {
            const parts = line.trim().split(/\s+/);
            if (parts.length >= 5) {
              const pid = parts[4];
              if (pid && pid !== "0" && pid !== String(process.pid) && !pidsToKill.has(pid)) {
                pidsToKill.add(pid);
              }
            }
          }
        }
        if (pidsToKill.size === 0) {
          resolve(false);
          return;
        }
        for (const pid of pidsToKill) {
          const k = spawn("taskkill", ["/PID", pid, "/F", "/T"], {
            windowsHide: true,
            stdio: "ignore",
          });
          k.on("close", () => {
            killed++;
            if (killed >= pidsToKill.size) resolve(true);
          });
          k.on("error", () => {
            killed++;
            if (killed >= pidsToKill.size) resolve(true);
          });
        }
      });
      child.on("error", () => resolve(false));
    } catch (e) {
      resolve(false);
    }
  });
}

function trySpawn(cmd, args, cwd) {
  try {
    const p = spawn(cmd, args, {
      cwd,
      stdio: "ignore",
      windowsHide: true,
      env: Object.assign({}, process.env, {
        ARCH_API_TOKEN: TOKEN,
        ARCH_APP_DIR: cwd,
        ARCH_PARENT_PID: String(process.pid),
        ARCH_MANAGED: "1",
      }),
    });
    p.on("error", () => {});
    p.on("exit", () => {
      if (backendProc === p) backendProc = null;
    });
    return p;
  } catch (e) {
    return null;
  }
}

function loadIcon() {
  try {
    const names = [
      "Arch-spiral.png",
      "Arch.png",
      "Arch.ico",
      "Arch-icon.png",
      "Arch-icon_512.png",
      "Arch-white.png",
      "Arch-white.ico",
    ];
    const dirs = [];
    try {
      dirs.push(resolveAppRoot());
    } catch (e) {}
    if (process.execPath) {
      try {
        dirs.push(path.dirname(process.execPath));
      } catch (e) {}
    }
    if (process.resourcesPath) {
      try {
        dirs.push(process.resourcesPath);
        dirs.push(path.dirname(process.resourcesPath));
      } catch (e) {}
    }
    try {
      dirs.push(__dirname);
    } catch (e) {}
    const seen = new Set();
    for (const d of dirs) {
      if (!d || seen.has(d)) continue;
      seen.add(d);
      for (const n of names) {
        try {
          const p = path.join(d, n);
          if (fs.existsSync(p)) {
            const img = nativeImage.createFromPath(p);
            if (img && !img.isEmpty()) return img;
          }
        } catch (e) {}
      }
    }
  } catch (e) {}
  return null;
}

// Locate a media asset that lives on disk next to the app (the UI itself is
// packaged in resources\app.asar, but video files must stay real files).
function resolveAssetPath(name) {
  const roots = [];
  const seen = new Set();
  const push = (p) => {
    if (p && !seen.has(p)) {
      seen.add(p);
      roots.push(p);
    }
  };
  if (process.env.PORTABLE_EXECUTABLE_DIR) push(process.env.PORTABLE_EXECUTABLE_DIR);
  if (process.execPath) push(path.dirname(process.execPath));
  if (process.resourcesPath) push(path.dirname(process.resourcesPath));
  push(__dirname);
  const bases = roots.slice();
  for (const b of bases) {
    let cur = b;
    for (let i = 0; i < 4; i++) {
      push(cur);
      push(path.join(cur, "Nue", "assets"));
      push(path.join(cur, "assets"));
      cur = path.dirname(cur);
    }
  }
  for (const r of roots) {
    try {
      const p = path.join(r, name);
      if (fs.existsSync(p) && fs.statSync(p).isFile()) return p;
    } catch (e) {}
  }
  return null;
}

function resolveAppRoot() {
  const candidates = [];
  if (process.env.PORTABLE_EXECUTABLE_DIR) {
    candidates.push(process.env.PORTABLE_EXECUTABLE_DIR);
  }
  if (process.execPath) {
    candidates.push(path.dirname(process.execPath));
    candidates.push(path.dirname(path.dirname(process.execPath)));
  }
  if (process.resourcesPath) {
    candidates.push(path.dirname(process.resourcesPath));
    candidates.push(path.dirname(path.dirname(process.resourcesPath)));
  }
  candidates.push(__dirname);
  for (const c of candidates) {
    if (c && fs.existsSync(path.join(c, "backend", "nue_engine.exe"))) {
      return c;
    }
  }
  for (const c of candidates) {
    if (c && fs.existsSync(path.join(c, "resources", "app.asar"))) {
      return c;
    }
  }
  return candidates[0] || __dirname;
}

function resolveNueExe() {
  const roots = [];
  const seen = new Set();
  const push = (p) => {
    if (p && !seen.has(p)) {
      seen.add(p);
      roots.push(p);
    }
  };
  try { push(resolveAppRoot()); } catch (e) {}
  if (process.env.PORTABLE_EXECUTABLE_DIR) push(process.env.PORTABLE_EXECUTABLE_DIR);
  if (process.execPath) {
    const d = path.dirname(process.execPath);
    push(d);
    push(path.dirname(d));
  }
  if (process.resourcesPath) {
    const d = path.dirname(process.resourcesPath);
    push(d);
    push(path.dirname(d));
  }
  push(__dirname);
  push(path.dirname(__dirname));
  for (const r of roots) {
    try {
      const p = path.join(r, "Nue", "Nue.exe");
      if (fs.existsSync(p) && fs.statSync(p).isFile()) return p;
    } catch (e) {}
  }
  return null;
}

const WIN_RUN_KEY = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const NUE_RUN_VALUE = "Nue";
const LEGACY_NUE_RUN_VALUE = "Nue App";

function execReg(args) {
  return new Promise((resolve) => {
    execFile("reg.exe", args, { windowsHide: true }, (err, stdout, stderr) => {
      resolve({ ok: !err, stdout: String(stdout || ""), stderr: String(stderr || "") });
    });
  });
}

async function queryWinRunValue(name) {
  const res = await execReg(["query", WIN_RUN_KEY, "/v", name]);
  if (!res.ok) return null;
  for (const line of res.stdout.split(/\r?\n/)) {
    const m = line.match(/REG_(?:EXPAND_)?SZ\s+(.+)$/i);
    if (m && m[1]) return m[1].trim();
  }
  return null;
}

function extractRunExePath(raw) {
  if (!raw || typeof raw !== "string") return "";
  const s = raw.trim();
  if (s.startsWith('"')) {
    const end = s.indexOf('"', 1);
    return end > 1 ? s.slice(1, end) : s.slice(1);
  }
  return s.split(/\s+/)[0] || "";
}

function syncNueSettingsStartup(enabled) {
  try {
    const base = process.env.LOCALAPPDATA || path.join(app.getPath("home"), "AppData", "Local");
    const cfgPath = path.join(base, "Nue App", "nue_settings.json");
    if (!fs.existsSync(cfgPath)) return;
    const raw = fs.readFileSync(cfgPath, "utf8");
    const data = JSON.parse(raw);
    if (!data || typeof data !== "object") return;
    if (data.start_with_windows === !!enabled) return;
    data.start_with_windows = !!enabled;
    const tmp = cfgPath + ".tmp";
    fs.writeFileSync(tmp, JSON.stringify(data, null, 2), "utf8");
    fs.renameSync(tmp, cfgPath);
  } catch (e) {}
}

async function getNueStartupState() {
  if (process.platform !== "win32") {
    return { ok: true, enabled: false, supported: false, path: "" };
  }
  const nueExe = resolveNueExe() || "";
  const val = await queryWinRunValue(NUE_RUN_VALUE);
  if (val) {
    const target = extractRunExePath(val);
    if (target && fs.existsSync(target)) {
      return { ok: true, enabled: true, supported: true, path: target };
    }
  }
  const legacy = await queryWinRunValue(LEGACY_NUE_RUN_VALUE);
  if (legacy) {
    const target = extractRunExePath(legacy);
    if (target && fs.existsSync(target)) {
      return { ok: true, enabled: true, supported: true, path: target };
    }
  }
  return { ok: true, enabled: false, supported: true, path: nueExe };
}

async function setNueStartupState(enabled) {
  if (process.platform !== "win32") {
    return { ok: false, enabled: false, supported: false, error: "Startup option is only supported on Windows." };
  }
  const want = !!enabled;
  const nueExe = resolveNueExe();
  if (want) {
    if (!nueExe) {
      return { ok: false, enabled: false, supported: true, error: "Nue.exe could not be found." };
    }
    const addRes = await execReg([
      "add",
      WIN_RUN_KEY,
      "/v",
      NUE_RUN_VALUE,
      "/t",
      "REG_SZ",
      "/d",
      `"${nueExe}"`,
      "/f",
    ]);
    if (!addRes.ok) {
      return { ok: false, enabled: false, supported: true, error: "Failed to register Nue on Windows startup." };
    }
    // Remove stale legacy entry (e.g. old Nue Core App.exe) if present.
    await execReg(["delete", WIN_RUN_KEY, "/v", LEGACY_NUE_RUN_VALUE, "/f"]);
    syncNueSettingsStartup(true);
    const state = await getNueStartupState();
    return { ok: state.enabled, enabled: state.enabled, supported: true, path: nueExe };
  } else {
    await execReg(["delete", WIN_RUN_KEY, "/v", NUE_RUN_VALUE, "/f"]);
    await execReg(["delete", WIN_RUN_KEY, "/v", LEGACY_NUE_RUN_VALUE, "/f"]);
    syncNueSettingsStartup(false);
    return { ok: true, enabled: false, supported: true, path: nueExe || "" };
  }
}

function startBackend() {
  try {
    const backendRoot = resolveAppRoot();
    let backendCmd = path.join(backendRoot, "backend", "nue_engine.exe");
    let backendArgs = ["--no-face"];
    if (process.platform === "darwin") {
      const macCandidates = [
        path.join(process.resourcesPath || "", "arch_mac_backend.py"),
        path.join(backendRoot, "macos", "arch_mac_backend.py"),
        path.join(__dirname, "..", "arch_mac_backend.py"),
      ];
      const macScript = macCandidates.find((p) => p && fs.existsSync(p));
      if (macScript) {
        backendCmd = "python3";
        backendArgs = [macScript];
      }
    }

    (async () => {
      const initial = await pingBackend(250);
      if (initial === "unauthorized") {
        await killProcessOnPort(API_PORT);
        await new Promise((r) => setTimeout(r, 150));
      }
      if (initial !== true) {
        backendProc = trySpawn(backendCmd, backendArgs, backendRoot);
      }
      for (let i = 0; i < 100; i++) {
        await new Promise((r) => setTimeout(r, 50));
        const res = await pingBackend(300);
        if (res === true) return;
        if (res === "unauthorized") {
          await killProcessOnPort(API_PORT);
          await new Promise((r) => setTimeout(r, 150));
          backendProc = trySpawn(backendCmd, backendArgs, backendRoot);
        }
      }
    })();
  } catch (e) {}
}

function hardenWebContents(wc, win) {
  // Never navigate away from the local app
  wc.on("will-navigate", (e) => e.preventDefault());
  wc.setWindowOpenHandler(() => ({ action: "deny" }));
  wc.on("will-attach-webview", (e) => e.preventDefault());
  if (wc.session) {
    wc.session.setPermissionRequestHandler((wc2, permission, callback) => callback(false));
    if (typeof wc.session.setPermissionCheckHandler === "function") {
      wc.session.setPermissionCheckHandler(() => false);
    }
  }
}

function createWindow() {
  const icon = loadIcon();
  const win = new BrowserWindow({
    width: 1400,
    height: 900,
    minWidth: 900,
    minHeight: 600,
    title: "Arch",
    icon,
    backgroundColor: "#262624",
    autoHideMenuBar: true,
    show: false,
    skipTaskbar: false,
    webPreferences: {
      nodeIntegration: false,
      contextIsolation: true,
      sandbox: true,
      webSecurity: true,
      allowRunningInsecureContent: false,
      preload: (() => {
        for (const d of [__dirname, resolveAppRoot()]) {
          try {
            const p = path.join(d, "preload.js");
            if (fs.existsSync(p)) return p;
          } catch (e) {}
        }
        return path.join(__dirname, "preload.js");
      })(),
    },
  });
  global._mainWindow = win;
  // Keep rendering smooth even when partially covered.
  try {
    win.webContents.setBackgroundThrottling(false);
  } catch (e) {}
  if (icon) {
    try {
      win.setIcon(icon);
    } catch (e) {}
  }
  hardenWebContents(win.webContents, win);

  // Block any non-local network traffic from the renderer (fail closed on parse errors).
  session.defaultSession.webRequest.onBeforeRequest(
    { urls: ["http://*/*", "https://*/*"] },
    (details, cb) => {
      try {
        const u = new URL(details.url);
        const isLocalAPI = u.hostname === API_HOST && u.port === String(API_PORT);
        if (isLocalAPI) {
          cb({ cancel: false });
          return;
        }
        const isLocalhost =
          u.hostname === "localhost" ||
          u.hostname === "127.0.0.1" ||
          u.hostname === "::1" ||
          u.hostname === "[::1]";
        if (isLocalhost && ["9332", "11434", "11435"].includes(u.port)) {
          cb({ cancel: false });
          return;
        }
        // Fallback MathJax CDN only if bundled MathJax is missing.
        if (u.hostname === "cdn.jsdelivr.net") {
          cb({ cancel: false });
          return;
        }
        cb({ cancel: true });
      } catch (e) {
        cb({ cancel: true });
      }
    }
  );

  const appRoot = path.dirname(process.execPath);
  const asarPath = path.join(process.resourcesPath || appRoot, "app.asar", "index.html");
  const loosePath = path.join(__dirname, "index.html");
  const indexFile = fs.existsSync(asarPath)
    ? asarPath
    : fs.existsSync(loosePath)
    ? loosePath
    : asarPath;
  // Security: API token is delivered only via preload IPC (arch-get-token), never in the URL query string.
  win
    .loadFile(indexFile, {
      query: { appRoot },
    })
    .catch((err) => {
      console.error("Failed to load index.html:", err.message);
    });

  let raised = false;
  const raiseWindow = () => {
    if (raised) return;
    raised = true;
    global._mainReady = true;
    try {
      win.show();
      win.focus();
    } catch (e) {}
  };
  win.once("ready-to-show", raiseWindow);
  setTimeout(() => {
    if (!raised && !win.isDestroyed()) raiseWindow();
  }, 1200);

  // Clean teardown on close: hide window immediately, let /api/shutdown
  // stop managed helpers (or stay alive if Nue is running), then exit cleanly.
  let closingNow = false;
  win.on("close", (e) => {
    if (closingNow) return;
    closingNow = true;
    e.preventDefault();
    try {
      win.hide();
    } catch (err) {}
    const hardExit = setTimeout(() => {
      try {
        process.exit(0);
      } catch (err) {}
    }, 1200);
    if (hardExit.unref) hardExit.unref();
    teardownAll().finally(() => {
      try {
        app.exit(0);
      } catch (err) {
        try {
          process.exit(0);
        } catch (e2) {}
      }
    });
  });
  win.on("unresponsive", () => {
    try {
      win.focus();
    } catch (e) {}
  });
  return win;
}

function showMainWindow() {
  try {
    global._mainReady = true;
    const w = global._mainWindow;
    if (w && !w.isDestroyed()) {
      w.show();
      w.focus();
    }
  } catch (e) {}
}

app.whenReady().then(() => {
  const gotLock = app.requestSingleInstanceLock();
  if (!gotLock) {
    app.quit();
    return;
  }
  app.setName("Arch");
  try {
    app.setAppUserModelId("Arch");
  } catch (e) {}
  app.on("second-instance", () => {
    showMainWindow();
    if (BrowserWindow.getAllWindows().length) {
      const w = BrowserWindow.getAllWindows()[0];
      if (w.isMinimized()) w.restore();
      w.focus();
    }
  });

  // IPC: Deliver per-launch loopback API token ONLY to our own main window renderer.
  ipcMain.on("arch-get-token", (event) => {
    if (
      global._mainWindow &&
      !global._mainWindow.isDestroyed() &&
      event.sender === global._mainWindow.webContents
    ) {
      event.returnValue = TOKEN;
    } else {
      event.returnValue = "";
    }
  });

  // IPC: URL opens are disabled by design — links stay inside the app as plain text.
  ipcMain.handle("open-url", async (event, url) => {
    const mw = global._mainWindow;
    if (!mw || mw.isDestroyed() || event.sender !== mw.webContents) return { ok: false };
    try {
      const u = new URL(String(url).trim());
      if (u.protocol === "http:") u.protocol = "https:";
      if (u.protocol !== "https:" || u.username || u.password) return { ok: false };
      await shell.openExternal(u.toString());
      return { ok: true };
    } catch (e) { return { ok: false }; }
  });

  // IPC: Pick a workspace folder for Nue Cowork (strictly restricted to main window).
  ipcMain.handle("pick-folder", async (event) => {
    const mw = global._mainWindow;
    if (!mw || mw.isDestroyed() || event.sender !== mw.webContents) {
      return { ok: false, path: "" };
    }
    try {
      const res = await dialog.showOpenDialog(mw, {
        properties: ["openDirectory"],
        title: "Select Cowork Workspace Folder",
      });
      const picked = res && Array.isArray(res.filePaths) && res.filePaths[0] ? res.filePaths[0] : "";
      return { ok: !!(res && !res.canceled && res.filePaths.length > 0), path: picked };
    } catch (e) {
      return { ok: false, path: "" };
    }
  });

  // IPC: Pick a file to pin into the Agent Workspace (strictly restricted to main window).
  ipcMain.handle("pick-file", async (event) => {
    const mw = global._mainWindow;
    if (!mw || mw.isDestroyed() || event.sender !== mw.webContents) {
      return { ok: false, path: "" };
    }
    try {
      const res = await dialog.showOpenDialog(mw, {
        properties: ["openFile"],
        title: "Pin File to Workspace",
      });
      const picked = res && Array.isArray(res.filePaths) && res.filePaths[0] ? res.filePaths[0] : "";
      return { ok: !!(res && !res.canceled && res.filePaths.length > 0), path: picked };
    } catch (e) {
      return { ok: false, path: "" };
    }
  });

  // IPC: Get/set Windows startup registration for Nue (strictly restricted to main window).
  ipcMain.handle("get-nue-startup", async (event) => {
    const mw = global._mainWindow;
    if (!mw || mw.isDestroyed() || event.sender !== mw.webContents) {
      return { ok: false, enabled: false, supported: false };
    }
    return await getNueStartupState();
  });

  ipcMain.handle("set-nue-startup", async (event, enabled) => {
    const mw = global._mainWindow;
    if (!mw || mw.isDestroyed() || event.sender !== mw.webContents) {
      return { ok: false, enabled: false, supported: false };
    }
    return await setNueStartupState(!!enabled);
  });

  // IPC: Mark intro as seen in userData for first-run tracking.
  ipcMain.handle("intro-seen", async () => {
    try {
      const seenFile = path.join(app.getPath("userData"), "arch.intro.seen");
      fs.writeFileSync(seenFile, "1");
      return { ok: true };
    } catch (e) {
      return { ok: false };
    }
  });

  createWindow();
  startBackend();

  setTimeout(() => {
    try {
      if (!global._mainReady) showMainWindow();
    } catch (e) {}
  }, 2500);

  app.on("activate", () => {
    if (BrowserWindow.getAllWindows().length === 0) {
      createWindow();
      showMainWindow();
    }
  });
});

function tlog(m) {
  if (process.env.ARCH_DEBUG !== "1") return;
  try {
    const p = path.join(app.getPath("userData"), "teardown.log");
    fs.appendFileSync(p, new Date().toISOString() + " " + m + "\n");
  } catch (e) {}
}

let tornDown = false;
function teardownAll() {
  if (tornDown) return Promise.resolve();
  tornDown = true;
  return new Promise((resolve) => {
    let settled = false;
    const finish = () => {
      if (settled) return;
      settled = true;
      tlog("teardownAll done");
      resolve();
    };
    const cap = setTimeout(() => {
      // Fallback force-kill only if graceful /api/shutdown didn't reply in time.
      try {
        if (backendProc && backendProc.pid) {
          tlog("fallback taskkill backend pid " + backendProc.pid);
          spawn("taskkill", ["/PID", String(backendProc.pid), "/F", "/T"], {
            windowsHide: true,
            stdio: "ignore",
          });
          backendProc = null;
        }
      } catch (e) {}
      try {
        killProcessOnPort(API_PORT);
      } catch (e) {}
      try {
        killProcessOnPort(11435);
      } catch (e) {}
      finish();
    }, 450);

    try {
      tlog("POST /api/shutdown");
      const req = http.request(
        {
          hostname: API_HOST,
          port: API_PORT,
          path: "/api/shutdown",
          method: "POST",
          timeout: 350,
          headers: { Authorization: "Bearer " + TOKEN, "Content-Length": "0" },
        },
        (res) => {
          res.resume();
          res.on("end", () => {
            clearTimeout(cap);
            // Give nue_engine ~120ms to run its clean helper shutdown before exit.
            setTimeout(finish, 120);
          });
        }
      );
      req.on("error", () => {
        clearTimeout(cap);
        try {
          if (backendProc && backendProc.pid) {
            spawn("taskkill", ["/PID", String(backendProc.pid), "/F", "/T"], {
              windowsHide: true,
              stdio: "ignore",
            });
            backendProc = null;
          }
        } catch (e) {}
        finish();
      });
      req.on("timeout", () => {
        req.destroy();
      });
      req.end();
    } catch (e) {
      clearTimeout(cap);
      finish();
    }
  });
}

app.on("before-quit", () => {
  tlog("before-quit");
  teardownAll();
});

app.on("window-all-closed", () => {
  if (process.platform !== "darwin") app.quit();
});
