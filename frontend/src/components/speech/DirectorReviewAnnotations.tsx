import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { DirectorReport } from "../../lib/directorReview";
import { directorAnnotationsApi, type DirectorAnnotationsPayload, type DirectorIssueRule, type DirectorIssueStatus, type TempoMark, type TempoMarkInvalidReason, type TempoMarkKind } from "../../lib/directorAnnotations";
import { errorText } from "../../lib/voices";
import { reviewButton } from "./directorReviewUi";

type Props = {
  pid: string; report: DirectorReport | null; annotations: DirectorAnnotationsPayload;
  onChanged: () => void | Promise<void>; onJump: (block: string) => void; onPlay: (block: string) => void;
  onPlayJoin?: (left: string, right: string) => void;
  onCompare: (block: string) => void;
};

const emptyMark = (): TempoMark => ({
  id: crypto.randomUUID(), chapter: "", start_block: "", end_block: "", kind: "note", comment: "",
  min_wpm: null, max_wpm: null, reference_block: null, reference_take: null, join_left: null, join_right: null, invalid_reason: null,
});
const kindKey = { tempo: "directorAnnotations.issue_tempo", qc: "directorAnnotations.issue_qc", join: "directorAnnotations.issue_join" } as const;
const statusKey = { open: "directorAnnotations.status_open", needs_review: "directorAnnotations.status_needs_review", accepted: "directorAnnotations.status_accepted", fix: "directorAnnotations.status_fix", closed: "directorAnnotations.status_closed" } as const;
type RuleTranslationKey = "directorAnnotations.rule_tempo" | "directorAnnotations.rule_qc" | "directorAnnotations.rule_join_pause" | "directorAnnotations.rule_join_overlap" | "directorReview.paceJump";
const ruleKey: Record<DirectorIssueRule, RuleTranslationKey> = {
  tempo: "directorAnnotations.rule_tempo", qc: "directorAnnotations.rule_qc",
  join_pace: "directorReview.paceJump",
  join_pause_heuristic: "directorAnnotations.rule_join_pause", join_pause_jev: "directorAnnotations.rule_join_pause",
  join_overlap_heuristic: "directorAnnotations.rule_join_overlap", join_overlap_jev: "directorAnnotations.rule_join_overlap",
};
const markKey: Record<TempoMarkKind, `directorAnnotations.mark_${TempoMarkKind}`> = {
  slow_down: "directorAnnotations.mark_slow_down", build: "directorAnnotations.mark_build",
  pause_before_climax: "directorAnnotations.mark_pause_before_climax", note: "directorAnnotations.mark_note",
};
const invalidKey: Record<TempoMarkInvalidReason, `directorAnnotations.invalid_${TempoMarkInvalidReason}`> = {
  boundary_missing: "directorAnnotations.invalid_boundary_missing", boundary_changed: "directorAnnotations.invalid_boundary_changed",
  reference_changed: "directorAnnotations.invalid_reference_changed", join_required: "directorAnnotations.invalid_join_required",
  join_changed: "directorAnnotations.invalid_join_changed",
};

