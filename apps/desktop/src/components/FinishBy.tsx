import { useEffect, useState } from "react";
import { actions } from "../actions";
import { canFinishBy, finishByBadge, finishByLine, formatAt, fromLocalInput, presets, toLocalInput } from "../finishBy";
import { useT } from "../i18n";
import type { Download, FinishBy } from "../types";
import { Icon } from "../ui/icons";

const TONE = { ok: "text-ok", warn: "text-warn", dim: "text-dim" } as const;

/** Re-render every half minute, so "18:30" becomes "Tue 18:30" at midnight and the presets move on. */
function useMinute(): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const id = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(id);
  }, []);
  return now;
}

/** The card's badge: "By 18:30 · on track". Nothing (and no timer) when the download has no time. */
export function FinishByBadge({ d }: { d: Download }) {
  return d.finishBy && canFinishBy(d) ? <Badge f={d.finishBy} /> : null;
}

function Badge({ f }: { f: FinishBy }) {
  const t = useT();
  const now = useMinute();
  const b = finishByBadge(f, now);
  return (
    <span className={`flex items-center gap-1.5 font-medium ${TONE[b.tone]}`} data-testid="finish-by-badge" data-state={f.state}>
      <Icon name="clock" size={14} className="shrink-0" />
      <span>{t(b.key, b.vars)}</span>
    </span>
  );
}

/** The details page's "Finish by": ready-made times, any date and time, and how it stands. */
export function FinishByControl({ d }: { d: Download }) {
  const t = useT();
  const now = useMinute();
  const [value, setValue] = useState("");
  const [bad, setBad] = useState(false);
  const f = d.finishBy ?? null;
  const disabled = !canFinishBy(d);
  const set = (at: number) => {
    if (at * 1000 < Date.now() + 60_000) {
      setBad(true);
      return;
    }
    setBad(false);
    setValue("");
    void actions.setFinishBy(d.id, at, t("fb.set", { time: formatAt(at, Date.now()) }));
  };
  const setTyped = () => {
    const at = fromLocalInput(value);
    if (at === null) {
      setBad(true);
      return;
    }
    set(at);
  };
  const line = f ? finishByLine(f, d) : null;
  return (
    <div className="space-y-1.5" data-testid="finish-by">
      <span className="label" id={`fb-title-${d.id}`}>
        {t("fb.title")}
      </span>
      {f && !disabled ? (
        <div className="flex flex-wrap items-center gap-2">
          <span className="num font-medium" data-testid="finish-by-at">
            <Icon name="clock" size={14} className="me-1 inline align-[-2px]" />
            {formatAt(f.at, now)}
          </span>
          <button className="btn h-7 px-2 text-xs" data-testid="finish-by-clear" onClick={() => void actions.setFinishBy(d.id, null, t("fb.cleared"))}>
            {t("det.clear")}
          </button>
        </div>
      ) : (
        <p className="text-xs text-dim">{t("fb.hint")}</p>
      )}
      {line && !disabled && (
        <p className={`text-xs ${TONE[line.tone]}`} role="status" data-testid="finish-by-line">
          {t(line.key, line.vars)}
        </p>
      )}
      <div className="flex flex-wrap gap-1.5" role="group" aria-labelledby={`fb-title-${d.id}`}>
        {presets(now).map((p) => (
          <button key={p.key} className="btn h-7 px-2 text-xs" disabled={disabled} data-testid={`finish-by-${p.key.slice(3)}`} onClick={() => set(p.at)}>
            {t(p.key)}
          </button>
        ))}
      </div>
      <div className="flex gap-2">
        <input
          type="datetime-local"
          className="input"
          aria-label={t("fb.pick")}
          aria-invalid={bad || undefined}
          data-testid="finish-by-input"
          disabled={disabled}
          min={toLocalInput(Math.ceil(now / 1000) + 60)}
          value={value}
          onChange={(e) => {
            setValue(e.target.value);
            setBad(false);
          }}
          onKeyDown={(e) => e.key === "Enter" && setTyped()}
        />
        <button className="btn" disabled={disabled || !value} data-testid="finish-by-set" onClick={setTyped}>
          {t("common.set")}
        </button>
      </div>
      {bad && (
        <p className="text-xs text-bad" role="alert" data-testid="finish-by-bad">
          {t("fb.badTime")}
        </p>
      )}
    </div>
  );
}
