// End-to-end test of finding a setting (the search box in Settings) and of the help page, in the real desktop app.
// Writes screenshots to docs/screenshots.
//
//   node tests/e2e/desktop-settings-help.mjs [path-to-debug-velox-desktop.exe]

import { check, createHarness, exe, finish, path, sleep, waitFor } from "./harness.mjs";

const APP = path.resolve(process.argv[2] ?? exe("target/debug/velox-desktop"));
const SHOTS = path.resolve("docs/screenshots");
const h = createHarness({ port: 9411, appPath: APP, env: { VELOX_ORGANIZE: "1" } });
const { page } = h;

const ev = (expr) => page(expr).then((r) => r.ok);
const has = (sel) => ev(`!!document.querySelector(${JSON.stringify(sel)})`);
const text = (sel) => ev(`document.querySelector(${JSON.stringify(sel)})?.innerText ?? null`);
const click = async (sel) => {
  await waitFor(() => has(sel), `element ${sel}`);
  await page(`(() => { document.querySelector(${JSON.stringify(sel)}).click(); return true; })()`);
};
const fill = (sel, v) =>
  page(`(() => { const el = document.querySelector(${JSON.stringify(sel)});
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, ${JSON.stringify(v)});
    el.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`);
const key = (k, mods = {}, on = "document.body") =>
  page(`(() => { ${on}.dispatchEvent(new KeyboardEvent('keydown', { key: ${JSON.stringify(k)}, ctrlKey: ${!!mods.ctrl}, bubbles: true })); return true; })()`);
