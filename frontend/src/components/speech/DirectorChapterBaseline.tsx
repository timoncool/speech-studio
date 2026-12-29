import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ApiError } from "../../lib/api";
import { compareBaseline, listBaselines, saveBaseline, type Baseline, type Catalog, type Comparison } from "../../lib/directorBaseline";
import type { Chapter } from "../../lib/speech";

type Props = { pid: string; chapter: Chapter; refresh: unknown; onJump: (id: string) => void };
type Issue = "conflict" | "saveFailed" | "compareFailed";
const control = "rounded border border-[var(--color-border)] px-2 py-1 disabled:opacity-50";

function failure(error: unknown, issue: Issue): Issue {
  return error instanceof ApiError && ["baseline_changed", "snapshot_changed", "project_changed", "http_409"].includes(error.code)
    ? "conflict" : issue;
}

export default function DirectorChapterBaseline({ pid, chapter, refresh, onJump }: Props) {
  const { t, i18n } = useTranslation();
  const [reload, setReload] = useState(0);
  const [source, setSource] = useState({ pid, chapterId: chapter.id, refresh, reload });
  const [response, setResponse] = useState<{
    source: typeof source; catalog: Catalog | null; result: Comparison | null; issue: Issue | null;
  } | null>(null);
  const { catalog, result, issue } = response?.source === source ? response : { catalog: null, result: null, issue: null };
  const [name, setName] = useState("");
  const [selection, setSelection] = useState("");
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState<"save" | "compare" | null>(null);
  const generation = useRef(0);
  const pending = useRef(false);
  const title = chapter.title || chapter.id;
  const selected = catalog?.baselines.find(item => item.id === selection);
  const disabled = !catalog || !!busy || issue === "conflict" || refresh === undefined;

  if (source.pid !== pid || source.chapterId !== chapter.id || !Object.is(source.refresh, refresh) || source.reload !== reload) {
    setSource({ pid, chapterId: chapter.id, refresh, reload });
    setBusy(null);
    setConfirm(false);
    setResponse(null);
  }

  useLayoutEffect(() => {
    const ticket = ++generation.current;
    pending.current = false;
    if (source.refresh !== undefined) {
      listBaselines(source.pid, source.chapterId).then(data => {
        if (ticket !== generation.current) return;
        setResponse({ source, catalog: data, result: null, issue: null });
        setSelection(previous => data.baselines.some(item => item.id === previous) ? previous : data.baselines[0]?.id || "");
      }, error => {
        if (ticket === generation.current) {
          setResponse({ source, catalog: null, result: null, issue: failure(error, "compareFailed") });
        }
      });
    }
    return () => { generation.current = ticket + 1; };
  }, [source]);

  async function submit(action: "save" | "compare", target?: Baseline) {
    if (disabled || !catalog || pending.current) return;
    pending.current = true;
    const ticket = generation.current;
    setBusy(action);
    setResponse({ source, catalog, result: null, issue: null });
    setConfirm(false);
    try {
      if (action === "compare") {
        const comparison = await compareBaseline(pid, target!, catalog);
        if (ticket === generation.current) setResponse({ source, catalog, result: comparison, issue: null });
      } else {
        const { baseline, revision } = await saveBaseline(pid, chapter.id, target ? target.name : name.trim(), catalog, target);
        if (ticket !== generation.current) return;
        if (baseline.chapter !== chapter.id || baseline.snapshot !== catalog.snapshot ||
            (target && target.id !== baseline.id) || revision !== catalog.revision + 1) {
          throw new ApiError("invalid_response", "baseline");
        }
        const updated = { ...catalog, revision, baselines: target
          ? catalog.baselines.map(item => item.id === target.id ? baseline : item)
          : [...catalog.baselines, baseline] };
        setResponse({ source, catalog: updated, result: null, issue: null });
        setSelection(baseline.id);
        if (!target) setName("");
      }
    } catch (error) {
      if (ticket === generation.current) {
        setResponse({ source, catalog, result: null, issue: failure(error, action === "save" ? "saveFailed" : "compareFailed") });
      }
    } finally {
      if (ticket === generation.current) {
        pending.current = false;
        setBusy(null);
      }
    }
  }

  const number = new Intl.NumberFormat(i18n.language);
  const percent = new Intl.NumberFormat(i18n.language, { style: "percent", maximumFractionDigits: 2, signDisplay: "exceptZero" });
  const range = (side: "sourceRange" | "currentRange", [start, end]: [number, number]) =>
    t(`directorBaselineUi.${side}`, { start: number.format(start + 1), end: number.format(end) });
  const targets = new Map(result?.blocks.map(block => [block.after?.index, block.id]));
  const jump = (id: string) => <button type="button" className={control} onClick={() => onJump(id)}>
    {t("directorBaselineUi.jumpToRange")}
  </button>;

  return <section aria-label={t("directorBaselineUi.heading")} className="space-y-1">
    <div className="flex flex-wrap items-center gap-2">
      <strong>{t("directorBaselineUi.heading")}</strong>
      <span>{title}</span>
      <input className={control} aria-label={t("directorBaselineUi.snapshotName")} placeholder={t("directorBaselineUi.snapshotName")}
        value={name} disabled={!!busy || confirm} onChange={event => setName(event.target.value)} />
      <button type="button" className={control} disabled={disabled || !name.trim() || confirm} onClick={() => void submit("save")}>
        {t("directorBaselineUi.createSnapshot")}
      </button>
      <button type="button" className={control} disabled={!!busy || refresh === undefined || (!catalog && !issue)}
        onClick={() => setReload(value => value + 1)}>{t("directorBaselineUi.reloadSnapshots")}</button>
    </div>
    {catalog && selected && <div className="flex flex-wrap items-center gap-2">
      <select className={control} aria-label={t("directorBaselineUi.heading")} disabled={disabled}
        value={selection} onChange={event => {
          setSelection(event.target.value);
          setConfirm(false);
          setResponse({ source, catalog, result: null, issue });
        }}>
        {catalog.baselines.map(item => <option key={item.id} value={item.id}>{item.name} · {number.format(item.baseline_revision)}</option>)}
      </select>
      <span>{t(selected.snapshot === catalog.snapshot ? "directorBaselineUi.currentSnapshot" : "directorBaselineUi.outdatedSnapshot")}</span>
      {confirm ? <>
        <button type="button" className={control} disabled={disabled} onClick={() => void submit("save", selected)}>
          {t("directorBaselineUi.confirmReplace", { name: selected.name, chapter: title })}
        </button>
        <button type="button" className={control} onClick={() => setConfirm(false)}>{t("common.cancel")}</button>
      </> : <>
        <button type="button" className={control} disabled={disabled} onClick={() => setConfirm(true)}>{t("directorBaselineUi.replaceSnapshot")}</button>
        <button type="button" className={control} disabled={disabled} onClick={() => void submit("compare", selected)}>{t("directorBaselineUi.compareSnapshot")}</button>
      </>}
    </div>}
    {busy === "save" && <p role="status">{t("directorBaselineUi.savingSnapshot")}</p>}
    {issue && <p role="alert">{t(`directorBaselineUi.${issue}`)}</p>}
    {result && <div className="max-h-40 overflow-auto">
      {result.moves.map(({ before, after }) => {
        const id = targets.get(after[0]);
        return <div key={after[0]} className="flex flex-wrap items-center gap-2">
          <strong>{t("directorBaselineUi.moved")}</strong>
          <span>{range("sourceRange", before)}</span>
          <span>{range("currentRange", after)}</span>
          {id && jump(id)}
        </div>;
      })}
      {!result.blocks.length && t("directorBaselineUi.unchanged")}
      {result.blocks.map(({ id, kind, before, after }) => {
        const missing = before?.source === "missing" || after?.source === "missing";
        const changed = before?.source === "changed" || after?.source === "changed";
        const delta = before?.source === "available" && after?.source === "available" &&
          before.wpm !== null && before.wpm > 0 && after.wpm !== null && after.wpm > 0
          ? after.wpm / before.wpm - 1 : null;
        return <div key={id} className="flex flex-wrap items-center gap-2">
          <span>{t(`directorBaselineUi.${kind}`)}</span>
          {before && <span>{range("sourceRange", [before.index, before.index + 1])}</span>}
          {after && <span>{range("currentRange", [after.index, after.index + 1])}</span>}
          {missing && <span>{t("directorBaselineUi.missingAudio")}</span>}
          {changed && <span>{t("directorBaselineUi.changedAudio")}</span>}
          {!missing && !changed && (delta === null ? t("directorBaselineUi.metricUnavailable")
            : t("directorBaselineUi.tempoDelta", { percent: percent.format(delta) }))}
          {after && jump(id)}
        </div>;
      })}
    </div>}
  </section>;
}