export default function DirectorReviewAnnotations({ pid, report, annotations, onChanged, onJump, onPlay, onPlayJoin, onCompare }: Props) {
  const { t, i18n } = useTranslation();
  const [filter, setFilter] = useState<"active" | "all" | DirectorIssueStatus>("active");
  const [kindFilter, setKindFilter] = useState<"all" | "tempo" | "qc" | "join">("all");
  const [chapterFilter, setChapterFilter] = useState("all");
  const [speakerFilter, setSpeakerFilter] = useState("all");
  const [selectedId, setSelectedId] = useState("");
  const [remarkDraft, setRemarkDraft] = useState<{ id: string; text: string } | null>(null);
  const [mark, setMark] = useState<TempoMark>(() => emptyMark());
  const [editingMark, setEditingMark] = useState(false);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const rows = report?.blocks ?? [];
  const issues = useMemo(() => {
    const selected = (filter === "active" ? annotations.issues.filter(item => item.status === "open" || item.status === "needs_review") :
      filter === "all" ? annotations.issues : annotations.issues.filter(item => item.status === filter))
      .filter(item => kindFilter === "all" || item.kind === kindFilter)
      .filter(item => chapterFilter === "all" || item.chapter === chapterFilter)
      .filter(item => speakerFilter === "all" || item.speaker === speakerFilter);
    const positions = new Map(report?.blocks?.map((row, i) => [row.block, { start: row.start ?? Number.POSITIVE_INFINITY, order: i }]));
    const position = (blocks: string[]) => positions.get(blocks.at(-1) ?? "") ?? { start: Number.POSITIVE_INFINITY, order: Number.MAX_SAFE_INTEGER };
    return selected.sort((a, b) => {
      const left = position(a.blocks); const right = position(b.blocks);
      return left.start - right.start || left.order - right.order || (a.blocks.at(-1) ?? "").localeCompare(b.blocks.at(-1) ?? "") || a.last_seen - b.last_seen || a.id.localeCompare(b.id);
    });
  }, [annotations.issues, chapterFilter, filter, kindFilter, report?.blocks, speakerFilter]);
  const selectedIssue = issues.find(issue => issue.id === selectedId) ?? issues[0];
  const remark = selectedIssue && remarkDraft?.id === selectedIssue.id ? remarkDraft.text : selectedIssue?.remark ?? "";

  const run = async (action: () => Promise<unknown>) => {
    setBusy(true);
    setProblem("");
    try { await action(); await onChanged(); }
    catch (error) { setProblem(errorText(error)); }
    finally { setBusy(false); }
  };

  const chooseStart = (block: string) => {
    const row = rows.find(item => item.block === block);
    setMark(current => ({ ...current, start_block: block,
      end_block: current.end_block && rows.find(item => item.block === current.end_block)?.chapter === row?.chapter ? current.end_block : block,
      chapter: row?.chapter ?? current.chapter }));
  };
  const saveMark = () => void run(async () => {
    await directorAnnotationsApi.putMark(pid, {
      ...mark,
      chapter: mark.chapter || rows.find(row => row.block === mark.start_block)?.chapter || "",
      min_wpm: mark.min_wpm == null || Number.isNaN(mark.min_wpm) ? null : mark.min_wpm,
      max_wpm: mark.max_wpm == null || Number.isNaN(mark.max_wpm) ? null : mark.max_wpm,
      reference_block: mark.reference_block || null,
      reference_take: mark.reference_take == null || Number.isNaN(mark.reference_take) ? null : mark.reference_take,
    });
    setEditingMark(false);
  });
  const saveDecision = (status: "open" | "accepted" | "fix") => {
    if (!selectedIssue) return;
    void run(() => directorAnnotationsApi.decide(pid, selectedIssue, status, remark));
  };

  const chapterRows = rows.filter(row => row.chapter === mark.chapter || !mark.chapter);
  const chapters = [...new Set(annotations.issues.map(issue => issue.chapter).filter(Boolean))];
  const speakers = [...new Set(annotations.issues.map(issue => issue.speaker).filter(Boolean))];
  const activeStatuses = annotations.issues.filter(issue => issue.status === "open" || issue.status === "needs_review").length;
  return <section className="space-y-2 rounded border border-[var(--color-border)] p-2 text-xs" aria-label={t("directorAnnotations.title")}>
    <div className="flex flex-wrap items-center justify-between gap-2">
      <h3 className="font-medium">{t("directorAnnotations.title")}</h3>
      <button title={t("hint.directorAddMark")} type="button" className={reviewButton} onClick={() => { setMark(emptyMark()); setEditingMark(true); }} disabled={busy}>{t("directorAnnotations.addMark")}</button>
    </div>

    <section className="space-y-2" aria-label={t("directorAnnotations.queue")}>
      <div className="flex flex-wrap items-center gap-2">
        <strong>{t("directorAnnotations.queue")}</strong>
        <span>{t("directorAnnotations.activeCount", { count: activeStatuses })}</span>
        <label>{t("directorAnnotations.filter")}{" "}
          <select className={reviewButton} value={filter} onChange={event => setFilter(event.target.value as typeof filter)}>
            <option value="active">{t("directorAnnotations.active")}</option>
            <option value="all">{t("directorAnnotations.all")}</option>
            <option value="open">{t("directorAnnotations.status_open")}</option>
            <option value="needs_review">{t("directorAnnotations.status_needs_review")}</option>
            <option value="accepted">{t("directorAnnotations.accepted")}</option>
            <option value="fix">{t("directorAnnotations.fix")}</option>
            <option value="closed">{t("directorAnnotations.closed")}</option>
          </select>
        </label>
        <label>{t("directorAnnotations.typeFilter")}{" "}<select className={reviewButton} value={kindFilter} onChange={event => setKindFilter(event.target.value as typeof kindFilter)}>
          <option value="all">{t("directorAnnotations.all")}</option><option value="tempo">{t("directorAnnotations.issue_tempo")}</option><option value="qc">{t("directorAnnotations.issue_qc")}</option><option value="join">{t("directorAnnotations.issue_join")}</option>
        </select></label>
        <label>{t("directorAnnotations.chapterFilter")}{" "}<select className={reviewButton} value={chapterFilter} onChange={event => setChapterFilter(event.target.value)}>
          <option value="all">{t("directorAnnotations.all")}</option>{chapters.map(chapter => <option key={chapter} value={chapter}>{chapter}</option>)}
        </select></label>
        <label>{t("directorAnnotations.speakerFilter")}{" "}<select className={reviewButton} value={speakerFilter} onChange={event => setSpeakerFilter(event.target.value)}>
          <option value="all">{t("directorAnnotations.all")}</option>{speakers.map(speaker => <option key={speaker} value={speaker}>{speaker}</option>)}
        </select></label>
        {issues.length > 0 && <button title={t("hint.directorNextIssue")} type="button" className={reviewButton} onClick={() => {
          const index = issues.findIndex(issue => issue.id === selectedIssue?.id);
          const next = issues[(index + 1) % issues.length];
          setSelectedId(next.id); setRemarkDraft({ id: next.id, text: next.remark });
        }}>{t("directorAnnotations.next")}</button>}
      </div>
      {issues.length === 0 ? <p>{t("directorAnnotations.emptyQueue")}</p> : <div className="grid gap-2 lg:grid-cols-[minmax(12rem,0.8fr)_minmax(15rem,1.2fr)]">
        <ul className="max-h-48 space-y-1 overflow-auto">
          {issues.map((issue, index) => <li key={issue.id}>
            {(index === 0 || issues[index - 1].blocks.at(-1) !== issue.blocks.at(-1)) && <h4 className="px-1 pt-1 font-medium">{t("directorAnnotations.anchor")}: {issue.blocks.at(-1)}</h4>}
            <button title={t("hint.directorSelectIssue")} type="button" className={`${reviewButton} w-full text-left ${issue.id === selectedIssue?.id ? "border-[var(--color-accent)]" : ""}`} onClick={() => { setSelectedId(issue.id); setRemarkDraft({ id: issue.id, text: issue.remark }); }}>
              {t(kindKey[issue.kind])} · {t(ruleKey[issue.rule])}
              {issue.details.source === "jev" ? ` · ${t("directorAnnotations.source_jev")}` : issue.details.source === "heuristic" ? ` · ${t("directorAnnotations.source_heuristic")}` : null} · {t(statusKey[issue.status])}
            </button>
          </li>)}
        </ul>
        {selectedIssue && <article className="space-y-2 rounded border border-[var(--color-border)] p-2">
          <p>{t(kindKey[selectedIssue.kind])} · {t(statusKey[selectedIssue.status])}</p>
          {selectedIssue.details.gap != null && <p>{t("directorAnnotations.gapValue", { value: new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 2 }).format(selectedIssue.details.gap) })}</p>}
          {selectedIssue.details.pace && <p>{t("directorReview.paceChange", {
            before: new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 1 }).format(selectedIssue.details.pace.before_wpm),
            after: new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 1 }).format(selectedIssue.details.pace.after_wpm),
            change: new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 1 }).format(selectedIssue.details.pace.change_pct),
          })}</p>}
          <div className="flex flex-wrap gap-1.5">
            <button title={t("hint.directorOpenBlock")} type="button" className={reviewButton} onClick={() => onJump(selectedIssue.blocks.at(-1) ?? selectedIssue.blocks[0])}>{t("directorAnnotations.open")}</button>
            <button title={t("hint.directorPlayBlock")} type="button" className={reviewButton} onClick={() => onPlay(selectedIssue.blocks.at(-1) ?? selectedIssue.blocks[0])}>{t("directorReview.playBlock")}</button>
            {selectedIssue.kind === "join" && selectedIssue.blocks.length > 1 &&
              <button title={t("hint.directorPlayJoin")} type="button" className={reviewButton} onClick={() => onPlayJoin?.(selectedIssue.blocks[0], selectedIssue.blocks[1])} disabled={!onPlayJoin}>{t("directorAnnotations.relisten")}</button>}
            <button title={t("hint.directorOpenCompare")} type="button" className={reviewButton} onClick={() => onCompare(selectedIssue.blocks.at(-1) ?? selectedIssue.blocks[0])}>{t("directorReview.compare")}</button>
          </div>
          <label className="block">{t("directorAnnotations.remark")}
            <textarea className="mt-1 w-full rounded border border-[var(--color-border)] bg-transparent p-1" rows={2} value={remark} onChange={event => setRemarkDraft({ id: selectedIssue.id, text: event.target.value })} />
          </label>
          <div className="flex flex-wrap gap-1.5">
            <button title={t("hint.directorAcceptIssue")} type="button" className={reviewButton} onClick={() => saveDecision("accepted")} disabled={busy || report?.stale}>{t("directorAnnotations.accept")}</button>
            <button title={t("hint.directorFixIssue")} type="button" className={reviewButton} onClick={() => saveDecision("fix")} disabled={busy || report?.stale}>{t("directorAnnotations.fix")}</button>
            {(selectedIssue.status === "accepted" || selectedIssue.status === "fix") && <button title={t("hint.directorReopenIssue")} type="button" className={reviewButton} onClick={() => saveDecision("open")} disabled={busy || report?.stale}>{t("directorAnnotations.reopen")}</button>}
          </div>
        </article>}
      </div>}
    </section>

    {annotations.marks.length > 0 && <section className="space-y-1" aria-label={t("directorAnnotations.marks")}>
      <strong>{t("directorAnnotations.marks")}</strong>
      <ul className="space-y-1">{annotations.marks.map(item => <li key={item.id} className="flex flex-wrap items-center gap-2 rounded border border-[var(--color-border)] p-1.5">
        <span>{t(markKey[item.kind])} · {item.start_block} → {item.end_block}{item.comment ? ` · ${item.comment}` : ""}</span>
        {item.invalid_reason && <span role="status" className="text-[var(--color-warn)]">{t("directorAnnotations.invalidMark")}: {t(invalidKey[item.invalid_reason])}</span>}
        <button title={t("hint.directorEditMark")} type="button" className={reviewButton} onClick={() => { setMark(item); setEditingMark(true); }}>{t("directorAnnotations.editMark")}</button>
        <button title={t("hint.directorDeleteMark")} type="button" className={reviewButton} disabled={busy} onClick={() => void run(() => directorAnnotationsApi.deleteMark(pid, item.id))}>{t("directorAnnotations.deleteMark")}</button>
      </li>)}</ul>
    </section>}

    {editingMark && <section className="space-y-2 rounded border border-[var(--color-border)] p-2" aria-label={t("directorAnnotations.editMark")}>
      <div className="grid gap-2 sm:grid-cols-2">
        <label>{t("directorAnnotations.markType")}{" "}
          <select className={reviewButton} value={mark.kind} onChange={event => setMark(current => ({ ...current, kind: event.target.value as TempoMarkKind }))}>
            {(["slow_down", "build", "pause_before_climax", "note"] as const).map(kind => <option key={kind} value={kind}>{t(`directorAnnotations.mark_${kind}`)}</option>)}
          </select>
        </label>
        <label>{t("directorAnnotations.startBlock")}{" "}
          <select className={reviewButton} value={mark.start_block} onChange={event => chooseStart(event.target.value)}>
            <option value="">{t("directorAnnotations.chooseBlock")}</option>
            {rows.map(row => <option key={row.block} value={row.block}>{row.speaker} · {row.block}</option>)}
          </select>
        </label>
        <label>{t("directorAnnotations.endBlock")}{" "}
          <select className={reviewButton} value={mark.end_block} onChange={event => setMark(current => ({ ...current, end_block: event.target.value }))}>
            <option value="">{t("directorAnnotations.chooseBlock")}</option>
            {chapterRows.map(row => <option key={row.block} value={row.block}>{row.speaker} · {row.block}</option>)}
          </select>
        </label>
        {mark.kind === "pause_before_climax" && <label>{t("directorAnnotations.pauseBoundary")}{" "}
          <select className={reviewButton} value={mark.join_left ?? ""} onChange={event => {
            const index = chapterRows.findIndex(row => row.block === event.target.value);
            setMark(current => ({ ...current, join_left: event.target.value || null, join_right: index >= 0 ? chapterRows[index + 1]?.block ?? null : null }));
          }}>
            <option value="">{t("directorAnnotations.chooseJoin")}</option>{chapterRows.slice(0, -1).map((row, index) => <option key={row.block} value={row.block}>{row.block} → {chapterRows[index + 1].block}</option>)}
          </select>
        </label>}
        <label>{t("directorAnnotations.minWpm")}{" "}<input className="w-20 rounded border border-[var(--color-border)] bg-transparent px-1" type="number" min={0} value={mark.min_wpm ?? ""} onChange={event => setMark(current => ({ ...current, min_wpm: event.target.value === "" ? null : Number(event.target.value) }))} /></label>
        <label>{t("directorAnnotations.maxWpm")}{" "}<input className="w-20 rounded border border-[var(--color-border)] bg-transparent px-1" type="number" min={0} value={mark.max_wpm ?? ""} onChange={event => setMark(current => ({ ...current, max_wpm: event.target.value === "" ? null : Number(event.target.value) }))} /></label>
        <label>{t("directorAnnotations.referenceBlock")}{" "}
          <select className={reviewButton} value={mark.reference_block ?? ""} onChange={event => {
            const row = rows.find(item => item.block === event.target.value);
            setMark(current => ({ ...current, reference_block: event.target.value || null, reference_take: row?.take ?? null }));
          }}>
            <option value="">{t("directorAnnotations.noReference")}</option>
            {rows.filter(row => row.approved_take != null).map(row => <option key={row.block} value={row.block}>{row.block} · {t("directorAnnotations.take", { take: row.approved_take })}</option>)}
          </select>
        </label>
      </div>
      <label className="block">{t("directorAnnotations.comment")}
        <textarea className="mt-1 w-full rounded border border-[var(--color-border)] bg-transparent p-1" rows={2} value={mark.comment} onChange={event => setMark(current => ({ ...current, comment: event.target.value }))} />
      </label>
      <div className="flex gap-1.5">
        <button title={t("hint.directorSaveMark")} type="button" className={reviewButton} onClick={saveMark} disabled={busy || !mark.start_block || !mark.end_block}>{t("directorAnnotations.saveMark")}</button>
        <button title={t("hint.directorDiscardMark")} type="button" className={reviewButton} onClick={() => setEditingMark(false)} disabled={busy}>{t("audioTools.cancel")}</button>
      </div>
    </section>}
    {problem && <p role="alert" className="text-[var(--color-warn)]">{problem}</p>}
  </section>;
}
