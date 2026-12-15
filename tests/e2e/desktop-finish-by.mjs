// End-to-end test of "Finish by" in the real desktop app: a download given a time from its details page is held to
// the speed it needs (the rest of the line stays free) and its card says so; a time typed by hand is checked; taking
// the time away lets it go at full speed at once; a download whose own limit is too low for its time says so, and the
// app never changes that limit. Every language is translated and fits at every window size.
// Writes docs/screenshots/finish-by-dark.png.
//
//   node tests/e2e/desktop-finish-by.mjs [path-to-debug-velox-desktop]

import { check, createHarness, exe, finish, path, sleep, startFileServer, waitFor } from "./harness.mjs";

const APP = path.resolve(process.argv[2] ?? exe("target/debug/velox-desktop"));
const SHOTS = path.resolve("docs/screenshots");
const srv = await startFileServer(48 * 1024 * 1024);
const FLOOR = 128 * 1024; // the slowest pace (finish_by.rs)

const h = createHarness({ port: 9441, appPath: APP });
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
const get = async (id) => (await invoke("get_download", { id })).ok;
const until = async (id, status, ms = 30000) => waitFor(async () => (await get(id))?.status === status, `download ${id} ${status}`, ms);
const pad = (n) => String(n).padStart(2, "0");
const localInput = (ms) => {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
};
/** Bytes per second it really gets over `secs`. */
const measured = async (id, secs) => {
  const a = (await get(id)).downloaded;
  await sleep(secs * 1000);
  return ((await get(id)).downloaded - a) / secs;
};
const openDetails = async (id) => {
  await click("[data-testid=nav-downloads]");
  await click(`[data-testid=download-${id}]`);
  await waitFor(() => has("[data-testid=finish-by]"), "the Finish by control");
};
const pickLang = async (lang) => {
  await click("[data-testid=nav-settings]");
  await waitFor(() => has("[data-testid=settings-lang]"), "language drop-down");
  await page(`(() => { const s = document.querySelector('[data-testid=settings-lang]');
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(s, ${JSON.stringify(lang)});
    s.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
  await waitFor(async () => (await ev("document.documentElement.lang")) === lang, `the ${lang} interface`);
};
/** Elements under `sel` whose text is cut or that stick out of their box. */
const overflowing = (sel) =>
  ev(`[...document.querySelectorAll(${JSON.stringify(sel)})].filter((e) => e.offsetParent).filter((e) => {
    const r = e.getBoundingClientRect(), p = e.closest('section, article, .card')?.getBoundingClientRect() ?? r;
    return e.scrollWidth > e.clientWidth + 1 || r.right > p.right + 1 || r.left < p.left - 1; }).map((e) => e.innerText.slice(0, 60))`);

try {
  await h.launch();
  await waitFor(async () => (await text("header"))?.includes("VeloxFetch"), "UI to render");
  await page(`(() => { window.__errs = []; window.addEventListener('error', (e) => window.__errs.push(e.message)); return true; })()`);
  srv.rateBps = 4 * 1024 * 1024; // a 4 MB/s line: the 48 MB file takes a while

  // ============================================================ nothing changes without a time
  const d = (await invoke("create_download", { request: { url: `${srv.base}/movie.mkv` } })).ok;
  await until(d.id, "downloading");
  check("a new download has no time", (await get(d.id)).finishBy === null);
  await click("[data-testid=nav-downloads]");
  check("and its card has no badge", !(await has(`[data-testid=download-${d.id}] [data-testid=finish-by-badge]`)));

  // ============================================================ the menu leads to it
  await page(`(() => { const c = document.querySelector('[data-testid=download-${d.id}]');
    c.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, clientX: 200, clientY: 200 })); return true; })()`);
  await waitFor(() => ev(`[...document.querySelectorAll('[role=menuitem]')].some((e) => e.innerText.includes('Finish by'))`), "Finish by… in the menu");
  await page(`(() => { [...document.querySelectorAll('[role=menuitem]')].find((e) => e.innerText.includes('Finish by')).click(); return true; })()`);
  await waitFor(() => has("[data-testid=finish-by]"), "the details page from the menu");
  check("the card's menu has \"Finish by…\" and opens the details page", true);
  check("before a time is set, it says what it does", (await text("[data-testid=finish-by]"))?.includes("leaves the rest of your connection free"));

  // ============================================================ a ready-made time: held to the pace
  await click("[data-testid=finish-by-in3h]");
  await waitFor(async () => (await get(d.id))?.finishBy?.paceBps === FLOOR, "the pace", 10000);
  const f = (await get(d.id)).finishBy;
  check("\"In 3 hours\": the time is three hours away", Math.abs(f.at * 1000 - (Date.now() + 3 * 3600_000)) < 120_000, JSON.stringify(f));
  check("plenty of time: on track, held to the slowest pace", f.state === "onTrack" && f.paceBps === FLOOR && f.needBps < FLOOR, JSON.stringify(f));
  await sleep(1500);
  const paced = await measured(d.id, 4);
  check("it really gets about that speed, not the whole line", paced < FLOOR * 1.4 && paced > FLOOR * 0.4, `${Math.round(paced)} B/s`);
  check("the user's own limit stays empty", (await get(d.id)).speedLimit === null);
  await waitFor(() => has("[data-testid=finish-by-line]"), "the status line");
  check("details: \"On track: 128 KB/s is enough…\"", /^On track: 128(\.0)? KB\/s is enough, the rest of your connection stays free$/.test((await text("[data-testid=finish-by-line]")) ?? ""), await text("[data-testid=finish-by-line]"));
  check("details: the time is shown", /\d\d:\d\d/.test((await text("[data-testid=finish-by-at]")) ?? ""));
  await click("[data-testid=nav-downloads]");
  await waitFor(() => has(`[data-testid=download-${d.id}] [data-testid=finish-by-badge][data-state=onTrack]`), "the badge on the card");
  const badge = `[data-testid=download-${d.id}] [data-testid=finish-by-badge]`;
  check("the card says \"By hh:mm · on track\" in green", /^By (\S+ )?\d\d:\d\d · on track$/.test((await text(badge))?.trim()) && (await ev(`document.querySelector(${JSON.stringify(badge)}).className.includes('text-ok')`)), await text(badge));
  await page(`(document.documentElement.setAttribute('data-theme', 'dark'), true)`);
  await openDetails(d.id);
  await page(`document.querySelector('[data-testid=finish-by]').scrollIntoView({ block: 'center' }), true`);
  await sleep(400);
  await h.screenshot(path.join(SHOTS, "finish-by-dark.png"));
  await page(`(document.documentElement.removeAttribute('data-theme'), true)`);

  // ============================================================ a time typed by hand is checked
  await typeInto("[data-testid=finish-by-input]", localInput(Date.now() - 3600_000));
  await click("[data-testid=finish-by-set]");
  await waitFor(() => has("[data-testid=finish-by-bad]"), "the refusal");
  check("a time in the past is refused on the spot", (await text("[data-testid=finish-by-bad]")) === "Pick a time at least a minute from now");
  const was = (await get(d.id)).finishBy.at;
  check("and changes nothing", was === f.at);
  const later = Date.now() + 2 * 3600_000;
  await typeInto("[data-testid=finish-by-input]", localInput(later));
  check("typing again clears the refusal", !(await has("[data-testid=finish-by-bad]")));
  await click("[data-testid=finish-by-set]");
  await waitFor(async () => (await get(d.id)).finishBy.at !== was, "the typed time");
  check("a typed time is kept to the minute", Math.abs((await get(d.id)).finishBy.at * 1000 - later) < 60_000);
  for (const [bad, why] of [
    [{ id: d.id, at: Math.floor(Date.now() / 1000) + 10 }, "too soon"],
    [{ id: d.id, at: Math.floor(Date.now() / 1000) + 40 * 86400 }, "too far"],
    [{ id: d.id, at: 1, extra: true }, "an unknown field"],
    [{ id: 999999, at: Math.floor(Date.now() / 1000) + 3600 }, "an unknown download"],
  ]) {
    check(`the app refuses ${why}`, !!(await invoke("set_finish_by", { request: bad })).err);
  }

  // ============================================================ taken away: full speed at once
  await click("[data-testid=finish-by-clear]");
  await waitFor(async () => (await get(d.id)).finishBy === null, "the time taken away");
  check("cleared: the details page goes back to the explanation", (await waitFor(async () => !(await has("[data-testid=finish-by-line]")), "the line gone", 5000).then(() => true)));
  await sleep(1000);
  const free = await measured(d.id, 2);
  check("cleared: it takes the whole line again", free > FLOOR * 8, `${Math.round(free)} B/s`);

  // ============================================================ the user's own limit is too low for the time
  const slow = (await invoke("create_download", { request: { url: `${srv.base}/backup.iso`, speedLimit: 64 * 1024 } })).ok;
  await until(slow.id, "downloading");
  const r = await invoke("set_finish_by", { request: { id: slow.id, at: Math.floor(Date.now() / 1000) + 180 } });
  check("a time is set through the app's own command", r.ok?.finishBy?.at > 0, JSON.stringify(r.err));
  await waitFor(async () => (await get(slow.id))?.finishBy?.state === "behind", "behind", 15000);
  const s = await get(slow.id);
  check("too slow for its time: behind, nothing held back by the app", s.finishBy.paceBps === null && s.finishBy.needBps > 64 * 1024, JSON.stringify(s.finishBy));
  check("the user's limit is left as they set it", s.speedLimit === 64 * 1024);
  await openDetails(slow.id);
  await waitFor(() => has("[data-testid=finish-by-line]"), "the status line");
  check("details: it says the download's own limit is what holds it back", /^Behind: it needs .+, but this download's speed limit is 64(\.0)? KB\/s$/.test((await text("[data-testid=finish-by-line]")) ?? ""), await text("[data-testid=finish-by-line]"));
  await click("[data-testid=nav-downloads]");
  const slowBadge = `[data-testid=download-${slow.id}] [data-testid=finish-by-badge]`;
  await waitFor(() => has(`${slowBadge}[data-state=behind]`), "the behind badge");
  check("the card says \"behind\" in amber", (await text(slowBadge))?.includes("behind") && (await ev(`document.querySelector(${JSON.stringify(slowBadge)}).className.includes('text-warn')`)));

  // ============================================================ paused: the time still counts
  await invoke("pause_download", { id: slow.id });
  await waitFor(async () => (await get(slow.id))?.finishBy?.state === "waiting", "waiting");
  await openDetails(slow.id);
  await waitFor(() => has("[data-testid=finish-by-line]"), "the status line");
  check("paused: \"Not running: from now on it needs …\"", (await text("[data-testid=finish-by-line]"))?.startsWith("Not running: from now on it needs"), await text("[data-testid=finish-by-line]"));

  // ============================================================ every language: translated and fits
  srv.rateBps = 64 * 1024; // the first one keeps running, slowly, through the language checks
  await invoke("set_finish_by", { request: { id: d.id, at: Math.floor(Date.now() / 1000) + 3 * 3600 } });
  for (const lang of ["fr", "ar", "es", "pt-br", "de", "ru", "tr", "en"]) {
    await pickLang(lang);
    const problems = [];
    for (const [width, height] of [[1360, 860], [900, 640], [640, 480]]) {
      await h.cdp.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      await click("[data-testid=nav-downloads]");
      await waitFor(() => has(`[data-testid=download-${d.id}] [data-testid=finish-by-badge]`), "the badge");
      problems.push(...(await overflowing("[data-testid=finish-by-badge]")).map((x) => `${width} card: ${x}`));
      await openDetails(slow.id);
      await waitFor(() => has("[data-testid=finish-by-line]"), "the status line");
      problems.push(...(await overflowing("[data-testid=finish-by] button, [data-testid=finish-by] p, [data-testid=finish-by] input")).map((x) => `${width} details: ${x}`));
    }
    await h.cdp.send("Emulation.clearDeviceMetricsOverride");
    const words = await text("[data-testid=finish-by]");
    check(`${lang}: Finish by fits on the card and the details page at every window size`, problems.length === 0, problems.join(" | "));
    check(`${lang}: it is translated`, lang === "en" ? words.includes("Not running") : !words.includes("Not running") && !words.includes("In 3 hours") && !/fb\./.test(words), words.slice(0, 120));
  }
  check("no JavaScript errors", (await ev("window.__errs.length")) === 0, JSON.stringify(await ev("window.__errs")));
  for (const id of [d.id, slow.id]) await invoke("cancel_download", { id });
} catch (e) {
  check(`unexpected error: ${e.message}`, false);
} finally {
  srv.close();
  await h.cleanup();
  finish();
}
