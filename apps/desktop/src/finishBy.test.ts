import { describe, expect, it } from "vitest";

(globalThis as unknown as { document: unknown }).document = { documentElement: {} };
const { canFinishBy, finishByBadge, finishByLine, formatAt, fromLocalInput, presets, toLocalInput } = await import("./finishBy");
import type { Download, FinishBy } from "./types";

const at = (y: number, mo: number, d: number, h: number, mi: number) => Math.floor(new Date(y, mo - 1, d, h, mi).getTime() / 1000);
const fb = (over: Partial<FinishBy>): FinishBy => ({ at: at(2026, 12, 15, 18, 30), state: "onTrack", needBps: 1000, paceBps: 2000, ...over });
const MB = 1024 * 1024;

describe("finish by", () => {
  it("turns the date input into a time and back, refusing half-typed or impossible dates", () => {
    const t = at(2026, 12, 15, 8, 5);
    expect(toLocalInput(t)).toBe("2026-12-15T08:05");
    expect(fromLocalInput("2026-12-15T08:05")).toBe(t);
    for (const bad of ["", "2026-12-15", "2026-02-30T10:00", "2026-12-15T8:5", "soon"]) expect(fromLocalInput(bad), bad).toBeNull();
  });

  it("offers in one hour, in three hours and tomorrow at eight, whole minutes in the future", () => {
    const now = new Date(2026, 11, 15, 22, 40, 20).getTime();
    const [h1, h3, morning] = presets(now);
    expect(h1!.at * 1000).toBeGreaterThanOrEqual(now + 3600_000);
    expect(h1!.at % 60).toBe(0);
    expect(h3!.at - h1!.at).toBe(7200);
    expect(morning!.at).toBe(at(2026, 12, 16, 8, 0));
  });

  it("says the time alone today and with its day otherwise", () => {
    const now = new Date(2026, 11, 15, 9, 0).getTime();
    expect(formatAt(at(2026, 12, 15, 18, 30), now)).toBe("18:30");
    expect(formatAt(at(2026, 12, 16, 8, 0), now)).toMatch(/^\S+\.? 08:00$/);
  });

  it("says what each state means, and blames the user's own limit when that is what holds it back", () => {
    const d = { speedBps: 0.5 * MB, speedLimit: null } as Pick<Download, "speedBps" | "speedLimit">;
    expect(finishByLine(fb({}), d).key).toBe("fb.onTrack");
    expect(finishByLine(fb({ paceBps: null }), d).key).toBe("fb.onTrackFull");
    expect(finishByLine(fb({ state: "behind", needBps: MB, paceBps: null }), d)).toMatchObject({ key: "fb.behind", tone: "warn" });
    expect(finishByLine(fb({ state: "behind", needBps: MB, paceBps: null }), { ...d, speedLimit: 0.5 * MB }).key).toBe("fb.behindLimit");
    expect(finishByLine(fb({ state: "late" }), d).key).toBe("fb.late");
    expect(finishByLine(fb({ state: "unknownSize" }), d).key).toBe("fb.unknown");
    expect(finishByLine(fb({ state: "waiting" }), d).key).toBe("fb.waiting");
    expect(finishByLine(fb({ state: "waiting", needBps: null }), d).key).toBe("fb.waitingNoNeed");
  });

  it("shows a badge with its state, and only on downloads that can still finish", () => {
    const now = new Date(2026, 11, 15, 9, 0).getTime();
    expect(finishByBadge(fb({}), now)).toMatchObject({ key: "fb.badgeOnTrack", tone: "ok", vars: { time: "18:30" } });
    expect(finishByBadge(fb({ state: "behind" }), now).tone).toBe("warn");
    expect(finishByBadge(fb({ state: "waiting" }), now).key).toBe("fb.badge");
    expect(canFinishBy({ status: "downloading" } as Download)).toBe(true);
    expect(canFinishBy({ status: "paused" } as Download)).toBe(true);
    expect(canFinishBy({ status: "completed" } as Download)).toBe(false);
    expect(canFinishBy({ status: "cancelled" } as Download)).toBe(false);
  });
});
