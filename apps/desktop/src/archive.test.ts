import { describe, expect, it } from "vitest";
import { chosenSize, filterEntries, jobFraction, jobLine, looksLikeZip, SHOWN, splitName } from "./archive";
import type { ArchiveEntry, ArchiveJob } from "./types";

const entry = (index: number, name: string, size = 100, compressed = 40): ArchiveEntry => ({ index, name, size, compressed, kind: "other", whyNot: null });
const job = (over: Partial<ArchiveJob>): ArchiveJob => ({
  id: 1, archive: "a.zip", host: "x", status: "running", filesTotal: 3, filesDone: 1, bytesDone: 50, bytesTotal: 200, sizeTotal: 500,
  current: "docs/readme.txt", folder: "/d/a", files: [], error: null, errorCode: null, ...over,
});

describe("look inside a ZIP", () => {
  it("recognises ZIP links, whatever their query or case", () => {
    for (const ok of ["https://x.org/a.zip", "http://x.org/dir/Data.ZIP?sig=1", "https://x.org/my%20file.zip#top"]) expect(looksLikeZip(ok), ok).toBe(true);
    for (const no of ["https://x.org/a.zip.exe", "https://x.org/zip", "ftp://x.org/a.zip", "not a link", "https://x.org/?f=a.zip"]) expect(looksLikeZip(no), no).toBe(false);
  });

  it("searches by every word, any case, and draws at most a few hundred rows", () => {
    const files = [entry(0, "docs/README.txt"), entry(1, "src/main.rs"), entry(2, "docs/guide.pdf")];
    expect(filterEntries(files, "DOCS read").shown.map((f) => f.index)).toEqual([0]);
    expect(filterEntries(files, "").matching).toBe(3);
    const many = Array.from({ length: SHOWN + 50 }, (_, i) => entry(i, `f${i}.bin`));
    const r = filterEntries(many, "");
    expect([r.shown.length, r.matching]).toEqual([SHOWN, SHOWN + 50]);
  });

  it("adds up what the chosen files weigh and cost", () => {
    const files = [entry(0, "a", 100, 40), entry(1, "b", 300, 100), entry(2, "c", 7, 7)];
    expect(chosenSize(files, new Set([0, 1]))).toEqual({ count: 2, size: 400, fetched: 140 });
    expect(chosenSize(files, new Set())).toEqual({ count: 0, size: 0, fetched: 0 });
  });

  it("splits a name into its folder and file", () => {
    expect(splitName("docs/a/readme.txt")).toEqual(["docs/a/", "readme.txt"]);
    expect(splitName("readme.txt")).toEqual(["", "readme.txt"]);
  });

  it("says how a job goes, and what went wrong in plain words", () => {
    expect(jobLine(job({}))).toEqual({ key: "arc.jobRunning", vars: { done: 1, total: 3, name: "readme.txt" } });
    expect(jobLine(job({ status: "completed", filesDone: 3 })).key).toBe("arc.jobDone");
    expect(jobLine(job({ status: "failed", errorCode: "damaged" })).key).toBe("arc.errDamaged");
    expect(jobLine(job({ status: "failed", errorCode: "write" })).key).toBe("arc.errWrite");
    expect(jobLine(job({ status: "failed", errorCode: "network" })).key).toBe("arc.errNetwork");
    expect(jobLine(job({ status: "cancelled" })).key).toBe("arc.jobCancelled");
    expect(jobFraction(job({}))).toBe(0.25);
    expect(jobFraction(job({ status: "completed", bytesDone: 0 }))).toBe(1);
    expect(jobFraction(job({ bytesTotal: 0 }))).toBe(0);
  });
});
