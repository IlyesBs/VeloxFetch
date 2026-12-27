// End-to-end test of shared folders ("Download once for the whole house") with two real copies of the desktop app (two
// computers of one home). The first shares a folder chosen in the folder dialog; a file a browser saved there (with the
// link the browser writes on it) comes to the second computer when it downloads that link, byte for byte, with only a
// little asked of the internet. "Files on my other computers" lists the shared files (never hidden files or links), and
// the chosen ones are copied into the download folder, shown with the archive jobs as from that computer. A folder no
// longer shared is no longer listed. Every language is translated and fits.
// Writes docs/screenshots/home-folders-dark.png and docs/screenshots/home-files-dark.png.
//
//   node tests/e2e/desktop-home-folders.mjs [path-to-debug-velox-desktop]

import { execFileSync } from "node:child_process";
import dgram from "node:dgram";
import http from "node:http";
import os from "node:os";
import { check, createHarness, crypto, exe, finish, fs, path, waitFor } from "./harness.mjs";

const APP = path.resolve(process.argv[2] ?? exe("target/debug/velox-desktop"));
const SHOTS = path.resolve("docs/screenshots");

const DATA = crypto.randomBytes(40 * 1024 * 1024);
const served = { bytes: 0 };
const server = http.createServer((req, res) => {
  const m = /bytes=(\d+)-(\d*)/.exec(req.headers.range ?? "");
  let [start, end, status] = [0, DATA.length - 1, 200];
  const headers = { "Accept-Ranges": "bytes", ETag: '"r-3"', "Content-Type": "application/octet-stream" };
  if (m) {
    start = Number(m[1]);
    end = m[2] ? Math.min(Number(m[2]), DATA.length - 1) : DATA.length - 1;
    status = 206;
    headers["Content-Range"] = `bytes ${start}-${end}/${DATA.length}`;
  }
  headers["Content-Length"] = end - start + 1;
  res.writeHead(status, headers);
  if (req.method === "HEAD") return void res.end();
  served.bytes += end - start + 1;
  res.end(DATA.subarray(start, end + 1));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const LINK = `http://127.0.0.1:${server.address().port}/drivers/gpu-setup.exe`;

// The folder the first computer shares: what a browser downloaded, plus things never to be shared.
const SHARED = fs.mkdtempSync(path.join(os.tmpdir(), "velox-shared-")) + "/Browser downloads";
fs.mkdirSync(path.join(SHARED, "Photos"), { recursive: true });
fs.mkdirSync(path.join(SHARED, ".config"), { recursive: true });
fs.writeFileSync(path.join(SHARED, "gpu-setup.exe"), DATA);
const REPORT = crypto.randomBytes(5 * 1024 * 1024);
const PHOTO = crypto.randomBytes(700 * 1024);
fs.writeFileSync(path.join(SHARED, "report.pdf"), REPORT);
fs.writeFileSync(path.join(SHARED, "Photos", "beach.jpg"), PHOTO);
fs.writeFileSync(path.join(SHARED, ".config", "token.txt"), "secret");
fs.writeFileSync(path.join(SHARED, "movie.mkv.crdownload"), "half");
fs.symlinkSync("/etc/hostname", path.join(SHARED, "hostname"));
// What a Chromium browser writes on the file it downloaded (Linux): the link it came from.
let browserMark = true;
try {
  execFileSync("python3", ["-I", "-c", "import os,sys; os.setxattr(sys.argv[1], 'user.xdg.origin.url', sys.argv[2].encode())", path.join(SHARED, "gpu-setup.exe"), LINK]);
} catch {
  browserMark = false;
}
const PICK = path.join(os.tmpdir(), `velox-pick-${process.pid}.txt`);
fs.writeFileSync(PICK, SHARED);

const freePort = () =>
  new Promise((r) => {
    const s = dgram.createSocket("udp4");
    s.bind(0, "127.0.0.1", () => {
      const p = s.address().port;
      s.close(() => r(p));
    });
  });
const [pa, pb] = [await freePort(), await freePort()];
const A = createHarness({ port: 9451, appPath: APP, env: { VELOX_HOME_PORT: String(pa), VELOX_HOME_PEERS: String(pb), VELOX_TEST_PICK_FILE: PICK } });
const B = createHarness({ port: 9452, appPath: APP, env: { VELOX_HOME_PORT: String(pb), VELOX_HOME_PEERS: String(pa) } });

function helpers(h) {
  const ev = (expr) => h.page(expr).then((r) => r.ok);
  const has = (sel) => ev(`!!document.querySelector(${JSON.stringify(sel)})`);
  const text = (sel) => ev(`document.querySelector(${JSON.stringify(sel)})?.innerText ?? null`);
  const click = async (sel) => {
    await waitFor(() => has(sel), `element ${sel}`);
    return h.page(`(() => { document.querySelector(${JSON.stringify(sel)}).click(); return true; })()`);
  };
  const settings = async () => {
    await click("[data-testid=nav-settings]");
    await waitFor(() => has("#home-network"), "the Home network section");
    await h.page(`(document.querySelector('[data-testid=home-folders]')?.scrollIntoView() ?? document.querySelector('#home-network').scrollIntoView(), true)`);
  };
  return { ev, has, text, click, settings, invoke: h.invoke };
}
const a = helpers(A);
const b = helpers(B);

async function download(x, url) {
  const d = (await x.invoke("create_download", { request: { url } })).ok;
  await waitFor(async () => (await x.invoke("get_download", { id: d.id })).ok?.status === "completed", "the download to finish", 60000);
  return (await x.invoke("get_download", { id: d.id })).ok;
}

async function openFiles() {
  await b.settings();
  await b.click("[data-testid=home-browse]");
  await waitFor(() => b.has("[data-testid=homef-dialog]"), "the Files on my other computers window");
  await waitFor(async () => !(await b.has("[data-testid=homef-loading]")), "the lists", 15000);
}

try {
  await A.launch();
  await B.launch();
  for (const x of [a, b]) {
    await waitFor(async () => (await x.text("header"))?.includes("VeloxFetch"), "UI to render");
    await x.ev(`(() => { window.__errs = []; window.addEventListener('error', (e) => window.__errs.push(e.message)); return true; })()`);
  }

  // ============================================================ one home, the first computer shares a folder
  const code = (await a.invoke("new_home_code")).ok.code;
  await a.invoke("set_home_share", { request: { share: true, computer: "Study PC" } });
  await b.invoke("join_home", { code });
  await b.invoke("set_home_share", { request: { useCopies: true } });
  await a.settings();
  check("no folder is shared at first", (await a.invoke("get_home_share")).ok.folders.length === 0 && !(await a.has("[data-testid=home-folder]")));
  await a.click("[data-testid=home-add-folder]");
  await waitFor(() => a.has("[data-testid=home-folder]"), "the shared folder to show");
  check("the folder chosen in the dialog is shared", (await a.text("[data-testid=home-folder]"))?.trim().endsWith("Browser downloads"), await a.text("[data-testid=home-folder]"));
  check("the same folder twice is refused", !!(await a.invoke("choose_home_folder")).err);

  // ============================================================ a file the browser saved comes from the other computer
  if (browserMark) {
    served.bytes = 0;
    const got = await download(b, LINK);
    check("the browser's file comes byte for byte", fs.readFileSync(path.join(B.root, got.filename)).equals(DATA));
    check("only a little was asked of the internet", served.bytes < 2 * 1024 * 1024, `${served.bytes} bytes of ${DATA.length}`);
    const diag = (await b.invoke("get_download_diagnostics", { id: got.id })).ok.events.map((e) => e.text);
    check("it came from the other computer, and matched the internet's file", diag.some((t) => t.startsWith("Copying the file from Study PC")) && diag.some((t) => /matches the internet's file/.test(t)), diag.join(" | "));
  } else {
    check("this file system keeps no browser marks: the link part is covered by the Rust tests", true);
  }

  // ============================================================ Files on my other computers: listed and copied
  await openFiles();
  check("the other computer is named", (await b.text("[data-testid=homef-computer-name]"))?.trim() === "Study PC", await b.text("[data-testid=homef-computer-name]"));
  const paths = (await b.ev(`[...document.querySelectorAll('[data-testid=homef-row]')].map((r) => r.dataset.path)`)).sort();
  check(
    "the shared files are listed, never hidden files, links or unfinished ones",
    JSON.stringify(paths) === JSON.stringify(["Browser downloads/Photos/beach.jpg", "Browser downloads/gpu-setup.exe", "Browser downloads/report.pdf"]),
    JSON.stringify(paths),
  );
  await b.ev(`(() => { const i = document.querySelector('[data-testid=homef-search]');
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(i, 'beach');
    i.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`);
  await waitFor(async () => (await b.ev(`document.querySelectorAll('[data-testid=homef-row]').length`)) === 1, "the search");
  check("search narrows the list", true);
  await b.click("[data-testid=homef-row] input");
  await b.ev(`(() => { const i = document.querySelector('[data-testid=homef-search]');
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(i, 'report');
    i.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`);
  await waitFor(async () => (await b.ev(`document.querySelector('[data-testid=homef-row]')?.dataset.path`))?.endsWith("report.pdf"), "the second search");
  await b.click("[data-testid=homef-row] input");
  check("two files chosen", (await b.text("[data-testid=homef-chosen]"))?.startsWith("Chosen: 2"), await b.text("[data-testid=homef-chosen]"));
  await b.ev(`(document.documentElement.setAttribute('data-theme', 'dark'), true)`);
  await new Promise((r) => setTimeout(r, 1200));
  fs.mkdirSync(SHOTS, { recursive: true });
  await B.screenshot(path.join(SHOTS, "home-files-dark.png"));
  await b.ev(`(document.documentElement.removeAttribute('data-theme'), true)`);
  await b.click("[data-testid=homef-copy]");
  await waitFor(async () => !(await b.has("[data-testid=homef-dialog]")), "the window to close");
  const job = await waitFor(async () => {
    const jobs = (await b.invoke("list_archive_jobs")).ok ?? [];
    return jobs.find((j) => j.fromComputer === "Study PC" && j.status !== "running");
  }, "the copy to finish", 30000);
  check("the copy finished", job.status === "completed" && job.filesDone === 2, JSON.stringify(job));
  check("copied byte for byte into a folder named after the computer",
    fs.readFileSync(path.join(job.folder, "Browser downloads", "report.pdf")).equals(REPORT) && fs.readFileSync(path.join(job.folder, "Browser downloads", "Photos", "beach.jpg")).equals(PHOTO) && path.basename(job.folder) === "Study PC",
    job.folder);
  await b.click("[data-testid=nav-downloads]");
  await waitFor(() => b.has(`[data-testid=archive-job-${job.id}]`), "the copy in the Downloads list");
  check("the Downloads list shows it as from that computer", (await b.ev(`document.querySelector('[data-testid=archive-job-${job.id}]').dataset.fromComputer`)) === "true" && (await b.text(`[data-testid=archive-job-${job.id}]`))?.includes("From Study PC"));

  // ============================================================ a screenshot, then no longer shared
  await a.settings();
  await a.ev(`(document.documentElement.setAttribute('data-theme', 'dark'), true)`);
  await new Promise((r) => setTimeout(r, 1200));
  await A.screenshot(path.join(SHOTS, "home-folders-dark.png"));
  await a.ev(`(document.documentElement.removeAttribute('data-theme'), true)`);
  await a.click("[data-testid=home-folder-remove]");
  await waitFor(async () => !(await a.has("[data-testid=home-folder]")), "the folder to go");
  check("Stop sharing removes the folder", (await a.invoke("get_home_share")).ok.folders.length === 0);
  await openFiles();
  check("a folder no longer shared is no longer listed", await b.has("[data-testid=homef-none]"));
  await b.click("[data-testid=homef-cancel]");

  // ============================================================ every language
  await a.click("[data-testid=home-add-folder]");
  await waitFor(() => a.has("[data-testid=home-folder]"), "the folder again");
  for (const lang of ["fr", "ar", "es", "pt-br", "de", "ru", "tr", "en"]) {
    await b.click("[data-testid=nav-settings]");
    await B.page(`(() => { const s = document.querySelector('[data-testid=settings-lang]');
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(s, ${JSON.stringify(lang)});
      s.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
    await waitFor(async () => (await b.ev("document.documentElement.lang")) === lang, `the ${lang} interface`);
    await openFiles();
    const words = `${await b.text("#home-network")} ${await b.text("[data-testid=homef-dialog]")}`;
    check(
      `${lang}: shared folders and the window are translated`,
      lang === "en" ? words.includes("Files on my other computers") : !words.includes("Files on my other computers") && !words.includes("Folders I share") && !/homef?\./.test(words),
      words.slice(0, 80),
    );
    const wide = await b.ev(`[...document.querySelectorAll('[data-testid=homef-dialog] button, [data-testid=homef-dialog] p, [data-testid=homef-dialog] label, [data-testid=home-folders] button')]
      .filter((e) => e.getClientRects().length)
      .filter((e) => { const r = e.getBoundingClientRect(), c = e.closest('.card').getBoundingClientRect();
        return r.right > c.right + 1 || r.left < c.left - 1 || (e.tagName === 'BUTTON' && e.scrollWidth > e.clientWidth + 1); }).map((e) => (e.innerText ?? '').slice(0, 40))`);
    check(`${lang}: it fits`, wide.length === 0, wide.join(" | "));
    await b.click("[data-testid=homef-cancel]");
    await waitFor(async () => !(await b.has("[data-testid=homef-dialog]")), "the window to close");
  }
  for (const [n, x] of [["first", a], ["second", b]]) {
    check(`no JavaScript errors (${n})`, (await x.ev("window.__errs.length")) === 0, JSON.stringify(await x.ev("window.__errs")));
  }
} catch (e) {
  check(`unexpected error: ${e.message}`, false);
} finally {
  server.close();
  await A.cleanup();
  await B.cleanup();
  fs.rmSync(path.dirname(SHARED), { recursive: true, force: true });
  fs.rmSync(PICK, { force: true });
  finish();
}
