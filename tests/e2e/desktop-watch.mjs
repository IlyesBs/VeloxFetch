// End-to-end test of "Watched links" with the real desktop app: the page in the sidebar, empty at first; a file link
// added from the form is only looked at (nothing downloaded); when the server has a new version, it downloads byte for
// byte (the user chose "start at once"). A release page: the links already on it are never downloaded; a new one that
// matches the filter waits in the app's confirmation, marked as a watched link's new version. Pause, how often, a
// link that fails, Stop watching. Every language is translated and fits. A second copy asks in the real download popup.
// Writes docs/screenshots/watched-dark.png.
//
//   node tests/e2e/desktop-watch.mjs [path-to-debug-velox-desktop]

import http from "node:http";
import { check, createHarness, crypto, exe, finish, fs, path, waitFor } from "./harness.mjs";

const APP = path.resolve(process.argv[2] ?? exe("target/debug/velox-desktop"));
const SHOTS = path.resolve("docs/screenshots");

let version = { etag: '"v1"', data: crypto.randomBytes(3 * 1024 * 1024) };
const FILES = crypto.randomBytes(2 * 1024 * 1024);
let releases = ["app-1.0-x64.zip", "app-1.0-arm64.zip"];
const page = () =>
  `<!doctype html><html><body><h1>Releases</h1><ul>${releases.map((f) => `<li><a href="/files/${f}">${f}</a></li>`).join("")}</ul><a href="/notes.html">notes</a></body></html>`;

function send(req, res, body, headers) {
  const m = /bytes=(\d+)-(\d*)/.exec(req.headers.range ?? "");
  let [start, end, status] = [0, body.length - 1, 200];
  const h = { "Accept-Ranges": "bytes", "Content-Type": "application/octet-stream", ...headers };
  if (m) {
    start = Number(m[1]);
    end = m[2] ? Math.min(Number(m[2]), body.length - 1) : body.length - 1;
    status = 206;
    h["Content-Range"] = `bytes ${start}-${end}/${body.length}`;
  }
  h["Content-Length"] = end - start + 1;
  res.writeHead(status, h);
  if (req.method === "HEAD") return void res.end();
  res.end(body.subarray(start, end + 1));
}

