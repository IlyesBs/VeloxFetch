// End-to-end test of "Look inside" a ZIP in the real desktop app: from the Add bar's menu, the window lists the files
// of a 30 MB archive after reading only its end; a search narrows the list; two small files are chosen and only they
// are downloaded, into a folder named after the archive, byte for byte; files that cannot be taken alone say why; a
// link that is not a ZIP is told plainly; the Add dialog and a download card's menu lead there too. Every language is
// translated and fits. Writes docs/screenshots/archive-dark.png.
//
//   node tests/e2e/desktop-archive.mjs [path-to-debug-velox-desktop]

import http from "node:http";
import zlib from "node:zlib";
import { check, createHarness, crypto, exe, finish, fs, path, sleep, waitFor } from "./harness.mjs";

const APP = path.resolve(process.argv[2] ?? exe("target/debug/velox-desktop"));
const SHOTS = path.resolve("docs/screenshots");

/** A ZIP of `[name, data, deflate, encrypted]`. */
function zip(files) {
  const parts = [];
  const central = [];
  let offset = 0;
  for (const [name, data, deflate, encrypted] of files) {
    const body = deflate ? zlib.deflateRawSync(data) : data;
    const n = Buffer.from(name);
    const fixed = Buffer.alloc(26);
    fixed.writeUInt16LE(20, 0);
    fixed.writeUInt16LE(0x0800 | (encrypted ? 1 : 0), 2);
    fixed.writeUInt16LE(deflate ? 8 : 0, 4);
    fixed.writeUInt32LE(zlib.crc32(data), 10);
    fixed.writeUInt32LE(body.length, 14);
    fixed.writeUInt32LE(data.length, 18);
    fixed.writeUInt16LE(n.length, 22);
    const local = Buffer.concat([Buffer.from([0x50, 0x4b, 0x03, 0x04]), fixed, n, body]);
    const tail = Buffer.alloc(14);
    tail.writeUInt32LE(offset, 10);
    central.push(Buffer.concat([Buffer.from([0x50, 0x4b, 0x01, 0x02]), Buffer.from([20, 0]), fixed, tail, n]));
    parts.push(local);
    offset += local.length;
  }
  const cd = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(files.length, 8);
  end.writeUInt16LE(files.length, 10);
  end.writeUInt32LE(cd.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, cd, end]);
}

