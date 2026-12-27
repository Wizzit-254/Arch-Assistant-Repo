// Arch Assistant preload bridge (sandbox-safe).
// Exposes ONLY validated IPC calls to the renderer:
//   window.electronAPI.openUrl(url) -> disabled external URL guard
//   window.electronAPI.introSeen()  -> marks the first-run intro as seen
//   window.electronAPI.getToken()   -> fetches per-launch loopback API token without exposing it in URLs
//   window.electronAPI.pickFolder() -> opens native folder picker for Nue Cowork workspace
//   window.electronAPI.pickFile()   -> opens native file picker to pin a file into workspace
//   window.electronAPI.getNueStartup() -> checks whether Nue launches on Windows startup
//   window.electronAPI.setNueStartup(enabled) -> enables or disables Nue on Windows startup
const { contextBridge, ipcRenderer } = require("electron");

function isWebUrl(u) {
  return typeof u === "string" && /^(https?:\/\/)/i.test(u.trim());
}

try {
  contextBridge.exposeInMainWorld("electronAPI", {
    openUrl: (url) => {
      if (isWebUrl(url)) ipcRenderer.invoke("open-url", url.trim());
    },
    introSeen: () => ipcRenderer.invoke("intro-seen"),
    getToken: () => {
      try {
        return ipcRenderer.sendSync("arch-get-token") || "";
      } catch (e) {
        return "";
      }
    },
    pickFolder: () => ipcRenderer.invoke("pick-folder"),
    pickFile: () => ipcRenderer.invoke("pick-file"),
    getNueStartup: () => ipcRenderer.invoke("get-nue-startup"),
    setNueStartup: (enabled) => ipcRenderer.invoke("set-nue-startup", !!enabled),
  });
} catch (e) { /* renderer without bridge: degrades silently */ }
