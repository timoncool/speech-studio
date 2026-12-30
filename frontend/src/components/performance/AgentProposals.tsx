import { useState } from "react";
import { useTranslation } from "react-i18next";
import { byPerson, PERSON_ONLY } from "../../lib/person";
import { dismissReview, type PerformanceReview } from "../../lib/performance/proposals";
import { ActingContext } from "../../lib/performance/editor";
import { pairChannel } from "../../lib/performance/transport";
import { validateReviewReport } from "../../lib/directorAnnotations";
import { review, type Observation } from "../../lib/directorReview";
import type StyleEditor from "./StyleEditor";
import ReadingEditor from "./ReadingEditor";
import BatchAuditions from "./BatchAuditions";
import type DirectorProsody from "../speech/DirectorProsody";

export default function AgentProposals({ row }: { row: PerformanceReview }) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [StylePanel, setStylePanel] = useState<typeof StyleEditor>();
  const [report, setReport] = useState<{ Panel: typeof DirectorProsody; snapshot: string; observation: Observation }>();
  const { session, target, id } = row;
  const { context, installed, reading } = session;
  const { pid, revision } = context;
  const close = () => dismissReview(id);
  const bid = target.mode === "batch" ? undefined : target.bid;
  const scope = bid ? context.scopes.get(bid) : undefined;
  const channel = scope?.audition && pairChannel(pid, revision, scope.audition);
  const blocks = installed.project.chapters.flatMap(chapter => chapter.blocks);
  const source = blocks.find(block => block.id === bid)?.text;
  const label = target.mode === "batch" ? t("fk043.title") : target.mode === "reading" ? t("readingMode.open")
    : target.mode === "prosody" ? t("fk048.open") : target.mode === "role" ? t("fk038.role") : t("fk038.block");
  const decide = async (open: boolean) => {
    if (busy) return;
    setBusy(true);
    await row.decide(open);
    setBusy(false);
  };
  const inspect = async () => {
    if (!bid || !channel?.current() || busy) return;
    setBusy(true);
    try {
      const result = await review(pid, { ids: [bid] }, 20);
      validateReviewReport(result);
      const block = result.blocks.find(item => item.id === bid);
      const observation = block?.prosody;
      if (!block || result.revision !== revision || !channel.current() || !observation || !("kind" in observation)
        || observation.kind !== "observation" || observation.start !== block.start || observation.end !== block.end) {
        throw Error("stale_source");
      }
      const { default: Panel } = await import("../speech/DirectorProsody");
      if (!channel.current()) throw Error("stale_source");
      setReport({ Panel, snapshot: result.snapshot, observation });
    } catch {
      setFailed(true);
    } finally {
      setBusy(false);
    }
  };
  const editStyle = async () => {
    if (busy || !context.style?.current()) return;
    setBusy(true);
    try {
      const { default: Panel } = await import("./StyleEditor");
      if (!context.style.current()) throw Error("stale_source");
      setStylePanel(() => Panel);
    } catch {
      setFailed(true);
    } finally {
      setBusy(false);
    }
  };
  if (row.opened && StylePanel && (target.mode === "style" || target.mode === "role") && scope?.role) {
    return <ActingContext.Provider value={context}>
      <div data-mcp-secret=""><StylePanel target={{ character_id: scope.role, target: target.mode === "role"
        ? "default" : { block: { block_id: target.bid } } }} onClose={close} /></div>
    </ActingContext.Provider>;
  }
  return <ActingContext.Provider value={context}>
    <section data-mcp-secret="" onKeyDown={event => event.stopPropagation()} role="dialog" aria-label={label}
      className="fixed bottom-16 right-4 z-[80] max-w-[min(92vw,600px)] max-h-[80vh] overflow-auto grid gap-3 rounded-xl border bg-[var(--color-surface)] p-4 shadow-xl">
      <strong>{t("bridge.agent")} · {label}</strong>
      <p className="truncate">{target.mode === "batch" ? target.selected_ids.join(", ") : source}</p>
      {!row.opened ? <div className="flex gap-4">
        <button type="button" {...PERSON_ONLY} disabled={busy} onClick={event => { if (byPerson(event)) void decide(true); }}>{t("fk049window.open")}</button>
        <button type="button" {...PERSON_ONLY} disabled={busy} onClick={event => { if (byPerson(event)) void decide(false); }}>{t("fk049window.reject")}</button>
      </div> : <>
        {(target.mode === "style" || target.mode === "role") && scope?.role && <>
          <p>{scope.role} · {target.mode === "role" ? t("manner.base") : target.bid}</p>
          <p>{(target.mode === "style" ? scope.styleRevision : undefined) ?? scope.defaultStyleRevision ?? t("manner.none")}</p>
          <button type="button" {...PERSON_ONLY} disabled={busy}
            onClick={event => { if (byPerson(event)) void editStyle(); }}>{t("manner.title")}</button>
        </>}
        {target.mode === "batch" && <BatchAuditions pid={pid} chapters={installed.project.chapters} selected={target.selected_ids} />}
        {target.mode === "reading" && reading && source && reading.targets.has(target.bid) &&
          <ReadingEditor context={context} session={reading} bid={target.bid} target={reading.targets.get(target.bid)}
            source={source} blocked={!reading.current()} visible saving={busy} setSaving={setBusy} />}
        {target.mode === "prosody" && (report && channel
          ? <report.Panel channel={channel} block={target.bid} snapshot={report.snapshot} observation={report.observation}
              label={key => blocks.find(block => block.id === key)?.text || key} onClose={close} />
          : <><p>{t("directorCompareUi.blindComparison")}</p><p>{t("fk048.limit")}</p>
            <button type="button" {...PERSON_ONLY} disabled={busy || !channel} onClick={event => { if (byPerson(event)) void inspect(); }}>{t("fk048.details")}</button></>)}
        {failed && <p role="alert">{t("common.error")}</p>}
        <button type="button" {...PERSON_ONLY} disabled={busy} onClick={close}>{t("common.cancel")}</button>
      </>}
    </section>
  </ActingContext.Provider>;
}