const readme = Buffer.from("Read me first.\n".repeat(3000));
const settings = crypto.randomBytes(40 * 1024);
const files = [
  ["dataset/train-images.bin", crypto.randomBytes(30 * 1024 * 1024), false],
  ["docs/README.txt", readme, true],
  ["config/settings.dat", settings, false],
  ["secret/keys.txt", Buffer.from("hidden"), false, true],
];
for (let i = 0; i < 30; i++) files.push([`photos/holiday-${String(i).padStart(2, "0")}.jpg`, crypto.randomBytes(2000), false]);
const ARCHIVE = zip(files);
const served = { bytes: 0 };
const server = http.createServer((req, res) => {
  const body = req.url.startsWith("/notes") ? Buffer.from("plain text, not an archive. ".repeat(50)) : ARCHIVE;
  const m = /bytes=(\d+)-(\d*)/.exec(req.headers.range ?? "");
  let [start, end, status] = [0, body.length - 1, 200];
  const headers = { "Accept-Ranges": "bytes", ETag: '"zip-1"', "Content-Type": "application/zip" };
  if (m) {
    start = Number(m[1]);
    end = m[2] ? Math.min(Number(m[2]), body.length - 1) : body.length - 1;
    status = 206;
    headers["Content-Range"] = `bytes ${start}-${end}/${body.length}`;
  }
  headers["Content-Length"] = end - start + 1;
  res.writeHead(status, headers);
  if (req.method === "HEAD") return void res.end();
  served.bytes += end - start + 1;
  res.end(body.subarray(start, end + 1));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const base = `http://127.0.0.1:${server.address().port}`;
const LINK = `${base}/files/dataset-2026.zip`;

const h = createHarness({ port: 9443, appPath: APP });
const { page, invoke } = h;
const ev = (expr) => page(expr).then((r) => r.ok);
const text = (sel) => ev(`document.querySelector(${JSON.stringify(sel)})?.innerText ?? null`);
const has = (sel) => ev(`!!document.querySelector(${JSON.stringify(sel)})`);
const click = async (sel) => {
  await waitFor(() => has(sel), `element ${sel}`);
  return page(`(() => { document.querySelector(${JSON.stringify(sel)}).click(); return true; })()`);
};
const typeInto = (sel, value) =>
  page(`(() => { const i = document.querySelector(${JSON.stringify(sel)});
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(i, ${JSON.stringify(value)});
    i.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`);
const tick = (name) => page(`(() => { [...document.querySelectorAll('[data-testid=archive-row] input')].find((i) => i.getAttribute('aria-label') === ${JSON.stringify(name)}).click(); return true; })()`);
const openFromBar = async (link) => {
  await click("[data-testid=nav-downloads]");
  await typeInto("[data-testid=url-input]", link);
  await click("[data-testid=add-more]");
  await click("[data-testid=archive-open]");
  await waitFor(() => has("[data-testid=archive-dialog]"), "the Look inside window");
};
const closeDialog = async () => {
  await page(`(() => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); return true; })()`);
  await waitFor(async () => !(await has("[data-testid=archive-dialog]")), "the window to close");
};
const pickLang = async (lang) => {
  await click("[data-testid=nav-settings]");
  await waitFor(() => has("[data-testid=settings-lang]"), "language drop-down");
  await page(`(() => { const s = document.querySelector('[data-testid=settings-lang]');
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(s, ${JSON.stringify(lang)});
    s.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
  await waitFor(async () => (await ev("document.documentElement.lang")) === lang, `the ${lang} interface`);
};
const overflowing = (sel) =>
  ev(`[...document.querySelectorAll(${JSON.stringify(sel)})].filter((e) => e.offsetParent).filter((e) => {
    const r = e.getBoundingClientRect(), p = document.querySelector('[data-testid=archive-dialog]').getBoundingClientRect();
    return r.right > p.right + 1 || r.left < p.left - 1 || (e.tagName === 'BUTTON' && e.scrollWidth > e.clientWidth + 1); }).map((e) => e.innerText.slice(0, 50))`);

try {
  await h.launch();
  await waitFor(async () => (await text("header"))?.includes("VeloxFetch"), "UI to render");
  await page(`(() => { window.__errs = []; window.addEventListener('error', (e) => window.__errs.push(e.message)); return true; })()`);
  const root = (await invoke("get_storage")).ok.root;

  // ============================================================ the list, from the end of the archive
  served.bytes = 0;
  await openFromBar(LINK);
  await waitFor(() => has("[data-testid=archive-list]"), "the list of files", 15000);
  check("the window lists the files", (await ev(`document.querySelectorAll('[data-testid=archive-row]').length`)) === 34);
  check("it names the archive", (await text("#archive-title"))?.includes("dataset-2026.zip"));
  check("it says how many files and the archive's size", /^Files: 34 · 30(\.\d)? MB in all$/.test((await text("[data-testid=archive-summary]")) ?? ""), await text("[data-testid=archive-summary]"));
  check("only the end of the 30 MB archive was read", served.bytes < 200 * 1024, `${served.bytes} bytes`);
  const locked = await ev(`[...document.querySelectorAll('[data-testid=archive-row]')].find((r) => r.innerText.includes('keys.txt'))`)
    .then(() => ev(`(() => { const r = [...document.querySelectorAll('[data-testid=archive-row]')].find((r) => r.innerText.includes('keys.txt')); return { off: r.querySelector('input').disabled, why: r.querySelector('[data-testid=archive-why]')?.innerText }; })()`));
  check("a password-protected file cannot be chosen, and says why", locked.off && locked.why === "Protected by a password: download the whole archive", JSON.stringify(locked));

  // ============================================================ search, choose, download only those
  await typeInto("[data-testid=archive-search]", "PHOTOS holiday-1");
  await waitFor(async () => (await ev(`document.querySelectorAll('[data-testid=archive-row]').length`)) === 10, "the search");
  check("a search keeps the files with every word", true);
  await click("[data-testid=archive-all]");
  check("Choose all shown picks the ten", /^Chosen: 10 · /.test((await text("[data-testid=archive-chosen]")) ?? ""), await text("[data-testid=archive-chosen]"));
  await click("[data-testid=archive-all]");
  check("and Choose none takes them back", !(await has("[data-testid=archive-chosen]")));
  check("nothing chosen: Download is off", await ev(`document.querySelector('[data-testid=archive-download]').disabled`));
  await typeInto("[data-testid=archive-search]", "");
  await waitFor(async () => (await ev(`document.querySelectorAll('[data-testid=archive-row]').length`)) === 34, "the whole list again");
  await tick("docs/README.txt");
  await tick("config/settings.dat");
  check("the chosen size is said against the whole archive", /^Chosen: 2 · .+ instead of 30(\.\d)? MB$/.test((await text("[data-testid=archive-chosen]")) ?? ""), await text("[data-testid=archive-chosen]"));
  await page(`(document.documentElement.setAttribute('data-theme', 'dark'), true)`);
  await sleep(400);
  await h.screenshot(path.join(SHOTS, "archive-dark.png"));
  await page(`(document.documentElement.removeAttribute('data-theme'), true)`);
  served.bytes = 0;
  await click("[data-testid=archive-download]");
  await waitFor(async () => !(await has("[data-testid=archive-dialog]")), "the window to close after Download");
  await waitFor(() => has("[data-testid=archive-jobs] [data-status=completed]"), "the job to finish", 20000);
  const line = await text("[data-testid=archive-jobs] [data-testid=archive-job-line]");
  check("the job card says it is done", line === "Done · files saved: 2", line);
  check("only the two files' bytes were fetched, not the 30 MB", served.bytes < 200 * 1024, `${served.bytes} bytes`);
  const folder = path.join(root, "dataset-2026");
  check("README.txt is there, unpacked, byte for byte", fs.readFileSync(path.join(folder, "docs", "README.txt")).equals(readme));
  check("settings.dat is there, byte for byte", fs.readFileSync(path.join(folder, "config", "settings.dat")).equals(settings));
  check("what was not chosen was not written", !fs.existsSync(path.join(folder, "dataset")) && !fs.existsSync(path.join(folder, "photos")));
  check("the job can show its folder", await has("[data-testid=archive-jobs] [data-testid=archive-job-show]"));
  await click("[data-testid=archive-jobs] [data-testid=archive-job-remove]");
  await waitFor(async () => !(await has("[data-testid=archive-jobs]")), "the job off the list");
  check("Remove takes the job off the list and keeps the files", fs.existsSync(path.join(folder, "docs", "README.txt")));

  // ============================================================ a link that is not a ZIP
  await openFromBar(`${base}/notes.zip`);
  await waitFor(() => has("[data-testid=archive-error]"), "the refusal", 15000);
  check("a file that is not a ZIP is told plainly", (await text("[data-testid=archive-error]")) === "This is not a ZIP archive", await text("[data-testid=archive-error]"));
  await closeDialog();

  // ============================================================ the Add dialog and a card's menu lead there too
  await typeInto("[data-testid=url-input]", LINK);
  await click("[data-testid=add-more]");
  await page(`(() => { [...document.querySelectorAll('[data-testid=add-more-list] .popover-item')].at(-1).click(); return true; })()`);
  await waitFor(() => has("[data-testid=add-look-inside]"), "Look inside in the Add dialog");
  await click("[data-testid=add-look-inside]");
  await waitFor(() => has("[data-testid=archive-list]"), "the list from the Add dialog", 15000);
  check("the Add dialog offers Look inside for a ZIP link", true);
  await closeDialog();
  const d = (await invoke("create_download", { request: { url: `${LINK}?copy=1`, speedLimit: 64 * 1024 } })).ok;
  await waitFor(async () => (await invoke("get_download", { id: d.id })).ok?.status === "downloading", "the zip download");
  await invoke("pause_download", { id: d.id });
  await click("[data-testid=nav-downloads]");
  await page(`(() => { document.querySelector('[data-testid=download-${d.id}]').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, clientX: 200, clientY: 200 })); return true; })()`);
  await waitFor(() => ev(`[...document.querySelectorAll('[role=menuitem]')].some((e) => e.innerText.includes('Look inside'))`), "Look inside… in the card's menu");
  await page(`(() => { [...document.querySelectorAll('[role=menuitem]')].find((e) => e.innerText.includes('Look inside')).click(); return true; })()`);
  await waitFor(() => has("[data-testid=archive-list]"), "the list from the card", 15000);
  check("a ZIP download's menu offers Look inside", true);

  // ============================================================ the app refuses what a page could forge
  for (const [cmd, args, why] of [
    ["extract_from_archive", { request: { token: 999, entries: [0] } }, "a list it never made"],
    ["extract_from_archive", { request: { token: 1, entries: [0], path: "/etc" } }, "a path"],
    ["peek_archive", { request: { url: "file:///etc/passwd" } }, "a file link"],
  ]) {
    check(`the app refuses ${why}`, !!(await invoke(cmd, args)).err);
  }

  // ============================================================ every language: translated and fits
  for (const lang of ["fr", "ar", "es", "pt-br", "de", "ru", "tr", "en"]) {
    await closeDialog().catch(() => {});
    await pickLang(lang);
    const problems = [];
    for (const [width, height] of [[1360, 860], [640, 480]]) {
      await h.cdp.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      await click("[data-testid=nav-downloads]");
      await typeInto("[data-testid=url-input]", LINK);
      await click("[data-testid=add-more]");
      await click("[data-testid=archive-open]");
      await waitFor(() => has("[data-testid=archive-list]"), "the list", 15000);
      await tick("docs/README.txt");
      problems.push(...(await overflowing("[data-testid=archive-dialog] button, [data-testid=archive-dialog] p, [data-testid=archive-dialog] h2")).map((x) => `${width}: ${x}`));
      if (width === 1360) {
        const words = await text("[data-testid=archive-dialog]");
        check(`${lang}: the window is translated`, lang === "en" ? words.includes("Download the chosen files") : !words.includes("Download the chosen files") && !/arc\./.test(words), words.slice(0, 100));
      }
      await closeDialog();
    }
    await h.cdp.send("Emulation.clearDeviceMetricsOverride");
    check(`${lang}: the window fits at every size`, problems.length === 0, problems.join(" | "));
  }
  check("no JavaScript errors", (await ev("window.__errs.length")) === 0, JSON.stringify(await ev("window.__errs")));
  await invoke("cancel_download", { id: d.id });
} catch (e) {
  check(`unexpected error: ${e.message}`, false);
} finally {
  server.close();
  await h.cleanup();
  finish();
}
