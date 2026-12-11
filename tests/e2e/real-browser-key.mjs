// Real-browser test of the downloads left to the browser: the shipped extension in a real Chromium, with real (trusted)
// mouse events from the DevTools protocol.
//
//   node tests/e2e/real-browser-key.mjs [path-to-chromium]
//
// VeloxFetch is not connected to this browser, so a download the extension takes over comes back to the browser as one
// started by the extension (`byExtensionId`), and one it leaves alone stays the page's own: that tells them apart.
//  * an ordinary click: taken over, as always;
//  * Shift held: the browser keeps it, once; the next ordinary click is taken over again;
//  * Shift held, a slow server that redirects elsewhere: kept; a button that starts the download by script: kept;
//  * Shift used to select text: changes nothing;
//  * the kinds of file the user leaves to the browser: kept, by name and by type; the others taken over.
// Uses a throwaway profile; nothing is installed.

import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { check, finish, sleep, waitFor } from "./harness.mjs";

const BROWSER = process.argv[2] ?? ["/snap/bin/chromium", "/usr/bin/chromium", "/usr/bin/chromium-browser"].find((p) => fs.existsSync(p));
if (!BROWSER) {
  console.log("SKIP  no Chromium found");
  process.exit(0);
}
const server = http.createServer(async (req, res) => {
  const u = new URL(req.url, "http://x");
  if (u.pathname === "/") {
    res.setHeader("content-type", "text/html");
    return res.end(`<!doctype html><meta charset="utf-8"><style>body{margin:0;font:16px sans-serif}a,button,p{position:absolute;left:40px;width:300px;height:30px;margin:0}</style>
      <a id="plain" style="top:20px" href="/file/plain.zip">plain</a>
      <a id="slow" style="top:70px" href="/slow?id=1">slow, elsewhere</a>
      <button id="script" style="top:120px" onclick="location.href='/file/script.zip?' + Math.random()">script</button>
      <p id="text" style="top:170px">some text to select</p>
      <a id="picture" style="top:220px" href="/file/photo.jpg">picture</a>
      <a id="nameless" style="top:270px" href="/nameless">a picture without a name</a>`);
  }
  if (u.pathname === "/slow") {
    await sleep(2500);
    return res.writeHead(302, { location: "/file/elsewhere.zip" }).end();
  }
  const name = u.pathname.split("/").pop();
  const type = name === "nameless" || name.endsWith(".jpg") ? "image/webp" : "application/zip";
  res.writeHead(200, { "content-type": type, "content-disposition": name === "nameless" ? "attachment" : `attachment; filename="${name}"` });
  res.end("x".repeat(2000));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const base = `http://127.0.0.1:${server.address().port}`;

// A snap browser can only use folders in the home folder.
const dir = fs.mkdtempSync(path.join(BROWSER.startsWith("/snap/") ? path.join(os.homedir(), "snap/chromium/common") : os.tmpdir(), "velox-key-"));
const ext = path.join(dir, "extension");
fs.cpSync(path.resolve("apps/browser-extension/dist/chrome"), ext, { recursive: true });
// Never a VeloxFetch installed on this computer: this copy asks for a helper that does not exist.
const bg = path.join(ext, "background.js");
fs.writeFileSync(bg, fs.readFileSync(bg, "utf8").replace('HOST = "app.velox.fetch"', 'HOST = "app.velox.fetch.test"'));
const profile = path.join(dir, "profile");
fs.mkdirSync(path.join(profile, "Default"), { recursive: true });
fs.mkdirSync(path.join(dir, "downloads"));
fs.writeFileSync(path.join(profile, "Default", "Preferences"), JSON.stringify({ download: { default_directory: path.join(dir, "downloads"), prompt_for_download: false } }));
const port = 9720 + (process.pid % 200);
const browser = spawn(
  BROWSER,
  [`--remote-debugging-port=${port}`, `--user-data-dir=${profile}`, `--load-extension=${ext}`, `--disable-extensions-except=${ext}`, "--disable-features=DisableLoadExtensionCommandLineSwitch", "--headless=new", "--no-first-run", "--no-default-browser-check", "--window-size=900,700", "about:blank"],
  { stdio: "ignore" },
);

let ws;
let seq = 0;
const waiting = new Map();
const cdp = (method, params = {}, sessionId) =>
  new Promise((resolve, reject) => {
    const id = ++seq;
    waiting.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params, ...(sessionId && { sessionId }) }));
  });
const attach = async (targetId) => (await cdp("Target.attachToTarget", { targetId, flatten: true })).sessionId;
const run = async (session, expression) => {
  const r = await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true }, session);
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
  return r.result.value;
};

