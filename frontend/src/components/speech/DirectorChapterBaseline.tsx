import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { directorBaselineApi, type BaselineDiff, type BaselineChangeKind, type RowChange } from "../../lib/directorBaseline";
import { errorText } from "../../lib/voices";

const button = "rounded border border-[var(--color-border)] px-2 py-1 hover:border-[var(--color-accent)] disabled:opacity-50";

export default function DirectorChapterBaseline({ pid, chapters, onJump, onCompare, onJumpJoin, flush, refresh }: {
  pid: string; chapters: { id: string; title: string }[];
  onJump: (block: string) => void; onCompare: (block: string, baselineChapter: string) => void;
  onJumpJoin?: (left: string, right: string) => void; flush: () => Promise<void>; refresh?: unknown;
}) {
  const { t, i18n } = useTranslation();
  const [chapter, setChapter] = useState(chapters[0]?.id ?? "");
  const [report, setReport] = useState<BaselineDiff | null>(null);
  const [name, setName] = useState("");
  const [allowMissing, setAllowMissing] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [saved, setSaved] = useState(false);
  const requestId = useRef(0);
  const chapterId = chapters.some(item => item.id === chapter) ? chapter : chapters[0]?.id ?? "";
  const selected = chapters.find(item => item.id === chapterId);
  const number = useCallback((value: number) => new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 2 }).format(value), [i18n.language]);
  const clock = useCallback((value: number | null) => value == null ? "—" : new Intl.NumberFormat(i18n.language, { minimumIntegerDigits: 2, useGrouping: false }).format(Math.floor(value / 60)) + ":" +
    new Intl.NumberFormat(i18n.language, { minimumIntegerDigits: 2, useGrouping: false }).format(Math.floor(value % 60)) + "." +
    new Intl.NumberFormat(i18n.language, { minimumIntegerDigits: 3, useGrouping: false }).format(Math.round((value % 1) * 1000)), [i18n.language]);
  const load = useCallback(async () => {
    if (!chapterId) return;
    const request = ++requestId.current;
    try {
      const next = await directorBaselineApi.get(pid, chapterId);
      if (request === requestId.current) { setReport(next); setError(""); }
    }
    catch (e) { if (request === requestId.current) setError(errorText(e)); }
  }, [pid, chapterId]);
  useEffect(() => {
    let live = true;
    queueMicrotask(() => { if (live) void load(); });
    return () => { live = false; requestId.current += 1; };
  }, [load, refresh]);
  const save = async (replace: boolean) => {
    if (!report || !chapterId) return;
    setBusy(true); setError(""); setSaved(false);
    try {
      await flush();
      const updated = await directorBaselineApi.put(pid, chapterId, {
        name: name.trim() || selected?.title || t("directorBaseline.title"), replace, allow_missing: allowMissing,
        expected_revision: report.revision,
      });
      setReport(updated); setSaved(true);
    } catch (e) { setError(errorText(e)); await load(); }
    finally { setBusy(false); }
  };
  const beforeRows = new Map((report?.baseline?.rows ?? []).map(row => [row.block, row]));
  const nowRows = new Map((report?.current ?? []).map(row => [row.block, row]));
  const labels: Record<BaselineChangeKind, string> = {
    added: t("directorBaseline.added"), removed: t("directorBaseline.removed"), reordered: t("directorBaseline.reordered"),
    take: t("directorBaseline.take"), montage: t("directorBaseline.montage"), duration: t("directorBaseline.duration"),
    tempo: t("directorBaseline.tempo"), status: t("directorBaseline.status"),
  };
  const describe = (change: RowChange) => change.kinds.map(kind => labels[kind]).join(", ");
  const delta = (value: number | null) => value == null || Math.abs(value) < 0.0005 ? null : t("directorBaseline.secondsDelta", { sign: value > 0 ? "+" : "−", value: number(Math.abs(value)) });
  if (!chapters.length) return null;
  return <section aria-label={t("directorBaseline.title")} className="space-y-2 rounded border border-[var(--color-border)] p-2 text-xs">
    <div className="flex flex-wrap items-center gap-2">
      <strong>{t("directorBaseline.title")}</strong>
      <label className="flex items-center gap-1">{t("directorBaseline.chapter")}
        <select className={button} value={chapterId} onChange={event => { setReport(null); setChapter(event.target.value); setSaved(false); }} disabled={busy}>
          {chapters.map(item => <option key={item.id} value={item.id}>{item.title || item.id}</option>)}
        </select>
      </label>
      <input className="min-w-28 rounded border border-[var(--color-border)] px-2 py-1" value={name} onChange={event => setName(event.target.value)}
        placeholder={t("directorBaseline.namePlaceholder")} aria-label={t("directorBaseline.name")} disabled={busy} />
      <label className="flex items-center gap-1"><input type="checkbox" checked={allowMissing} onChange={event => setAllowMissing(event.target.checked)} disabled={busy} />{t("directorBaseline.allowMissing")}</label>
      {!report?.baseline ? <button title={t("hint.directorSaveBaseline")} className={button} onClick={() => void save(false)} disabled={busy || !report}>{t("directorBaseline.save")}</button> :
        <button title={t("hint.directorReplaceBaseline")} className={button} onClick={() => void save(true)} disabled={busy || !report}>{t("directorBaseline.replace")}</button>}
      {saved && <span role="status">{t("directorBaseline.saved")}</span>}
    </div>
    {error && <p role="alert" className="text-[var(--color-warn)]">{error}</p>}
    {report?.baseline && <p className="text-[var(--color-muted)]">{report.baseline.name || report.baseline.title} · {t("directorBaseline.current")} · {report.changes.length + report.shifts.length}</p>}
    {report?.baseline && !report.changes.length && !report.shifts.length && <p role="status">{t("directorBaseline.noChanges")}</p>}
    {report?.baseline && report.unavailable_audio.length > 0 && <p role="status" className="text-[var(--color-warn)]">{t("directorBaseline.baselineAudioUnavailable")}: {report.unavailable_audio.map(id => beforeRows.get(id)?.block ?? id).join(", ")}</p>}
    {report?.baseline && <div className="space-y-1">
      {report.changes.map(change => {
        const old = beforeRows.get(change.block); const current = nowRows.get(change.block);
        const isUnavailable = old?.take != null && !old.audio_available;
        return <div key={change.block} className="flex flex-wrap items-center gap-2 rounded bg-[var(--color-panel)] px-2 py-1">
          <span className="font-medium">{change.block}</span>
          <span>{describe(change) || t("directorBaseline.change")}</span>
          <span className="text-[var(--color-muted)]">{clock(old?.start ?? null)} → {clock(current?.start ?? null)}</span>
          {change.kinds.includes("take") && old?.take != null && current?.take != null && <span>{t("directorReview.referenceTake", { n: old.take })} → {current.take}</span>}
          {change.kinds.includes("montage") && old?.pause_ms !== current?.pause_ms && <span>{t("directorReview.explicit", { value: `${old?.pause_ms ?? 0} → ${current?.pause_ms ?? 0}` })}</span>}
          {change.kinds.includes("duration") && old?.duration != null && current?.duration != null && <span>{t("directorReview.seconds", { value: `${number(old.duration)} → ${number(current.duration)}` })}</span>}
          {change.kinds.includes("tempo") && old?.block_wpm != null && current?.block_wpm != null && <span>{t("directorReview.blockPace", { value: `${number(old.block_wpm)} → ${number(current.block_wpm)}` })}</span>}
          {delta(change.start_delta) && <span>{delta(change.start_delta)}</span>}
          {delta(change.end_delta) && <span>{delta(change.end_delta)}</span>}
          {isUnavailable && <span role="status" className="text-[var(--color-warn)]">{t("directorBaseline.baselineAudioUnavailable")}</span>}
          <button title={t("hint.directorOpenBlock")} className={button} onClick={() => onJump(change.block)}>{t("directorBaseline.openBlock")}</button>
          {old?.take != null && current?.take != null && <button title={t("hint.directorHearBaseline")} className={button} onClick={() => onCompare(change.block, chapterId)} disabled={!old.audio_available || isUnavailable}>{t("directorBaseline.listenBaseline")}</button>}
        </div>;
      })}
      {report.shifts.map((shift, index) => <div key={`${shift.first}:${shift.last}:${index}`} className="flex flex-wrap items-center gap-2 rounded bg-[var(--color-panel)] px-2 py-1">
        <span>{t("directorBaseline.shift", { first: shift.first, last: shift.last, count: shift.count, delta: number(shift.start_delta) })}</span>
        <button title={t("hint.directorOpenBlock")} className={button} onClick={() => onJump(shift.first)}>{t("directorBaseline.openBlock")}</button>
      </div>)}
      {onJumpJoin && report.changes.filter(change => change.kinds.includes("montage")).map(change => {
        const index = report.current.findIndex(item => item.block === change.block);
        const previous = index > 0 ? report.current[index - 1] : undefined;
        return previous && <button title={t("hint.directorOpenJoin")} key={`join:${change.block}`} className={button} onClick={() => onJumpJoin(previous.block, change.block)}>{t("directorBaseline.change")}: {change.block}</button>;
      })}
    </div>}
    {report && !report.baseline && <p className="text-[var(--color-muted)]">{t("directorBaseline.noBaseline")}</p>}
  </section>;
}
