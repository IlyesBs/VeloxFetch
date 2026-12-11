import fs from "node:fs";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";

(globalThis as unknown as { document: unknown }).document = { documentElement: {} };
const { body, find, title, TOPICS } = await import("./help");
const { LANGS, setLang } = await import("./i18n");
const view = fs.readFileSync(path.join(__dirname, "views/SettingsView.tsx"), "utf8");

afterEach(() => setLang("en"));

describe("the help", () => {
  it("has every topic in every language, with every name filled in", async () => {
    expect(LANGS.length).toBe(8);
    for (const l of LANGS) {
      await setLang(l.lang);
      for (const topic of TOPICS) {
        expect(title(topic), `${l.lang} ${topic.id}`).not.toMatch(/^help\.|[{}]/);
        expect(body(topic), `${l.lang} ${topic.id}`).not.toMatch(/^help\.|[{}]|…/);
        expect(body(topic).length).toBeGreaterThan(80);
      }
    }
  });

  it("leads only to settings that are there", () => {
    for (const topic of TOPICS) if (topic.section) expect(view).toContain(`id="${topic.section}"`);
  });

  it("is found by the words people use, in their language", async () => {
    expect(find("torrent").map((x) => x.id)).toEqual(["leave"]);
    expect(find("shift").map((x) => x.id)).toContain("leave");
    expect(find("expired").map((x) => x.id)).toEqual(["failed"]);
    expect(find("")).toHaveLength(TOPICS.length);
    expect(find("qwertyuiop")).toEqual([]);
    await setLang("ar");
    expect(find("التورنت").map((x) => x.id)).toEqual(["leave"]);
    expect(find("مجلد").map((x) => x.id)).toContain("folders");
  });
});
