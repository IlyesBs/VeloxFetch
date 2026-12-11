import { useEffect, useState } from "react";
import { api } from "../api";
import { act } from "../hooks";
import { useT, type Key } from "../i18n";
import type { LeaveGroup, LeaveToBrowser as Leave } from "../types";
import { Rich } from "../ui/rich";
import { KIND_LABEL } from "./RememberFolder";

const GROUPS: [LeaveGroup, Key][] = [
  ["image", KIND_LABEL.image],
  ["torrent", "leave.torrent"],
  ["document", KIND_LABEL.document],
  ["audio", KIND_LABEL.audio],
  ["video", KIND_LABEL.video],
  ["archive", KIND_LABEL.archive],
  ["program", KIND_LABEL.program],
];

/** The file endings in what the user typed: "iso, .SRT" -> ["iso", "srt"]. Rust checks each one. */
export function endings(typed: string): string[] {
  const all = typed
    .split(/[\s,;،]+/)
    .map((e) => e.replace(/^\*?\./, "").toLowerCase())
    .filter(Boolean);
  return [...new Set(all)];
}

/**
 * The files VeloxFetch does not take over from the browser: groups (saved as they are ticked) and other file endings.
 * Only the automatic take-over follows it; what the user sends on purpose is always downloaded.
 */
export function LeaveToBrowser({ value, onChange }: { value: Leave; onChange: (next: Leave) => void }) {
  const t = useT();
  const saved = value.extensions.join(", ");
  const [typed, setTyped] = useState(saved);
  useEffect(() => setTyped(saved), [saved]);

  const save = async (next: Leave) => {
    const done = await act(() => api.setLeaveToBrowser(next), t("leave.saved"));
    if (done) onChange(done);
  };
  const toggle = (g: LeaveGroup, on: boolean) => void save({ ...value, groups: on ? [...value.groups, g] : value.groups.filter((x) => x !== g) });

  return (
    <fieldset className="mt-4 border-t border-line pt-4" data-testid="leave-to-browser">
      <legend className="sr-only">{t("leave.title")}</legend>
      <p className="text-[13px] font-medium" aria-hidden="true">
        {t("leave.title")}
      </p>
      <p className="mt-0.5 text-xs text-dim">{t("leave.hint")}</p>
      <div className="mt-2 grid gap-x-4 gap-y-1.5 sm:grid-cols-2">
        {GROUPS.map(([g, label]) => (
          <label key={g} className="flex cursor-pointer items-center gap-2 text-[13px]">
            <input type="checkbox" data-testid={`leave-${g}`} checked={value.groups.includes(g)} onChange={(e) => toggle(g, e.target.checked)} />
            {t(label)}
          </label>
        ))}
      </div>
      <form
        className="mt-3"
        onSubmit={(e) => {
          e.preventDefault();
          void save({ ...value, extensions: endings(typed) });
        }}
      >
        <label className="text-xs text-dim" htmlFor="leave-more">
          {t("leave.more")}
        </label>
        <div className="mt-1 flex items-center gap-2">
          <input id="leave-more" dir="ltr" className="input h-9 flex-1" data-testid="leave-more" value={typed} placeholder="iso, srt" maxLength={700} spellCheck={false} onChange={(e) => setTyped(e.target.value)} />
          <button type="submit" className="btn shrink-0" data-testid="leave-more-save" disabled={endings(typed).join() === value.extensions.join()}>
            {t("leave.save")}
          </button>
        </div>
      </form>
      <p className="mt-2 text-xs text-dim" data-testid="leave-shift">
        <Rich text={t("leave.shift")} />
      </p>
    </fieldset>
  );
}
