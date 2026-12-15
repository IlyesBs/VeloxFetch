// "Finish by", UI side: a download given a time it must be done by (crates/download-manager/src/manager/finish_by.rs).
// Pure: `nowMs` is passed in for tests.

import { formatSpeed } from "./format";
import { getLang, type Key } from "./i18n";
import type { Download, FinishBy } from "./types";

export type Line = { key: Key; vars?: Record<string, string | number>; tone: "ok" | "warn" | "dim" };

const DAY = 24 * 3600 * 1000;
const pad = (n: number) => String(n).padStart(2, "0");

function startOfDay(ms: number): number {
  const d = new Date(ms);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

/** "18:30" today, "Tue 08:00" another day (in the app's language). */
export function formatAt(atSecs: number, nowMs: number): string {
  const at = new Date(atSecs * 1000);
  const time = `${pad(at.getHours())}:${pad(at.getMinutes())}`; // 24 h, like every other time in the app
  if (startOfDay(at.getTime()) === startOfDay(nowMs)) return time;
  const far = Math.abs(at.getTime() - nowMs) > 6 * DAY;
  const day = at.toLocaleDateString(getLang(), far ? { day: "numeric", month: "short" } : { weekday: "short" });
  return `${day} ${time}`;
}

/** The ready-made times: in one hour, in three hours, tomorrow at 8:00 (seconds since 1970). */
export function presets(nowMs: number): { key: Key; at: number }[] {
  const tomorrow8 = new Date(startOfDay(nowMs) + DAY + 12 * 3600 * 1000); // midday first: a DST change never shifts the day
  tomorrow8.setHours(8, 0, 0, 0);
  const round = (ms: number) => Math.ceil(ms / 60_000) * 60;
  return [
    { key: "fb.in1h", at: round(nowMs + 3600_000) },
    { key: "fb.in3h", at: round(nowMs + 3 * 3600_000) },
    { key: "fb.tomorrow8", at: Math.floor(tomorrow8.getTime() / 1000) },
  ];
}

/** Seconds since 1970 -> the value of an `<input type="datetime-local">` (local time). */
export function toLocalInput(atSecs: number): string {
  const d = new Date(atSecs * 1000);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** The input's value -> seconds since 1970, or null when it is not a full date and time. */
export function fromLocalInput(value: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})$/.exec(value);
  if (!m) return null;
  const [, y, mo, d, h, mi] = m.map(Number) as [number, number, number, number, number, number];
  const date = new Date(y, mo - 1, d, h, mi);
  if (date.getFullYear() !== y || date.getMonth() !== mo - 1 || date.getDate() !== d) return null;
  return Math.floor(date.getTime() / 1000);
}

/** Can this download be given a time (not finished, not cancelled)? */
export function canFinishBy(d: Download): boolean {
  return !["completed", "cancelled"].includes(d.status);
}

/** What the details page says about the time, in a sentence. */
export function finishByLine(f: FinishBy, d: Pick<Download, "speedBps" | "speedLimit">): Line {
  const need = f.needBps !== null ? formatSpeed(f.needBps) : null;
  switch (f.state) {
    case "onTrack":
      return f.paceBps !== null ? { key: "fb.onTrack", vars: { pace: formatSpeed(f.paceBps) }, tone: "ok" } : { key: "fb.onTrackFull", tone: "ok" };
    case "behind":
      if (need !== null && d.speedLimit !== null && f.needBps !== null && d.speedLimit < f.needBps) {
        return { key: "fb.behindLimit", vars: { need, limit: formatSpeed(d.speedLimit) }, tone: "warn" };
      }
      return need !== null ? { key: "fb.behind", vars: { need, speed: formatSpeed(d.speedBps) }, tone: "warn" } : { key: "fb.late", tone: "warn" };
    case "late":
      return { key: "fb.late", tone: "warn" };
    case "unknownSize":
      return { key: "fb.unknown", tone: "dim" };
    case "waiting":
      return need !== null ? { key: "fb.waiting", vars: { need }, tone: "dim" } : { key: "fb.waitingNoNeed", tone: "dim" };
  }
}

/** The card's short badge: "By 18:30" and how it stands. */
export function finishByBadge(f: FinishBy, nowMs: number): Line {
  const time = formatAt(f.at, nowMs);
  const tone = f.state === "behind" || f.state === "late" ? "warn" : f.state === "onTrack" ? "ok" : "dim";
  const key: Key = f.state === "behind" ? "fb.badgeBehind" : f.state === "late" ? "fb.badgeLate" : f.state === "onTrack" ? "fb.badgeOnTrack" : "fb.badge";
  return { key, vars: { time }, tone };
}
