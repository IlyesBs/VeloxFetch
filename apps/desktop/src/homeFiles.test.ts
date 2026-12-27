import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: () => Promise.reject(new Error("no app")) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: () => Promise.resolve(() => {}) }));
(globalThis as unknown as { document: unknown }).document = { documentElement: {} };

const { filterHomeFiles, SHOWN } = await import("./components/HomeFilesDialog");
const { jobLine } = await import("./archive");
import type { ArchiveJob, HomeFile } from "./types";

const file = (index: number, path: string): HomeFile => ({ index, path, size: 10, modified: 0 });
const job = (over: Partial<ArchiveJob>): ArchiveJob => ({
  id: 1, archive: "Office", host: "Office", status: "failed", filesTotal: 3, filesDone: 1, bytesDone: 0, bytesTotal: 30, sizeTotal: 30,
  current: null, folder: "/dl/Office", files: [], error: "x", errorCode: "damaged", fromComputer: "Office", ...over,
});

describe("files on my other computers", () => {
  it("finds files by every word of the search, in their folders too", () => {
    const files = [file(0, "Downloads/Photos/beach.jpg"), file(1, "Downloads/report.pdf"), file(2, "Music/Beach Boys.mp3")];
    expect(filterHomeFiles(files, "beach").shown.map((f) => f.index)).toEqual([0, 2]);
    expect(filterHomeFiles(files, "photos BEACH").shown.map((f) => f.index)).toEqual([0]);
    expect(filterHomeFiles(files, "  ").matching).toBe(3);
    const many = Array.from({ length: SHOWN + 50 }, (_, i) => file(i, `D/f${i}.txt`));
    const r = filterHomeFiles(many, "");
    expect([r.shown.length, r.matching]).toEqual([SHOWN, SHOWN + 50]);
  });

  it("says what went wrong with a copy from another computer in its own words", () => {
    expect(jobLine(job({})).key).toBe("home.errChanged");
    expect(jobLine(job({ errorCode: "network" })).key).toBe("home.errNetwork");
    expect(jobLine(job({ errorCode: "write" })).key).toBe("arc.errWrite");
    // An archive's job keeps its own words.
    expect(jobLine(job({ fromComputer: null })).key).toBe("arc.errDamaged");
  });
});
