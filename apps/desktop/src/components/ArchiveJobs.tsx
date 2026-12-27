import { memo } from "react";
import { actions } from "../actions";
import { api } from "../api";
import { jobFraction, jobLine } from "../archive";
import { formatBytes } from "../format";
import { act, useStore } from "../hooks";
import { useT } from "../i18n";
import type { ArchiveJob } from "../types";
import { Icon } from "../ui/icons";
import { ProgressBar } from "../ui/primitives";

const TONE = { running: "accent", completed: "ok", failed: "bad", cancelled: "warn" } as const;

const Row = memo(function Row({ job }: { job: ArchiveJob }) {
  const t = useT();
  const line = jobLine(job);
  const running = job.status === "running";
  const target = { kind: "archive" as const, id: job.id };
  return (
    <article className="card rise p-4" data-testid={`archive-job-${job.id}`} data-status={job.status} data-from-computer={job.fromComputer ? "true" : undefined}>
      <div className="flex items-start gap-3">
        <div className="grid h-10 w-10 shrink-0 place-items-center rounded-xl bg-accent-soft text-accent">
          <Icon name={job.fromComputer ? "network" : "archive"} size={19} />
        </div>
        <div className="min-w-0 flex-1">
          <p className="truncate text-[14px] font-semibold" title={job.archive}>
            {t("arc.jobTitle", { n: job.filesTotal, archive: job.archive })}
          </p>
          <p className={`truncate text-xs ${job.status === "failed" ? "text-bad" : "text-dim"}`} title={job.error ?? job.folder} data-testid="archive-job-line">
            {t(line.key, line.vars)}
          </p>
          <div className="mt-2 flex items-center gap-3">
            <ProgressBar value={jobFraction(job)} tone={TONE[job.status]} label={t("arc.jobTitle", { n: job.filesTotal, archive: job.archive })} live={running} className="min-w-0 flex-1" />
            <span className="num ltr shrink-0 text-xs text-dim">{formatBytes(job.sizeTotal)}</span>
          </div>
        </div>
        <span className="flex shrink-0 flex-wrap items-center gap-1.5">
          {job.status !== "cancelled" && job.filesDone > 0 && (
            <button className="btn h-8 px-2.5 text-xs" data-testid="archive-job-show" onClick={() => void actions.showInFolder(target)}>
              <Icon name="folder" size={13} /> {t("mj.showFolder")}
            </button>
          )}
          {running ? (
            <button className="btn h-8 px-2.5 text-xs" data-testid="archive-job-cancel" onClick={() => void act(() => api.cancelArchiveJob(job.id))}>
              <Icon name="x" size={13} /> {t("common.cancel")}
            </button>
          ) : (
            <button className="btn h-8 px-2.5 text-xs" data-testid="archive-job-remove" aria-label={t("arc.removeJob", { archive: job.archive })} title={t("card.remove")} onClick={() => void act(() => api.removeArchiveJob(job.id))}>
              <Icon name="x" size={14} />
            </button>
          )}
        </span>
      </div>
    </article>
  );
});

/** Files being taken out of archives ("Look inside"), above the downloads. Nothing when there are none. */
export function ArchiveJobs() {
  const jobs = useStore((s) => s.archives);
  if (jobs.length === 0) return null;
  return (
    <div className="space-y-3" data-testid="archive-jobs">
      {[...jobs].reverse().map((j) => (
        <Row key={j.id} job={j} />
      ))}
    </div>
  );
}
