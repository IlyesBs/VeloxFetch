// End-to-end test of "Send links from your phone" with the real desktop app: off at first (nothing listens); turned on,
// Settings shows the page's address and its QR code; the "phone" (plain HTTP, as a phone's browser) opens the page and
// sends a link; it waits in the app's confirmation, marked as sent from the phone; once started, the file downloads
// byte for byte and the phone's page says it is done. Links can start at once instead (a notice says so); a new
// address makes the old one stop working; turned off, nothing listens. Every language is translated and fits.
// Writes docs/screenshots/phone-dark.png.
//
//   node tests/e2e/desktop-phone.mjs [path-to-debug-velox-desktop]

import http from "node:http";
import net from "node:net";
import { check, createHarness, crypto, exe, finish, fs, path, waitFor } from "./harness.mjs";

const APP = path.resolve(process.argv[2] ?? exe("target/debug/velox-desktop"));
const SHOTS = path.resolve("docs/screenshots");

const DATA = crypto.randomBytes(6 * 1024 * 1024);
const server = http.createServer((req, res) => {
  const m = /bytes=(\d+)-(\d*)/.exec(req.headers.range ?? "");
  let [start, end, status] = [0, DATA.length - 1, 200];
  const headers = { "Accept-Ranges": "bytes", "Content-Type": "application/octet-stream" };
  if (m) {
    start = Number(m[1]);
    end = m[2] ? Math.min(Number(m[2]), DATA.length - 1) : DATA.length - 1;
    status = 206;
    headers["Content-Range"] = `bytes ${start}-${end}/${DATA.length}`;
  }
  headers["Content-Length"] = end - start + 1;
  res.writeHead(status, headers);
  if (req.method === "HEAD") return void res.end();
  res.end(DATA.subarray(start, end + 1));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const ORIGIN = `http://127.0.0.1:${server.address().port}`;

const H = createHarness({ port: 9447, appPath: APP, env: { VELOX_PHONE_PORT: "0", VELOX_PHONE_HOSTS: "127.0.0.1" } });
// A second copy that asks in the real download popup ("": not the main window, as the other tests do).
const P = createHarness({ port: 9448, appPath: APP, env: { VELOX_PHONE_PORT: "0", VELOX_PHONE_HOSTS: "127.0.0.1", VELOX_PENDING_IN_MAIN: "" } });
const ev = (expr) => H.page(expr).then((r) => r.ok);
const has = (sel) => ev(`!!document.querySelector(${JSON.stringify(sel)})`);
const text = (sel) => ev(`document.querySelector(${JSON.stringify(sel)})?.innerText ?? null`);
const click = async (sel) => {
  await waitFor(() => has(sel), `element ${sel}`);
  return H.page(`(() => { document.querySelector(${JSON.stringify(sel)}).click(); return true; })()`);
};
const settings = async () => {
  await click("[data-testid=nav-settings]");
  await waitFor(() => has("#phone-link"), "the phone section");
  await ev(`(document.querySelector('#phone-link').scrollIntoView(), true)`);
};

/** The phone: one request, as its browser sends it. */
function phone(url, { method = "GET", links, language = "en-US" } = {}) {
  return new Promise((resolve, reject) => {
    const u = new URL(url);
    const body = links === undefined ? "" : new URLSearchParams({ links }).toString();
    const headers = { "Accept-Language": language };
    if (method === "POST") Object.assign(headers, { Origin: u.origin, "Content-Type": "application/x-www-form-urlencoded", "Content-Length": Buffer.byteLength(body) });
    const req = http.request(u, { method, headers }, (res) => {
      let s = "";
      res.on("data", (c) => (s += c));
      res.on("end", () => resolve({ status: res.statusCode, headers: res.headers, body: s }));
    });
    req.on("error", reject);
    req.end(body);
  });
}

const listens = (port) =>
  new Promise((r) => {
    const s = net.connect(port, "127.0.0.1");
    s.on("connect", () => (s.destroy(), r(true)));
    s.on("error", () => r(false));
  });

async function finished(id) {
  await waitFor(async () => (await H.invoke("get_download", { id })).ok?.status === "completed", "the download to finish", 60000);
  return (await H.invoke("get_download", { id })).ok;
}

try {
  await H.launch();
  await waitFor(async () => (await text("header"))?.includes("VeloxFetch"), "UI to render");
  await ev(`(() => { window.__errs = []; window.addEventListener('error', (e) => window.__errs.push(e.message)); return true; })()`);

  // ============================================================ off at first
  await settings();
  const off = (await H.invoke("get_phone_link")).ok;
  check("off at first, asking by default", !off.on && !off.listening && off.ask && off.addresses.length === 0, JSON.stringify(off));
  check("no code shown while off", !(await has("[data-testid=phone-qr]")) && !(await has("[data-testid=phone-ask]")));

  // ============================================================ on: the address and its code
  await click("[data-testid=phone-on]");
  await waitFor(() => has("[data-testid=phone-ready]"), "the page's address");
  const url = (await text("[data-testid=phone-url]"))?.trim();
  check("the address is this computer's, with its secret", /^http:\/\/127\.0\.0\.1:\d+\/p\/[0-9a-f]{32}$/.test(url ?? ""), url);
  const port = Number(new URL(url).port);
  check("the page listens now", await listens(port));
  const qr = await ev(`(() => { const s = document.querySelector('[data-testid=phone-qr]'); const p = s.querySelector('path');
    return { box: s.getAttribute('viewBox'), cells: (p.getAttribute('d').match(/M/g) || []).length }; })()`);
  check("a QR code is drawn", /^0 0 \d+ \d+$/.test(qr.box) && qr.cells > 200, JSON.stringify(qr));
  check("asking first is on", await ev(`document.querySelector('[data-testid=phone-ask]').checked`));

  // ============================================================ the phone sends a link: it waits here
  const page = await phone(url);
  check("the phone opens the page", page.status === 200 && page.body.includes('<form method="post"'), `${page.status}`);
  check("the page runs nothing and loads nothing", !page.body.includes("<script") && page.headers["content-security-policy"]?.startsWith("default-src 'none'"));
  check("the secret never leaves in a Referer", page.headers["referrer-policy"] === "no-referrer");
  const sent = await phone(url, { method: "POST", links: `Have a look ${ORIGIN}/phone/report.bin` });
  check("the phone is told it was sent", sent.status === 303 && sent.headers.location?.endsWith("?sent=1"), `${sent.status} ${sent.headers.location}`);
  await waitFor(() => has("[data-testid=pending-dialog]"), "the confirmation", 15000);
  check("the confirmation says it came from the phone", (await text("[data-testid=pending-from-phone]"))?.trim() === "Sent from your phone", await text("[data-testid=pending-from-phone]"));
  const after = await phone(`${url}?sent=1`);
  check("the phone sees it waiting", after.body.includes("Sent: 1") && after.body.includes("Waiting for you on the computer"));
  await click("[data-testid=pending-start]");
  await waitFor(async () => (await H.invoke("list_downloads", { filter: {} })).ok?.length === 1, "the download");
  const first = await finished((await H.invoke("list_downloads", { filter: {} })).ok[0].id);
  check("the file downloads byte for byte", fs.readFileSync(path.join(H.root, first.filename)).equals(DATA));
  await waitFor(async () => (await phone(url)).body.includes("Done"), "the phone to see it done");
  check("the phone sees it done", true);

  // ============================================================ links that start at once
  await settings();
  await click("[data-testid=phone-ask]");
  await waitFor(async () => !(await H.invoke("get_phone_link")).ok.ask, "links to start at once");
  await phone(url, { method: "POST", links: `${ORIGIN}/phone/second.bin` });
  await waitFor(async () => (await ev(`[...document.querySelectorAll('[role=status]')].some((e) => e.innerText.includes('Links from your phone started: 1'))`)), "the notice", 15000);
  check("a notice says a link from the phone started", true);
  await waitFor(async () => (await H.invoke("list_downloads", { filter: {} })).ok?.length === 2, "the second download");
  const second = await finished((await H.invoke("list_downloads", { filter: {} })).ok.find((d) => d.id !== first.id).id);
  check("it downloads without asking", fs.readFileSync(path.join(H.root, second.filename)).equals(DATA));
  check("nothing waits for confirmation", ((await H.invoke("list_pending_downloads")).ok ?? []).length === 0);

  // ============================================================ the phone's language, refusals
  const ar = await phone(url, { language: "ar-SA,ar;q=0.9" });
  check("the page speaks the phone's language", ar.body.includes('dir="rtl"') && ar.body.includes("أُرسلت من هاتفك"));
  const none = await phone(url, { method: "POST", links: "no link in here" });
  check("text without a link is refused", none.headers.location?.endsWith("?error=none"), none.headers.location);
  check("a wrong secret gets nothing", (await phone(url.replace(/[0-9a-f]{4}$/, "0000"))).status === 404);

  // ============================================================ a new address
  await settings();
  await ev(`(document.documentElement.setAttribute('data-theme', 'dark'), true)`);
  await ev(`(document.querySelector('#phone-link').scrollIntoView(), true)`);
  fs.mkdirSync(SHOTS, { recursive: true });
  await H.screenshot(path.join(SHOTS, "phone-dark.png"));
  await ev(`(document.documentElement.removeAttribute('data-theme'), true)`);
  await click("[data-testid=phone-new]");
  await waitFor(async () => (await text("[data-testid=phone-url]"))?.trim() !== url, "a new address");
  const url2 = (await text("[data-testid=phone-url]")).trim();
  check("the old address stops working", (await phone(url.replace(/:\d+\//, `:${new URL(url2).port}/`))).status === 404);
  check("the new one works", (await phone(url2)).status === 200);

  // ============================================================ every language
  for (const lang of ["fr", "ar", "es", "pt-br", "de", "ru", "tr", "en"]) {
    await click("[data-testid=nav-settings]");
    await H.page(`(() => { const s = document.querySelector('[data-testid=settings-lang]');
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(s, ${JSON.stringify(lang)});
      s.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
    await waitFor(async () => (await ev("document.documentElement.lang")) === lang, `the ${lang} interface`);
    await ev(`(document.querySelector('#phone-link').scrollIntoView(), true)`);
    const words = (await text("#phone-link")) ?? "";
    check(
      `${lang}: the section is translated`,
      lang === "en" ? words.includes("Send links from your phone") : !words.includes("Send links from your phone") && !/phone\./.test(words),
      words.slice(0, 80),
    );
    const wide = await ev(`[...document.querySelectorAll('#phone-link button, #phone-link label, #phone-link p, #phone-link code, #phone-link svg')].filter((e) => e.getClientRects().length)
      .filter((e) => { const r = e.getBoundingClientRect(), p = document.querySelector('#phone-link').getBoundingClientRect();
        return r.right > p.right + 1 || r.left < p.left - 1 || (e.tagName === 'BUTTON' && e.scrollWidth > e.clientWidth + 1); }).map((e) => (e.innerText ?? e.tagName).slice(0, 40))`);
    check(`${lang}: the section fits`, wide.length === 0, wide.join(" | "));
  }

  // ============================================================ off: nothing listens
  await settings();
  await click("[data-testid=phone-on]");
  await waitFor(async () => !(await H.invoke("get_phone_link")).ok.listening, "the page to close");
  const port2 = Number(new URL(url2).port);
  await waitFor(async () => !(await listens(port2)), "nothing to listen");
  check("turned off, nothing listens", !(await has("[data-testid=phone-qr]")));
  check("no JavaScript errors", (await ev("window.__errs.length")) === 0, JSON.stringify(await ev("window.__errs")));
  await H.cleanup();

  // ============================================================ the download popup asks, like for the browser
  await P.launch();
  const pev = (expr) => P.page(expr).then((r) => r.ok);
  await waitFor(async () => (await pev(`document.querySelector('header')?.innerText ?? ''`))?.includes("VeloxFetch"), "the second copy");
  const labels = async () => (await P.windows()).map((w) => w.label).filter(Boolean);
  const pon = (await P.invoke("set_phone_link", { request: { on: true } })).ok;
  const purl = pon.addresses[0].url;
  await phone(purl, { method: "POST", links: `${ORIGIN}/phone/popup.bin` });
  await waitFor(async () => (await labels()).includes("download-prompt"), "the download popup", 15000);
  check("a link from the phone opens the download popup", true);
  await P.useWindow("download-prompt");
  await waitFor(() => pev(`!!document.querySelector('[data-testid=pending-from-phone]')`), "the popup's dialog", 10000);
  check("the popup says it came from the phone", (await pev(`document.querySelector('[data-testid=pending-from-phone]').innerText.trim()`)) === "Sent from your phone");
  await P.page(`(() => { document.querySelector('[data-testid=pending-cancel]').click(); return true; })()`);
  await waitFor(async () => !(await labels()).includes("download-prompt"), "the popup to close", 15000);
  check("Cancel closes the popup", true);
  await P.useWindow("main");
  check("the phone sees it was not downloaded", (await phone(purl)).body.includes("Not downloaded"));
  check("nothing was downloaded", ((await P.invoke("list_downloads", { filter: {} })).ok ?? []).length === 0);
} catch (e) {
  check(`unexpected error: ${e.message}`, false);
} finally {
  server.close();
  await H.cleanup();
  await P.cleanup();
  finish();
}