const server = http.createServer((req, res) => {
  const p = new URL(req.url, "http://x").pathname;
  if (p.endsWith(".html")) {
    const html = Buffer.from(page());
    res.writeHead(200, { "Content-Type": "text/html; charset=utf-8", "Content-Length": html.length });
    return void res.end(req.method === "HEAD" ? undefined : html);
  }
  if (p.startsWith("/gone/")) return void res.writeHead(404).end();
  if (p.startsWith("/files/")) return send(req, res, FILES, { ETag: '"files"' });
  send(req, res, version.data, { ETag: version.etag });
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const ORIGIN = `http://127.0.0.1:${server.address().port}`;

const H = createHarness({ port: 9449, appPath: APP });
// A second copy that asks in the real download popup ("": not the main window, as the other tests do).
const P = createHarness({ port: 9450, appPath: APP, env: { VELOX_PENDING_IN_MAIN: "" } });
const ev = (expr) => H.page(expr).then((r) => r.ok);
const has = (sel) => ev(`!!document.querySelector(${JSON.stringify(sel)})`);
const text = (sel) => ev(`document.querySelector(${JSON.stringify(sel)})?.innerText ?? null`);
const click = async (sel) => {
  await waitFor(() => has(sel), `element ${sel}`);
  return H.page(`(() => { document.querySelector(${JSON.stringify(sel)}).click(); return true; })()`);
};
const type = (sel, value) =>
  H.page(`(() => { const e = document.querySelector(${JSON.stringify(sel)});
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(e, ${JSON.stringify(value)});
    e.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`);
const choose = (sel, value) =>
  H.page(`(() => { const e = document.querySelector(${JSON.stringify(sel)});
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(e, ${JSON.stringify(String(value))});
    e.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
/** The row of a watched link (its index among the rows: they are in the order they were added). */
const row = (i) => `[data-testid=watch-row]:nth-child(${i + 1})`;
const watches = async () => (await H.invoke("list_watches")).ok ?? [];
const toasts = () => ev(`[...document.querySelectorAll('[role=status], .toast')].map((e) => e.innerText).join(' | ')`);

async function finished(id) {
  await waitFor(async () => (await H.invoke("get_download", { id })).ok?.status === "completed", "the download to finish", 60000);
  return (await H.invoke("get_download", { id })).ok;
}

async function add(url, { every, filter, ask = true } = {}) {
  await type("[data-testid=watch-url]", url);
  if (every) await choose("[data-testid=watch-every]", every);
  if (filter !== undefined) await type("[data-testid=watch-filter]", filter);
  const checked = await ev(`document.querySelector('[data-testid=watch-ask]').checked`);
  if (checked !== ask) await click("[data-testid=watch-ask]");
  const before = (await watches()).length;
  await click("[data-testid=watch-add]");
  await waitFor(async () => (await watches()).length === before + 1, "the link to be watched");
  const w = (await watches()).at(-1);
  await waitFor(async () => (await watches()).find((x) => x.id === w.id)?.checkedAt != null, "its first check", 20000);
  return before;
}

try {
  await H.launch();
  await waitFor(async () => (await text("header"))?.includes("VeloxFetch"), "UI to render");
  await ev(`(() => { window.__errs = []; window.addEventListener('error', (e) => window.__errs.push(e.message)); return true; })()`);

  // ============================================================ the page, empty at first
  check("Watched links is in the sidebar", (await text("[data-testid=nav-watched]"))?.includes("Watched links"));
  await click("[data-testid=nav-watched]");
  await waitFor(() => has("[data-testid=watched-view]"), "the Watched links page");
  check("nothing is watched at first", (await has("[data-testid=watch-form]")) && !(await has("[data-testid=watch-row]")) && (await watches()).length === 0);
  check("asking first is the default", await ev(`document.querySelector('[data-testid=watch-ask]').checked`));
  check("checked once a day by default", (await ev(`document.querySelector('[data-testid=watch-every]').value`)) === "1440");

  // ============================================================ a file: looked at, then downloaded when it changes
  const fileRow = row(await add(`${ORIGIN}/latest/app.bin`, { every: 60, ask: false }));
  await waitFor(async () => (await ev(`document.querySelector('${fileRow}')?.dataset.kind`)) === "file", "the row to say it is a file");
  check("the row shows the link and that it is a file", (await text(`${fileRow} [data-testid=watch-row-url]`))?.includes("/latest/app.bin") && (await text(`${fileRow} [data-testid=watch-row-status]`))?.includes("File"));
  check("the first look downloads nothing", ((await H.invoke("list_downloads", { filter: {} })).ok ?? []).length === 0);
  check("how often, as chosen", (await ev(`document.querySelector('${fileRow} [data-testid=watch-row-every]').value`)) === "60");
  await click(`${fileRow} [data-testid=watch-check]`);
  await waitFor(async () => (await toasts())?.includes("Nothing new"), "the nothing-new notice");
  check("Check now: nothing new", ((await H.invoke("list_downloads", { filter: {} })).ok ?? []).length === 0);

  version = { etag: '"v2"', data: crypto.randomBytes(3 * 1024 * 1024 + 77) };
  await click(`${fileRow} [data-testid=watch-check]`);
  await waitFor(async () => ((await H.invoke("list_downloads", { filter: {} })).ok ?? []).length === 1, "the new version's download");
  const got = await finished((await H.invoke("list_downloads", { filter: {} })).ok[0].id);
  check("the new version downloads byte for byte", fs.readFileSync(path.join(H.root, got.filename)).equals(version.data));
  await waitFor(() => has(`${fileRow} [data-testid=watch-row-found]`), "the found line");
  check("the row counts the new version", (await text(`${fileRow} [data-testid=watch-row-found]`))?.includes("New versions found: 1"));
  check("a notice says it is downloading", (await toasts())?.includes("changed: the new version is downloading"), await toasts());

  // ============================================================ a page: only a new matching link, and it waits
  const pageRow = row(await add(`${ORIGIN}/releases.html`, { filter: "x64" }));
  await waitFor(async () => (await ev(`document.querySelector('${pageRow}')?.dataset.kind`)) === "page", "the row to say it is a page");
  check("the page's links are counted", (await text(`${pageRow} [data-testid=watch-row-status]`))?.includes("2 download links"), await text(`${pageRow} [data-testid=watch-row-status]`));
  check("the links already there wait for nothing", ((await H.invoke("list_pending_downloads")).ok ?? []).length === 0);
  releases = ["app-1.1-x64.zip", "app-1.1-arm64.zip", ...releases];
  await click(`${pageRow} [data-testid=watch-check]`);
  await waitFor(() => has("[data-testid=pending-dialog]"), "the confirmation", 15000);
  check("the confirmation says it is a watched link's new version", (await text("[data-testid=pending-from-watch]"))?.trim() === "A watched link has a new version", await text("[data-testid=pending-from-watch]"));
  const pending = (await H.invoke("list_pending_downloads")).ok ?? [];
  check("only the link the filter keeps waits", pending.length === 1 && pending[0].url.endsWith("/files/app-1.1-x64.zip"), JSON.stringify(pending.map((p) => p.url)));
  await click("[data-testid=pending-start]");
  await waitFor(async () => ((await H.invoke("list_downloads", { filter: {} })).ok ?? []).length === 2, "the second download");
  const list = (await H.invoke("list_downloads", { filter: {} })).ok;
  const fromPage = await finished(Math.max(...list.map((d) => d.id)));
  check("the new file downloads byte for byte", fs.readFileSync(path.join(H.root, fromPage.filename)).equals(FILES) && fromPage.filename === "app-1.1-x64.zip", fromPage.filename);

  // ============================================================ pause, how often, a failing link, stop watching
  await click(`${pageRow} [data-testid=watch-pause]`);
  await waitFor(async () => (await ev(`document.querySelector('${pageRow}').dataset.paused`)) === "true", "the pause");
  check("paused, and said so", (await text(`${pageRow} [data-testid=watch-row-status]`))?.includes("Paused"));
  await choose(`${pageRow} [data-testid=watch-row-every]`, 10080);
  await waitFor(async () => (await watches())[1]?.every === 10080, "how often to be saved");
  check("how often is saved", true);
  const goneRow = row(await add(`${ORIGIN}/gone/driver.exe`));
  await waitFor(() => has(`${goneRow} [data-testid=watch-row-error]`), "the failure to show");
  check("a link that never worked does not claim a first check", !(await text(`${goneRow} [data-testid=watch-row-status]`))?.includes("First check"));
  check("a failing link says why", (await text(`${goneRow} [data-testid=watch-row-error]`))?.includes("Last check failed: the server answered 404"), await text(`${goneRow} [data-testid=watch-row-error]`));
  check("a video is refused", !!(await H.invoke("add_watch", { request: { url: "https://www.youtube.com/watch?v=abcdefghijk" } })).err);

  await ev(`(document.querySelectorAll('[data-testid=toast-dismiss]').forEach((b) => b.click()), true)`);
  await ev(`(document.documentElement.setAttribute('data-theme', 'dark'), true)`);
  await new Promise((r) => setTimeout(r, 1200)); // the colours change with a short transition
  fs.mkdirSync(SHOTS, { recursive: true });
  await H.screenshot(path.join(SHOTS, "watched-dark.png"));
  await ev(`(document.documentElement.removeAttribute('data-theme'), true)`);

  await click(`${goneRow} [data-testid=watch-remove]`);
  await waitFor(async () => (await ev(`document.querySelectorAll('[data-testid=watch-row]').length`)) === 2, "the row to go");
  check("Stop watching removes it", (await watches()).length === 2);

  // ============================================================ every language
  for (const lang of ["fr", "ar", "es", "pt-br", "de", "ru", "tr", "en"]) {
    await click("[data-testid=nav-settings]");
    await H.page(`(() => { const s = document.querySelector('[data-testid=settings-lang]');
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(s, ${JSON.stringify(lang)});
      s.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
    await waitFor(async () => (await ev("document.documentElement.lang")) === lang, `the ${lang} interface`);
    await click("[data-testid=nav-watched]");
    await waitFor(() => has("[data-testid=watched-view]"), "the page");
    const words = (await text("[data-testid=watched-view]")) ?? "";
    check(
      `${lang}: the page is translated`,
      lang === "en" ? words.includes("Watch a link") : !words.includes("Watch a link") && !words.includes("Check now") && !/watch\./.test(words),
      words.slice(0, 80),
    );
    const wide = await ev(`[...document.querySelectorAll('[data-testid=watched-view] button, [data-testid=watched-view] label, [data-testid=watched-view] p, [data-testid=watched-view] select')]
      .filter((e) => e.getClientRects().length)
      .filter((e) => { const r = e.getBoundingClientRect(), c = e.closest('.card').getBoundingClientRect();
        return r.right > c.right + 1 || r.left < c.left - 1 || (e.tagName === 'BUTTON' && e.scrollWidth > e.clientWidth + 1); }).map((e) => (e.innerText ?? e.tagName).slice(0, 40))`);
    check(`${lang}: the page fits`, wide.length === 0, wide.join(" | "));
    const nav = await ev(`(() => { const e = document.querySelector('[data-testid=nav-watched] .side-label'); return e ? e.scrollWidth <= e.clientWidth + 1 : true; })()`);
    check(`${lang}: the sidebar row fits`, nav);
  }
  check("no JavaScript errors", (await ev("window.__errs.length")) === 0, JSON.stringify(await ev("window.__errs")));
  await H.cleanup();

  // ============================================================ the download popup asks, like for the browser
  releases = ["app-1.0-x64.zip"];
  await P.launch();
  const pev = (expr) => P.page(expr).then((r) => r.ok);
  await waitFor(async () => (await pev(`document.querySelector('header')?.innerText ?? ''`))?.includes("VeloxFetch"), "the second copy");
  const labels = async () => (await P.windows()).map((w) => w.label).filter(Boolean);
  const pw = (await P.invoke("add_watch", { request: { url: `${ORIGIN}/releases.html` } })).ok;
  await waitFor(async () => ((await P.invoke("list_watches")).ok ?? [])[0]?.kind === "page", "the second copy's first check", 20000);
  releases = ["app-2.0-x64.zip", ...releases];
  await P.invoke("check_watch", { id: pw.id });
  await waitFor(async () => (await labels()).includes("download-prompt"), "the download popup", 15000);
  check("a watched link's new version opens the download popup", true);
  await P.useWindow("download-prompt");
  await waitFor(() => pev(`!!document.querySelector('[data-testid=pending-from-watch]')`), "the popup's dialog", 10000);
  check("the popup says it is a watched link's new version", (await pev(`document.querySelector('[data-testid=pending-from-watch]').innerText.trim()`)) === "A watched link has a new version");
  await P.page(`(() => { document.querySelector('[data-testid=pending-cancel]').click(); return true; })()`);
  await waitFor(async () => !(await labels()).includes("download-prompt"), "the popup to close", 15000);
  check("Cancel closes the popup", true);
  await P.useWindow("main");
  check("nothing was downloaded", ((await P.invoke("list_downloads", { filter: {} })).ok ?? []).length === 0);
} catch (e) {
  check(`unexpected error: ${e.message}`, false);
} finally {
  server.close();
  await H.cleanup();
  await P.cleanup();
  finish();
}
