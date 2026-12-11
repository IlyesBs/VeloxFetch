// By hand, Linux: downloads left to the browser in a real Firefox, with the shipped extension and real (trusted) clicks
// (WebDriver BiDi). See real-browser-key.mjs for Chromium.
//
//   node tests/e2e/real-firefox-key.mjs [path-to-firefox]
//
// This copy of the extension asks for a helper that does not exist, so a download it takes over is asked from the server a
// second time (the browser gets it back), and one it leaves alone is asked for once: the server's count tells them apart.
// Uses a throwaway profile and home; nothing is installed.

import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { check, finish, sleep, waitFor } from "./harness.mjs";

const BROWSER = process.argv[2] ?? ["/snap/firefox/current/usr/lib/firefox/firefox", "/usr/lib/firefox/firefox"].find((p) => fs.existsSync(p));
if (process.platform !== "linux" || !BROWSER) {
  console.log("SKIP  no Firefox found");
  process.exit(0);
}
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "velox-ffkey-"));
const ext = path.join(dir, "extension");
fs.cpSync(path.resolve("apps/browser-extension/dist/firefox"), ext, { recursive: true });
const bg = path.join(ext, "background.js");
const source = fs.readFileSync(bg, "utf8");
fs.writeFileSync(bg, source.replace('HOST = "app.velox.fetch"', 'HOST = "app.velox.fetch.test"'));
if (!fs.readFileSync(bg, "utf8").includes("app.velox.fetch.test")) throw new Error("the helper's name was not replaced");

const asked = {};
const server = http.createServer((req, res) => {
  const name = new URL(req.url, "http://x").pathname.split("/").pop();
  if (!name || name === "favicon.ico") {
    res.setHeader("content-type", "text/html");
    const ids = ["one", "two", "three"];
    return res.end(`<!doctype html><style>body{margin:0}a,button{position:absolute;left:20px;width:300px;height:30px}</style>${ids.map((id, i) => `<a id="${id}" style="top:${20 + i * 50}px" href="/${id}.zip">${id}</a>`).join("")}
      <button id="script" style="top:170px" onclick="location.href='/script.zip'">script</button>`);
  }
  asked[name] = (asked[name] ?? 0) + 1;
  res.writeHead(200, { "content-type": "application/zip", "content-disposition": `attachment; filename="${name}"` });
  res.end("x".repeat(2000));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const base = `http://127.0.0.1:${server.address().port}`;

const profile = path.join(dir, "profile");
fs.mkdirSync(profile);
fs.mkdirSync(path.join(dir, "downloads"));
fs.writeFileSync(
  path.join(profile, "user.js"),
  [["browser.download.folderList", 2], ["browser.download.dir", path.join(dir, "downloads")], ["browser.download.useDownloadDir", true], ["browser.download.always_ask_before_handling_new_types", false], ["remote.active-protocols", 1], ["browser.shell.checkDefaultBrowser", false], ["datareporting.policy.dataSubmissionEnabled", false]]
    .map(([k, v]) => `user_pref(${JSON.stringify(k)}, ${JSON.stringify(v)});\n`)
    .join(""),
);
const port = 9950 + (process.pid % 40);
const browser = spawn(BROWSER, ["--headless", "--no-remote", "--remote-debugging-port", String(port), "--profile", profile, "about:blank"], { stdio: "ignore", env: { ...process.env, HOME: dir, MOZ_HEADLESS: "1" } });

try {
  const ws = await waitFor(
    () =>
      new Promise((resolve) => {
        const w = new WebSocket(`ws://127.0.0.1:${port}/session`);
        w.onopen = () => resolve(w);
        w.onerror = () => resolve(null);
      }),
    "Firefox",
    40000,
  );
  let seq = 0;
  const waiting = new Map();
  ws.onmessage = (m) => {
    const d = JSON.parse(m.data);
    waiting.get(d.id)?.(d);
    waiting.delete(d.id);
  };
  const send = (method, params) =>
    new Promise((resolve, reject) => {
      const id = ++seq;
      waiting.set(id, (d) => (d.type === "error" ? reject(new Error(`${method}: ${d.message}`)) : resolve(d.result)));
      ws.send(JSON.stringify({ id, method, params }));
    });
  const session = await send("session.new", { capabilities: {} });
  console.log(`(Firefox ${session.capabilities.browserVersion})`);
  await send("webExtension.install", { extensionData: { type: "path", path: ext } });
  await sleep(2500); // the extension registers its scripts
  const context = (await send("browsingContext.getTree", {})).contexts[0].context;
  await send("browsingContext.navigate", { context, url: base, wait: "complete" });
  await sleep(500);

  const SHIFT = "";
  const TOP = { one: 35, two: 85, three: 135, script: 185 };
  /** Clicks and says how often the server was then asked for the file. */
  const click = async (id, shift) => {
    const keys = shift ? [{ type: "key", id: "k", actions: [{ type: "keyDown", value: SHIFT }, { type: "pause" }, { type: "pause" }, { type: "pause" }, { type: "keyUp", value: SHIFT }] }] : [];
    const mouse = [{ type: "pause" }, { type: "pointerMove", x: 60, y: TOP[id] }, { type: "pointerDown", button: 0 }, { type: "pointerUp", button: 0 }];
    await send("input.performActions", { context, actions: [...keys, { type: "pointer", id: "m", parameters: { pointerType: "mouse" }, actions: mouse }] });
    const file = `${id}.zip`;
    await waitFor(() => asked[file] >= 1, `${file} to be asked for`, 15000);
    await sleep(3500);
    return asked[file];
  };
  check("an ordinary click: taken over, as always (and given back: no helper here)", (await click("one", false)) === 2, JSON.stringify(asked));
  check("Shift held: the browser keeps it", (await click("two", true)) === 1, JSON.stringify(asked));
  check("the next ordinary click is taken over again", (await click("three", false)) === 2, JSON.stringify(asked));
  check("Shift held on a button that starts it by script: kept", (await click("script", true)) === 1, JSON.stringify(asked));
} catch (e) {
  check("run completed", false, e.stack ?? String(e));
} finally {
  browser.kill();
  server.close();
  await sleep(1500);
  fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 400 });
}
finish();
