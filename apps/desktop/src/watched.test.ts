import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: () => Promise.reject(new Error("no app")) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: () => Promise.resolve(() => {}) }));
(globalThis as unknown as { document: unknown }).document = { documentElement: {} };

const { EVERY, watchError, when } = await import("./views/WatchedView");
const { setLang, t } = await import("./i18n");

afterEach(() => setLang("en"));

describe("watched links", () => {
  it("offers exactly the engine's choices of how often to check", () => {
    // crates/download-manager/src/manager/watched.rs EVERY_CHOICES
    expect(EVERY.map((e) => e.minutes)).toEqual([15, 60, 360, 1440, 10080]);
  });

  it("says why a check failed in the user's language", async () => {
    expect(watchError("status 404")).toBe("the server answered 404");
    expect(watchError("timeout")).toBe("the server did not answer in time");
    expect(watchError("now_page")).toBe("the link now leads to a web page instead of a file");
    expect(watchError("something else")).toBe(t("watch.err.unreachable"));
    await setLang("fr");
    expect(watchError("status 503")).toBe("le serveur a répondu 503");
    await setLang("ar");
    expect(watchError("not_page")).not.toMatch(/[a-z]{4}/);
  });

  it("says when the next check is", () => {
    const now = Date.UTC(2026, 11, 16, 10, 0, 0);
    expect(when(0, now)).toBe("soon");
    expect(when(now / 1000 + 10, now)).toBe("soon");
    expect(when(now / 1000 + 3600, now)).toMatch(/\d/);
    expect(when(now / 1000 + 3 * 86400, now)).not.toBe("soon");
  });
});
