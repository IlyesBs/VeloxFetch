import { useEffect, useRef, useState } from "react";
import { body, find, title } from "../help";
import { useT } from "../i18n";
import { Icon } from "../ui/icons";
import { FOCUS_SEARCH } from "./DownloadsView";
import { SHORTCUTS } from "./SettingsView";

/** The help: short answers, in the app's language and without the internet, each with a button to the setting it is about. */
export function HelpView({ onSetting }: { onSetting: (section: string) => void }) {
  const t = useT();
  const [query, setQuery] = useState("");
  const box = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const focus = () => box.current?.focus();
    window.addEventListener(FOCUS_SEARCH, focus);
    return () => window.removeEventListener(FOCUS_SEARCH, focus);
  }, []);
  const topics = find(query);

  return (
    <div className="mx-auto max-w-3xl space-y-4" data-testid="help">
      <div>
        <h2 className="display text-[20px] font-semibold">{t("nav.help")}</h2>
        <p className="mt-0.5 text-[13px] text-dim">{t("help.hint")}</p>
      </div>
      <div className="relative">
        <Icon name="search" size={15} className="pointer-events-none absolute start-3 top-1/2 -translate-y-1/2 text-dim" />
        <input
          ref={box}
          type="text"
          role="searchbox"
          className="input w-full ps-9"
          data-testid="help-search"
          aria-label={t("help.find")}
          placeholder={t("help.find")}
          value={query}
          maxLength={80}
          spellCheck={false}
          autoComplete="off"
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key !== "Escape" || !query) return;
            e.stopPropagation();
            setQuery("");
          }}
        />
      </div>

      {topics.length === 0 && (
        <p className="card px-5 py-8 text-center text-dim" data-testid="help-none">
          {t("help.none", { q: query.trim() })}
        </p>
      )}
      <div className="space-y-2">
        {topics.map((topic) => (
          // While searching, the answers are open.
          <details key={`${topic.id}${query.trim() ? "-found" : ""}`} className="card group" open={query.trim() !== "" || undefined} data-testid={`help-${topic.id}`}>
            <summary className="flex cursor-pointer select-none items-center gap-3 px-4 py-3.5 text-[14px] font-medium">
              <Icon name={topic.icon} size={17} className="shrink-0 text-accent" />
              <span className="min-w-0 flex-1">{title(topic)}</span>
              <Icon name="chevron" size={14} className="flip-rtl shrink-0 text-dim transition-transform group-open:rotate-90" />
            </summary>
            <div className="px-4 pb-4 ps-12">
              <p className="selectable text-[13px] leading-relaxed text-dim">{body(topic)}</p>
              {topic.section && (
                <button className="btn mt-3" data-testid={`help-${topic.id}-open`} onClick={() => onSetting(topic.section!)}>
                  {t("help.open")}
                </button>
              )}
            </div>
          </details>
        ))}
      </div>

      {!query.trim() && (
        <section className="card p-5" data-testid="help-keys">
          <h3 className="text-[14px] font-semibold">{t("keys.title")}</h3>
          <dl className="mt-2 divide-y divide-line">
            {SHORTCUTS.map((s) => (
              <div key={s.what} className="flex items-center gap-3 py-2">
                <dt className="flex w-36 shrink-0 gap-1">
                  {s.keys.map((k) => (
                    <kbd key={k} className="kbd">
                      {k}
                    </kbd>
                  ))}
                </dt>
                <dd className="text-[13px] text-dim">{t(s.what)}</dd>
              </div>
            ))}
          </dl>
        </section>
      )}
    </div>
  );
}