try {
  const version = await waitFor(async () => {
    try {
      return await (await fetch(`http://127.0.0.1:${port}/json/version`)).json();
    } catch {
      return null;
    }
  }, "the browser", 30000);
  console.log(`(${version.Browser})`);
  ws = new WebSocket(version.webSocketDebuggerUrl);
  await new Promise((r, j) => ((ws.onopen = r), (ws.onerror = j)));
  ws.onmessage = (m) => {
    const d = JSON.parse(m.data);
    const p = d.id && waiting.get(d.id);
    if (p) (waiting.delete(d.id), d.error ? p.reject(new Error(d.error.message)) : p.resolve(d.result));
  };
  const targets = async () => (await cdp("Target.getTargets")).targetInfos;
  const worker = await waitFor(async () => (await targets()).find((t) => t.type === "service_worker" && t.url === "chrome-extension://gbcanjaaelioalfdggkhbbnbinmfgdbc/background.js"), "the extension", 20000);
  const sw = await attach(worker.targetId);
  await waitFor(() => run(sw, `typeof chrome !== "undefined" && !!chrome.scripting && typeof syncBrowserKey === "function"`), "the extension to be running");
  const pageTarget = (await targets()).find((t) => t.type === "page");
  const page = await attach(pageTarget.targetId);
  await waitFor(async () => (await run(sw, `chrome.scripting.getRegisteredContentScripts().then((l) => l.map((s) => s.id).sort().join())`)) === "velox-browserkey,velox-videobar", "the two scripts to be registered");
  check("the Shift key is listened for while downloads are taken over", true);
  await cdp("Page.navigate", { url: base }, page);
  await waitFor(() => run(page, `document.readyState === "complete" && !!document.getElementById("plain")`), "the page");

  const downloads = () => run(sw, `chrome.downloads.search({}).then((l) => l.map((d) => ({ id: d.id, url: d.finalUrl || d.url, by: !!d.byExtensionId, state: d.state })))`);
  const MODS = { shift: 8 };
  const click = async (id, shift) => {
    const y = await run(page, `document.getElementById(${JSON.stringify(id)}).getBoundingClientRect().top + 15`);
    const modifiers = shift ? MODS.shift : 0;
    for (const type of ["mousePressed", "mouseReleased"]) await cdp("Input.dispatchMouseEvent", { type, x: 60, y, button: "left", buttons: type === "mousePressed" ? 1 : 0, clickCount: 1, modifiers }, page);
  };
  /** Clicks, waits for the download that comes of it, and says who has it: "browser" or "taken". */
  const who = async (id, { shift = false, file }) => {
    const known = new Set((await downloads()).map((d) => d.id));
    await click(id, shift);
    const d = await waitFor(async () => (await downloads()).find((x) => !known.has(x.id) && x.state === "complete" && x.url.includes(file)), `${id} to be downloaded`, 20000);
    await sleep(300);
    return d.by ? "taken" : "browser";
  };

  check("an ordinary click: taken over, as always", (await who("plain", { file: "plain.zip" })) === "taken");
  // The extension does not take back, for a minute, a link it has just returned to the browser.
  const forget = () => run(sw, `(restarted = {}, true)`);
  await forget();
  check("Shift held: the browser keeps it", (await who("plain", { shift: true, file: "plain.zip" })) === "browser");
  check("once: the next ordinary click is taken over again", (await who("plain", { file: "plain.zip" })) === "taken");
  check("Shift held, a slow server that leads elsewhere: kept", (await who("slow", { shift: true, file: "elsewhere.zip" })) === "browser");
  check("Shift held on a button that starts it by script: kept", (await who("script", { shift: true, file: "script.zip" })) === "browser");
  await forget();
  await click("text", true);
  check("Shift to select text changes nothing", (await who("plain", { file: "plain.zip" })) === "taken");

  await forget();
  check("a picture is taken over while nothing is left to the browser", (await who("picture", { file: "photo.jpg" })) === "taken");
  await forget();
  await run(sw, `chrome.storage.local.set({ leave: { extensions: ["jpg", "webp"], types: ["image/"] } })`);
  check("pictures left to the browser: it keeps them", (await who("picture", { file: "photo.jpg" })) === "browser");
  check("also one without a name, by its type", (await who("nameless", { file: "nameless" })) === "browser");
  check("another kind is taken over as always", (await who("plain", { file: "plain.zip" })) === "taken");

  await run(sw, `setSettings({ intercept: false }).then(() => true)`);
  check("take-over turned off: the Shift key is not listened for any more", (await run(sw, `chrome.scripting.getRegisteredContentScripts().then((l) => l.map((s) => s.id).join())`)) === "velox-videobar");
  check("and the browser downloads everything", (await who("plain", { file: "plain.zip" })) === "browser");
} catch (e) {
  check("run completed", false, e.stack ?? String(e));
} finally {
  browser.kill();
  server.close();
  await sleep(800);
  fs.rmSync(dir, { recursive: true, force: true });
}
finish();
