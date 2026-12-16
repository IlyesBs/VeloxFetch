// End-to-end test of "Download once for the whole house" with two real copies of the desktop app (two computers of one
// home): it is off at first; a home code made on one is entered on the other (typed loosely); "Find my computers" sees
// the one that shares; a file the first one downloaded comes to the second from it, byte for byte, with only a little
// asked of the internet; the card says where the bytes come from; Settings says what was saved; another code gets
// nothing; leaving forgets the code. Every language is translated and fits. Writes docs/screenshots/home-dark.png.
//
//   node tests/e2e/desktop-home.mjs [path-to-debug-velox-desktop]

import dgram from "node:dgram";
import http from "node:http";
import { check, createHarness, crypto, exe, finish, fs, path, waitFor } from "./harness.mjs";

const APP = path.resolve(process.argv[2] ?? exe("target/debug/velox-desktop"));
const SHOTS = path.resolve("docs/screenshots");

const DATA = crypto.randomBytes(120 * 1024 * 1024);
const served = { bytes: 0 };
const server = http.createServer((req, res) => {
  const m = /bytes=(\d+)-(\d*)/.exec(req.headers.range ?? "");
  let [start, end, status] = [0, DATA.length - 1, 200];
  const headers = { "Accept-Ranges": "bytes", ETag: '"build-7"', "Content-Type": "application/octet-stream" };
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
const LINK = `http://127.0.0.1:${server.address().port}/game/patch-7.bin`;

/** A free UDP port for each copy to answer on. */
const freePort = () =>
  new Promise((r) => {
    const s = dgram.createSocket("udp4");
    s.bind(0, "127.0.0.1", () => {
      const p = s.address().port;
      s.close(() => r(p));
    });
  });
const [pa, pb] = [await freePort(), await freePort()];
const A = createHarness({ port: 9445, appPath: APP, env: { VELOX_HOME_PORT: String(pa), VELOX_HOME_PEERS: String(pb) } });
const B = createHarness({ port: 9446, appPath: APP, env: { VELOX_HOME_PORT: String(pb), VELOX_HOME_PEERS: String(pa) } });

function helpers(h) {
  const ev = (expr) => h.page(expr).then((r) => r.ok);
  const has = (sel) => ev(`!!document.querySelector(${JSON.stringify(sel)})`);
  const text = (sel) => ev(`document.querySelector(${JSON.stringify(sel)})?.innerText ?? null`);
  const click = async (sel) => {
    await waitFor(() => has(sel), `element ${sel}`);
    return h.page(`(() => { document.querySelector(${JSON.stringify(sel)}).click(); return true; })()`);
  };
  const typeInto = (sel, value) =>
    h.page(`(() => { const i = document.querySelector(${JSON.stringify(sel)});
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(i, ${JSON.stringify(value)});
      i.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`);
  const settings = async () => {
    await click("[data-testid=nav-settings]");
    await waitFor(() => has("#home-network"), "the Home network section");
    await h.page(`(document.querySelector('#home-network').scrollIntoView(), true)`);
  };
  return { ev, has, text, click, typeInto, settings, invoke: h.invoke };
}
const a = helpers(A);
const b = helpers(B);

async function download(x, url) {
  const d = (await x.invoke("create_download", { request: { url } })).ok;
  await waitFor(async () => (await x.invoke("get_download", { id: d.id })).ok?.status === "completed", "the download to finish", 60000);
  return (await x.invoke("get_download", { id: d.id })).ok;
}

try {
  await A.launch();
  await B.launch();
  for (const x of [a, b]) {
    await waitFor(async () => (await x.text("header"))?.includes("VeloxFetch"), "UI to render");
    await x.ev(`(() => { window.__errs = []; window.addEventListener('error', (e) => window.__errs.push(e.message)); return true; })()`);
  }

  // ============================================================ off at first, then one home code for both
  await a.settings();
  check("off at first: no code, nothing shared", (await a.has("[data-testid=home-no-code]")) && !(await a.has("[data-testid=home-share]")));
  const off = (await a.invoke("get_home_share")).ok;
  check("off at first: neither part is on", !off.share && !off.useCopies && off.code === null, JSON.stringify(off));
  await a.click("[data-testid=home-make]");
  await waitFor(() => a.has("[data-testid=home-code]"), "the home code");
  check("the code is hidden until asked", /^[•-]+$/.test((await a.text("[data-testid=home-code]")) ?? ""), await a.text("[data-testid=home-code]"));
  await a.click("[data-testid=home-show]");
  const code = await a.text("[data-testid=home-code]");
  check("the code shows when asked", /^[0-9A-Z]{4}(-[0-9A-Z]{4}){5}$/.test(code ?? ""), code);
  await a.click("[data-testid=home-share]");
  await waitFor(() => a.has("[data-testid=home-listening]"), "sharing to answer");
  check("sharing says it answers", true);
  await a.typeInto("[data-testid=home-name]", "Study PC");
  await a.ev(`(document.querySelector('[data-testid=home-name]').dispatchEvent(new FocusEvent('focusout', { bubbles: true })), true)`);
  await waitFor(async () => (await a.invoke("get_home_share")).ok.computer === "Study PC", "the name to be saved");

  await b.settings();
  // Typed loosely: small letters and spaces instead of dashes.
  await b.typeInto("[data-testid=home-code-input]", code.toLowerCase().replaceAll("-", " "));
  await b.click("[data-testid=home-join]");
  await waitFor(() => b.has("[data-testid=home-use]"), "the other computer to join");
  check("the other computer joined with the same code", (await b.invoke("get_home_share")).ok.code === code);
  await b.click("[data-testid=home-use]");
  await waitFor(async () => (await b.invoke("get_home_share")).ok.useCopies, "Get files from my other computers first");
  await b.click("[data-testid=home-find]");
  await waitFor(() => b.has("[data-testid=home-found]"), "Find my computers", 10000);
  check("Find my computers sees the one that shares", (await b.text("[data-testid=home-computer]"))?.includes("Study PC"), await b.text("[data-testid=home-computer]"));

  // ============================================================ the file comes from the other computer
  const first = await download(a, LINK);
  check("the first computer downloaded the file from the internet", served.bytes >= DATA.length, `${served.bytes}`);
  served.bytes = 0;
  await b.click("[data-testid=nav-downloads]");
  // Whether the card ever said where the bytes come from (the copy is quick: watched from the start).
  await b.ev(`(() => { window.__from = null; new MutationObserver(() => { const e = document.querySelector('[data-testid=card-from-computer]');
    if (e) window.__from = e.innerText; }).observe(document.body, { subtree: true, childList: true, characterData: true }); return true; })()`);
  const second = await download(b, LINK);
  const copy = fs.readFileSync(path.join(B.root, second.filename));
  check("the copy is the file, byte for byte", copy.equals(DATA));
  check("only a little was asked of the internet", served.bytes < 2 * 1024 * 1024, `${served.bytes} bytes of ${DATA.length}`);
  const from = await b.ev("window.__from");
  check("the card said where the bytes came from", from?.trim() === "From Study PC", JSON.stringify(from));
  const diag = (await b.invoke("get_download_diagnostics", { id: second.id })).ok.events.map((e) => e.text);
  check("its diagnostics say it came from the other computer", diag.some((t) => t.startsWith("Copying the file from Study PC")), diag.join(" | "));
  check("and that it matched the internet's file", diag.some((t) => /matches the internet's file at \d+ places/.test(t)), diag.join(" | "));
  await b.settings();
  await waitFor(() => b.has("[data-testid=home-saved]"), "what was saved");
  check("Settings says what was saved", /^Saved from the internet so far: 12\d(\.\d)? MB$/.test((await b.text("[data-testid=home-saved]")) ?? ""), await b.text("[data-testid=home-saved]"));
  check("the first computer's file is untouched", fs.readFileSync(path.join(A.root, first.filename)).equals(DATA));

  await b.ev(`(document.documentElement.setAttribute('data-theme', 'dark'), true)`);
  await b.ev(`(document.querySelector('#home-network').scrollIntoView(), true)`);
  fs.mkdirSync(SHOTS, { recursive: true });
  await B.screenshot(path.join(SHOTS, "home-dark.png"));
  await b.ev(`(document.documentElement.removeAttribute('data-theme'), true)`);

  // ============================================================ another code gets nothing
  await b.click("[data-testid=home-new-code]");
  await waitFor(async () => (await b.invoke("get_home_share")).ok.code !== code, "a new code");
  await b.click("[data-testid=home-find]");
  await waitFor(() => b.has("[data-testid=home-none]"), "nobody to answer", 10000);
  check("with another code nobody answers", true);
  served.bytes = 0;
  await download(b, `${LINK}?again=1`);
  check("with another code the file comes from the internet", served.bytes >= DATA.length, `${served.bytes}`);

  // ============================================================ refusals, leaving
  check("a wrong code is refused", !!(await b.invoke("join_home", { code: "1234" })).err);
  check("a name too long is refused", !!(await b.invoke("set_home_share", { request: { computer: "x".repeat(41) } })).err);
  await b.click("[data-testid=home-leave]");
  await waitFor(() => b.has("[data-testid=home-no-code]"), "the code to be forgotten");
  const left = (await b.invoke("get_home_share")).ok;
  check("leaving forgets the code and turns both off", left.code === null && !left.share && !left.useCopies, JSON.stringify(left));
  check("nothing can be turned on without a code", !!(await b.invoke("set_home_share", { request: { useCopies: true } })).err);

  // ============================================================ every language
  for (const lang of ["fr", "ar", "es", "pt-br", "de", "ru", "tr", "en"]) {
    await a.click("[data-testid=nav-settings]");
    await A.page(`(() => { const s = document.querySelector('[data-testid=settings-lang]');
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(s, ${JSON.stringify(lang)});
      s.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
    await waitFor(async () => (await a.ev("document.documentElement.lang")) === lang, `the ${lang} interface`);
    await a.ev(`(document.querySelector('#home-network').scrollIntoView(), true)`);
    const words = (await a.text("#home-network")) ?? "";
    check(
      `${lang}: the section is translated`,
      lang === "en" ? words.includes("Download once for the whole house") : !words.includes("Download once for the whole house") && !/home\./.test(words),
      words.slice(0, 80),
    );
    const wide = await a.ev(`[...document.querySelectorAll('#home-network button, #home-network label, #home-network p')].filter((e) => e.offsetParent)
      .filter((e) => { const r = e.getBoundingClientRect(), p = document.querySelector('#home-network').getBoundingClientRect();
        return r.right > p.right + 1 || r.left < p.left - 1 || (e.tagName === 'BUTTON' && e.scrollWidth > e.clientWidth + 1); }).map((e) => e.innerText.slice(0, 40))`);
    check(`${lang}: the section fits`, wide.length === 0, wide.join(" | "));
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
  finish();
}
