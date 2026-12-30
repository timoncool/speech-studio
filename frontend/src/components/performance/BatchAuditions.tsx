import { useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { Chapter } from "../../lib/speech";
import { ActingContext } from "../../lib/performance/editor";
import {
  portions, previewRequest, progress, startBatch, startBody,
  type BatchDriver, type Plan, type Portion, type Progress, type Start,
} from "../../lib/performance/batch";

type Props = { pid: string; chapters: Chapter[]; selected: readonly string[] };
type Review = {
  driver: BatchDriver; selection: string; portion: Portion;
  preview: ReturnType<typeof previewRequest>; plan?: Plan;
};
type Run = { driver: BatchDriver; chapter: string; start: Start; id?: string; status?: Progress };
const button = "rounded-md border border-[var(--color-border)] px-2 py-1 hover:border-[var(--color-accent)] disabled:opacity-40";

export default function BatchAuditions({ pid, chapters, selected }: Props) {
  const editor = useContext(ActingContext);
  const driver = editor?.scopes.values().next().value?.batch;
  const { t, i18n } = useTranslation();
  const [open, setOpen] = useState(false);
  const [review, setReview] = useState<Review>();
  const [checked, setChecked] = useState(new Set<string>());
  const [run, setRun] = useState<Run>();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const lock = useRef(false);
  const groups = useMemo(() => driver ? portions(chapters, selected) : [], [chapters, selected, driver]);
  const selection = JSON.stringify(selected);
  const active = run?.driver === driver && run?.driver.pid === pid && run.status?.running !== false ? run : undefined;
  const current = review && review.driver === driver && review.selection === selection ? review : undefined;
  const execute = useCallback(async (action: () => Promise<void>) => {
    if (lock.current) return;
    lock.current = true;
    setBusy(true);
    setFailed(false);
    try {
      await action();
    } catch {
      setFailed(true);
    } finally {
      lock.current = false;
      setBusy(false);
    }
  }, []);
  const update = useCallback((cancel: boolean) => {
    if (!active?.id) return;
    const id = active.id;
    void execute(async () => {
      const status = await progress(active.driver, active.start, id, cancel);
      setRun({ ...active, status });
      if (!status.running && status.outcome.revision > active.driver.revision) {
        active.driver.refresh(status.outcome.revision);
      }
    });
  }, [active, execute]);
  useEffect(() => {
    if (!active?.id || busy || failed) return;
    const timer = window.setTimeout(() => update(false), 1500);
    return () => window.clearTimeout(timer);
  }, [active, busy, failed, update]);

  if (!driver || editor?.pid !== pid || driver.pid !== pid || driver.revision !== editor.revision || !driver.current()) return null;
  const number = (n: number) => n.toLocaleString(i18n.language);
  const previous = run?.driver.pid === pid ? run : undefined;
  const outcome = previous?.status?.outcome;
  const published = previous && outcome ? outcome.revision - previous.start.expected_revision : 0;
  const remaining = previous && outcome?.next && !previous.status?.running && driver.revision >= outcome.revision
    ? previous.start.accepted.slice(published).map(item => item.block) : [];
  const resume = portions(chapters, remaining).find(group => group.chapter === previous?.chapter
    && group.blocks.length === remaining.length && group.blocks[0].id === outcome?.next && !group.blocks[0].hidden
    && editor.scopes.has(group.blocks[0].id));
  const preview = (portion: Portion, resumeId?: string, retry?: Review) => void execute(async () => {
    const draft = retry ?? { driver, selection, portion, preview: previewRequest(driver, portion, resumeId) };
    setChecked(new Set());
    setReview(draft);
    const plan = await draft.preview();
    setReview({ ...draft, plan });
  });
  const start = (request: Run) => void execute(async () => {
    setReview(undefined);
    setRun(request);
    const id = await startBatch(request.driver, request.start);
    setRun({ ...request, id });
  });
  const plan = current?.plan;
  return <section data-mcp-secret="acting-batch" className="shrink-0 max-h-[45vh] overflow-auto border-t border-[var(--color-border)] px-4 py-2 text-[12px] space-y-2">
    <button type="button" className={button} aria-expanded={open} onClick={() => setOpen(!open)}>{t("fk043.title")}</button>
    {open && <>
      {previous && <div className="space-y-1">
        {previous.id && <p role="status" className="break-all">{previous.id} · {outcome?.reason === "completed" ? t("fk043.done")
          : outcome?.reason === "cancelled" ? t("jobs.state.cancelled")
          : outcome?.reason || (previous.status?.cancel_requested ? t("jobs.cancelling") : t("jobs.state.running"))}</p>}
        {outcome && <p>{t("fk043.published", { n: number(published), rev: number(outcome.revision) })}
          {previous.start.accepted.slice(0, published).map(item => <span key={item.block}> · {item.block}</span>)}</p>}
        {previous.status?.running !== false && !active && <p role="alert">{t("fk043.stale")}</p>}
        {active && (active.id ? <div className="flex gap-2">
          <button type="button" className={button} disabled={busy} onClick={() => update(false)}>{t("fk043.status")}</button>
          <button type="button" className={button} disabled={busy || active.status?.cancel_requested} onClick={() => update(true)}>{t("speech.stop")}</button>
        </div> : <button type="button" className={button} disabled={busy} onClick={() => start(active)}>{t("fk043.retry")}</button>)}
        {resume && outcome?.next && <button type="button" className={button} disabled={busy}
          onClick={() => preview(resume, resume.blocks[0].id)}>{t("fk043.resume", { id: outcome.next })}</button>}
      </div>}
      {!active && <>
        <div className="flex flex-wrap gap-2">
          {!groups.length && <p>{t("fk043.select")}</p>}
          {groups.map((group, index) => <button type="button" className={button} key={group.blocks[0].id} disabled={busy}
            onClick={() => preview(group)}>{t("fk043.preview", { chapter: group.chapter, part: number(index + 1),
              total: number(groups.length), n: number(group.blocks.length) })}</button>)}
        </div>
        {current && !plan && failed && <button type="button" className={button} onClick={() => preview(current.portion, undefined, current)}>{t("fk043.retry")}</button>}
        {current && plan && <>
          <ol className="divide-y divide-[var(--color-border)]">
            {plan.rows.map((row, index) => <li key={row.id} className="py-1 break-words">
              <label className="flex gap-2 items-baseline">
                {row.status === "ready" && <input type="checkbox" disabled={busy} checked={checked.has(row.id)}
                  onChange={event => {
                    const next = new Set(checked);
                    if (event.target.checked) next.add(row.id);
                    else next.delete(row.id);
                    setChecked(next);
                  }} />}
                <span>{row.id} · {current.portion.blocks[index].text} · {row.status === "ready"
                  ? t("fk043.ready", { cost: number(row.cost), losses: JSON.stringify(row.losses) })
                  : row.status === "current" ? t("fk043.current", { take: number(row.take), qc: row.qc })
                  : t(`fk043.${row.reason}`)}</span>
              </label>
            </li>)}
          </ol>
          <button type="button" className={button} disabled={busy || !checked.size}
            onClick={() => start({ driver, chapter: current.portion.chapter, start: startBody(driver, plan, checked) })}>
            {t("fk043.start", { n: number(checked.size) })}
          </button>
        </>}
      </>}
      {busy && <p role="status">{t("status.working")}</p>}
      {failed && <p role="alert">{t("fk043.error")}</p>}
    </>}
  </section>;
}