/** The titles of the settings cards that show. */
const cards = () => ev(`[...document.querySelectorAll('[data-section] section.card')].filter((c) => c.offsetParent).map((c) => c.querySelector('h2').innerText)`);
const sections = () => ev(`[...document.querySelectorAll('[data-testid=settings-nav] .nav-link')].map((b) => b.innerText.trim())`);
const search = async (q) => (await fill("[data-testid=settings-search]", q), await sleep(250));
const lang = async (l) => {
  await page(`(() => { const s = document.querySelector('[data-testid=settings-lang]'); Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(s, ${JSON.stringify(l)}); s.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
  await waitFor(async () => (await ev("document.documentElement.lang")) === l, `language ${l}`);
};

/** Has the window itself moved, or could it? (2.1.0: a label outside the scrolling area made the page 4900 px tall, and going
 * to a section scrolled the title bar out of the window.) Only the areas inside may scroll. */
const moved = () =>
  ev(`(() => { const d = document.scrollingElement, r = document.getElementById('root'), b = document.querySelector('[data-testid=titlebar]').getBoundingClientRect(), s = document.querySelector('[data-testid=main]').getBoundingClientRect();
    const out = []; if (d.scrollTop || document.body.scrollTop || r.scrollTop) out.push('scrolled'); if (d.scrollHeight > innerHeight + 1) out.push('page ' + d.scrollHeight + ' > ' + innerHeight); if (Math.abs(b.top) > 1) out.push('title bar at ' + b.top); if (s.bottom > innerHeight + 1) out.push('content to ' + s.bottom); return out.join(', '); })()`);

try {
  await h.launch();
  await waitFor(async () => (await text("header"))?.includes("VeloxFetch"), "UI to render");
  await page(`(() => { window.__errs = []; window.addEventListener('error', (e) => window.__errs.push(e.message)); return true; })()`);

  // ============================================================ finding a setting
  await click("[data-testid=nav-settings]");
  await waitFor(() => has("[data-testid=browser-list]"), "the settings to load");
  const allCards = await cards();
  const allSections = await sections();
  check("nothing typed: every setting shows", allCards.length >= 15 && allSections.length === 10, `${allCards.length} cards, ${allSections.length} sections`);
  // Going to every section: the window stays where it is.
  const away = [];
  for (let i = 0; i < allSections.length; i++) {
    await page(`(document.querySelectorAll('[data-testid=settings-nav] .nav-link')[${i}].click(), true)`);
    await sleep(700);
    const m = await moved();
    if (m) away.push(`${allSections[i]}: ${m}`);
  }
  check("going to any section never moves the window", away.length === 0, away.join(" | "));
  await page("(document.scrollingElement.scrollTo(0, 300), document.getElementById('root').scrollTo(0, 300), true)");
  await sleep(150);
  check("nothing can scroll the window itself", (await moved()) === "", await moved());
  await search("proxy");
  const proxy = await cards();
  check("a word shows only the settings that hold it", proxy.length >= 1 && proxy.length < allCards.length / 2 && proxy.some((c) => /network/i.test(c)), proxy.join(", "));
  check("and only their sections in the menu", (await sections()).length < allSections.length && (await sections()).includes("Network"), (await sections()).join(", "));
  await h.screenshot(path.join(SHOTS, "settings-search.png"), { width: 1280, height: 800 });
  await search("TRAY close");
  check("several words, any order, any case", (await cards()).includes("On the desktop") && (await cards()).length <= 3, (await cards()).join(", "));
  await search("qwertyuiop");
  check("nothing found: said plainly", (await cards()).length === 0 && /qwertyuiop/.test((await text("[data-testid=settings-search-none]")) ?? ""));
  await key("Escape", {}, "document.querySelector('[data-testid=settings-search]')");
  await waitFor(async () => (await cards()).length === allCards.length, "Esc to show everything again");
  check("Esc clears the search and everything is back", (await sections()).length === allSections.length && (await ev("document.querySelector('[data-testid=settings-search]').value")) === "");
  // What is being edited in a hidden card is kept.
  await fill("[data-testid=folder-name-audio]", "Songs");
  await search("proxy");
  await click("[data-testid=settings-search-clear]");
  await sleep(250);
  check("what was being typed in another setting is still there", (await ev("document.querySelector('[data-testid=folder-name-audio]').value")) === "Songs");
  check("the × gives the box back", (await ev("document.activeElement?.dataset.testid")) === "settings-search");
  await page("document.activeElement.blur()");
  await key("f", { ctrl: true });
  check("Ctrl+F goes to the search box", (await ev("document.activeElement?.dataset.testid")) === "settings-search");
  // A setting still works while found.
  await search("sort");
  await click("[data-testid=organize-toggle]");
  await waitFor(async () => (await ev("document.querySelector('[data-testid=organize-toggle]').checked")) === false, "the switch to change");
  check("a setting found by the search can be changed there", (await cards()).length >= 1);
  await click("[data-testid=organize-toggle]");
  await search("");

  // ============================================================ the help
  await key("F1");
  await waitFor(() => has("[data-testid=help]"), "the help page");
  check("F1 opens the help", (await text("[data-testid=page-title]")) !== null && (await ev("document.querySelector('[data-testid=help-button]').getAttribute('aria-current')")) === "page");
  const topics = await ev("document.querySelectorAll('[data-testid=help] details').length");
  check("it lists the topics, closed, and the shortcuts", topics >= 10 && (await ev("document.querySelectorAll('[data-testid=help] details[open]').length")) === 0 && /F1/.test((await text("[data-testid=help-keys]")) ?? ""));
  await h.screenshot(path.join(SHOTS, "help.png"), { width: 1280, height: 800 });
  await key("f", { ctrl: true });
  check("Ctrl+F goes to its search box", (await ev("document.activeElement?.dataset.testid")) === "help-search");
  await fill("[data-testid=help-search]", "torrent");
  await waitFor(async () => (await ev("document.querySelectorAll('[data-testid=help] details').length")) === 1, "one answer");
  check("a search opens the answer", (await ev("document.querySelector('[data-testid=help-leave]').open")) === true && /Shift/.test((await text("[data-testid=help-leave]")) ?? ""));
  await click("[data-testid=help-leave-open]");
  await waitFor(() => has("[data-testid=leave-to-browser]"), "the setting");
  await sleep(900);
  check("its button opens the setting it is about", await ev(`(() => { const r = document.getElementById('set-browser').getBoundingClientRect(); return r.top < innerHeight * 0.6 && r.bottom > 0; })()`));
  check("and the window has not moved", (await moved()) === "", await moved());
  const pages = [];
  for (const n of ["downloads", "active", "queue", "completed", "history"]) {
    await click(`[data-testid=nav-${n}]`);
    await sleep(250);
    const m = await moved();
    if (m) pages.push(`${n}: ${m}`);
  }
  check("no page makes the window scroll", pages.length === 0, pages.join(" | "));
  await click("[data-testid=nav-downloads]");
  await click("[data-testid=help-button]");
  check("the ? button opens it too", await has("[data-testid=help]"));

  // ============================================================ every language, every window size
  const bad = [];
  for (const l of ["en", "fr", "ar", "es", "pt-br", "de", "ru", "tr"]) {
    await click("[data-testid=nav-settings]");
    await lang(l);
    await waitFor(() => has("[data-testid=browser-list]"), "the settings");
    for (const [width, height] of [[1360, 860], [900, 640], [640, 480]]) {
      await h.cdp.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      for (const where of ["settings", "help"]) {
        if (where === "help") {
          await click("[data-testid=help-button]");
          await page("(document.querySelectorAll('[data-testid=help] details').forEach((d) => (d.open = true)), true)");
        } else await click("[data-testid=nav-settings]");
        await sleep(200);
        const wide = await ev(`(() => { const out = []; const m = document.querySelector('main'); // (right to left, WebKitGTK counts the scrollbar's width too much: main never scrolls sideways, see App.tsx)
          if (m.scrollWidth > m.clientWidth + (document.documentElement.dir === 'rtl' ? 12 : 1)) out.push('page ' + m.scrollWidth + '>' + m.clientWidth);
          const bar = document.querySelector('[data-testid=titlebar]'); const b = document.querySelector('[data-testid=help-button]').getBoundingClientRect(); if (b.width < 20 || b.right > innerWidth || b.left < 0 || bar.scrollWidth > bar.clientWidth + 1) out.push('title bar');
          for (const e of document.querySelectorAll('[data-testid=leave-to-browser], [data-testid=folder-examples], [data-testid=help] details, [data-testid=settings-nav]')) if (e.offsetParent && e.scrollWidth > e.clientWidth + 1) out.push(e.dataset.testid);
          return out; })()`);
        const m = await moved();
        if (m) bad.push(`${l} ${width} ${where}: ${m}`);
        if (wide.length) bad.push(`${l} ${width} ${where}: ${wide.join(",")}`);
        if (where === "help" && /\{\w+\}|help\./.test(await text("[data-testid=help]"))) bad.push(`${l}: a name not filled in`);
      }
    }
    await h.cdp.send("Emulation.clearDeviceMetricsOverride");
  }
  check("everything fits in every language, from 1360x860 down to 640x480", bad.length === 0, bad.join(" | "));
  await click("[data-testid=nav-settings]");
  await lang("ar");
  await search("الاعدادات المجلدات");
  await search("مجلدات");
  check("Arabic: found whatever way the letters are written", (await cards()).length >= 1, (await cards()).join(", "));
  await h.screenshot(path.join(SHOTS, "settings-search-arabic.png"), { width: 1280, height: 800 });
  await search("");
  await lang("en");
  const errs = await ev("window.__errs");
  check("no script errors", errs.length === 0, errs.join("; "));
} catch (e) {
  check("run completed", false, e.stack ?? String(e));
} finally {
  await h.cleanup();
  finish();
}
