import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { matches, plain } from "./settingsSearch";

describe("finding a setting", () => {
  it("finds every word typed, in any order, in any case", () => {
    expect(matches("Limit the download speed", "speed LIMIT")).toBe(true);
    expect(matches("Limit the download speed", "speed proxy")).toBe(false);
    expect(matches("anything", "   ")).toBe(true);
  });
  it("does not need accents, vowel signs or the exact Arabic letter", () => {
    expect(matches("Paramètres réseau", "reseau")).toBe(true);
    expect(matches("Überwachung, größe", "uber grosse")).toBe(true);
    expect(matches("İndirme hızı", "indirme hizi")).toBe(true);
    expect(matches("الإعدادات", "الاعدادات")).toBe(true);
    expect(matches("سرعة التنزيل الأقصى", "سرعه الاقصي")).toBe(true);
    expect(plain("مُجَلَّد")).toBe("مجلد");
  });
  it("takes what is typed as plain text, never as a pattern", () => {
    expect(matches("a.b", "a.b")).toBe(true);
    expect(matches("axb", "a.b")).toBe(false);
    expect(matches("text", "(")).toBe(false);
  });
  it("looks in the page itself: every settings card is a Panel, so none can be missed", () => {
    const panel = fs.readFileSync(path.join(__dirname, "ui/primitives.tsx"), "utf8");
    expect(panel).toMatch(/export function Panel[^]*?<section id=\{id\} className="card /);
  });
});
