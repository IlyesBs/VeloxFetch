import { describe, expect, it } from "vitest";

(globalThis as unknown as { document: unknown }).document = { documentElement: {} };
const { endings } = await import("./components/LeaveToBrowser");

describe("file types left to the browser", () => {
  it("reads what people type: commas, spaces, dots, capitals, an Arabic comma, repeats", () => {
    expect(endings("iso, .SRT;*.7z  iso، epub\n")).toEqual(["iso", "srt", "7z", "epub"]);
    expect(endings("  , ")).toEqual([]);
  });
  it("leaves the checking to the app (nothing is changed into something else)", () => {
    expect(endings("a/b tar.gz")).toEqual(["a/b", "tar.gz"]);
  });
});
