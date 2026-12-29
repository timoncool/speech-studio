import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { review } from "../../lib/directorReview";
import { replacements, type ProposalDialog } from "../../lib/editProposal";
import { isCloudEngine } from "../../lib/engines";
import { planAudition, renderAudition, scenesOf, validateResult, type Planned } from "../../lib/ensembleCast";
import { useEscapeLayer } from "../../lib/escape";
import { followJob } from "../../lib/followJob";
import { activeTake, engineOf, fxOf, speechApi, type Block } from "../../lib/speech";
import { errorText } from "../../lib/voices";

const button = "rounded-lg border border-[var(--color-border)] px-3 py-2 hover:border-[var(--color-accent)] disabled:opacity-40";

export default function EditProposal(props: ProposalDialog) {
  const { plan, project, groups, close } = props;
  const { t, i18n } = useTranslation();
  const dialog = useRef<HTMLDialogElement>(null);
  const latest = useRef(props);
  const request = useRef<AbortController | null>(null);
  const [excluded, setExcluded] = useState(new Set<number>());
  const [preview, setPreview] = useState<{ snapshot: string; planned: Planned; files?: Map<string, string> } | null>(null);
  const [problem, setProblem] = useState("");
  const [busy, setBusy] = useState(false);
  const [saving, setSaving] = useState(false);
  const changes = replacements(groups, excluded);
  const local = groups.every(({ block }) => !changes.has(block.id) || !isCloudEngine(engineOf(project, block)));
  const number = (value: number) => value.toLocaleString(i18n.language);
  const stale = t("speech.changedElsewhere");
  useLayoutEffect(() => { latest.current = props; });
  useEscapeLayer(() => { if (!saving) close(); });
  useLayoutEffect(() => {
    const modal = dialog.current!;
    const focus = document.activeElement;
    modal.showModal();
    return () => {
      request.current?.abort();
      modal.close();
      if (focus instanceof HTMLElement && focus.isConnected) focus.focus({ preventScroll: true });
    };
  }, []);

  function resetPreview() {
    request.current?.abort();
    request.current = null;
    setPreview(null);
    setBusy(false);
    setProblem("");
  }

  async function audition() {
    if (request.current || !changes.size || !local) return;
    const controller = new AbortController();
    const { signal } = controller;
    request.current = controller;
    setBusy(true);
    setProblem("");
    const check = () => {
      signal.throwIfAborted();
      if (!latest.current.current()) throw new Error(stale);
    };
    try {
      check();
      const report = await review(props.pid, { ids: [...changes.keys()] }, 10);
      check();
      if (!report.snapshot || report.revision !== plan.base_rev || (preview && report.snapshot !== preview.snapshot)) {
        throw new Error(stale);
      }
      if (!preview) {
        const planned = await planAudition(props.pid, report.snapshot, {
          scenes: scenesOf(project, new Set(changes.keys())), cast: {}, preview_text: Object.fromEntries(changes),
        });
        check();
        if (validateResult(planned.input, planned.result).some(item => item.reason)) throw new Error(t("idea16.unavailable"));
        setPreview({ snapshot: report.snapshot, planned });
      } else {
        const { job_id } = await renderAudition(props.pid, report.snapshot, preview.planned);
        check();
        if (typeof job_id !== "string" || !job_id.trim()) throw new Error(t("idea16.unavailable"));
        const result = await followJob(job_id, "synth", { signal });
        check();
        const items = validateResult(preview.planned.input, result, preview.planned.result.plan_id);
        setPreview({ ...preview, files: new Map(items.map(item => [item.block_id, item.file!])) });
      }
    } catch (error) {
      if (!signal.aborted) {
        setPreview(null);
        setProblem(errorText(error));
      }
    } finally {
      if (request.current === controller) {
        request.current = null;
        setBusy(false);
      }
    }
  }

  async function applySelectedEdits() {
    setSaving(true);
    setProblem("");
    try {
      await props.apply(excluded);
    } catch (error) {
      setProblem(props.current() ? errorText(error) : stale);
      setSaving(false);
    }
  }

  function context(block?: Block) {
    return block && !block.hidden && <p className="text-[var(--color-muted)] whitespace-pre-wrap">{block.speaker}: {block.text}</p>;
  }

  return <dialog ref={dialog} aria-modal="true" aria-labelledby="proposal-title" data-mcp-secret="proposal"
    onCancel={event => { event.preventDefault(); if (!saving) close(); }}
    className="m-auto w-[min(94vw,760px)] max-h-[92dvh] overflow-auto rounded-xl glass-panel text-[var(--color-text)] backdrop:bg-[var(--scrim)]">
    <div className="flex max-h-[90dvh] flex-col text-[13px] wrap-anywhere">
      <header className="p-3">
        <h2 id="proposal-title" className="font-semibold">{t("idea16.title", { n: number(plan.edits.length - excluded.size), blocks: number(changes.size) })}</h2>
        <p>{t("idea16.effects")}</p>
      </header>
      <div tabIndex={0} className="min-h-16 overflow-y-auto px-3 space-y-4">
        {groups.map(({ block, previous, next, changes: edits }) => {
          const take = activeTake(block);
          const file = preview?.files?.get(block.id);
          return <section key={block.id} className="rounded-lg border border-[var(--color-border)] p-3 space-y-2">
            {context(previous)}
            <h3 className="font-semibold">{block.speaker} · {t("idea16.takes", { n: number(block.takes.length) })}</h3>
            {[...edits].reverse().map(change => <label key={change.index} className="flex gap-2 items-start whitespace-pre-wrap">
              <input type="checkbox" disabled={saving} checked={!excluded.has(change.index)} onChange={() => {
                resetPreview();
                const selection = new Set(excluded);
                if (!selection.delete(change.index)) selection.add(change.index);
                setExcluded(selection);
              }} />
              <span>{number(change.start)}–{number(change.end)}: <del>{change.before}</del> → <ins>{change.after || t("idea16.remove")}</ins></span>
            </label>)}
            <div className="grid sm:grid-cols-2 gap-3">
              <div className="min-w-0">
                <strong>{t("idea16.original")}</strong>
                <p className="whitespace-pre-wrap">{block.text}</p>
                {take && <audio controls preload="none" aria-label={t("idea16.recording")} className="w-full"
                  onError={() => setProblem(t("idea01.audioError"))}
                  src={speechApi.takeUrl(props.pid, take.file, fxOf(project, block), block.mix, take.cut, project.settings.loudness)} />}
              </div>
              <div className="min-w-0">
                <strong>{t("idea16.changed")}</strong>
                <p className="whitespace-pre-wrap">{changes.get(block.id) ?? block.text}</p>
                {file && <audio controls preload="none" aria-label={t("idea16.changed")} className="w-full"
                  onError={() => setProblem(t("idea01.audioError"))} src={speechApi.tryUrl(props.pid, file)} />}
              </div>
            </div>
            {context(next)}
          </section>;
        })}
      </div>
      <footer className="p-3 space-y-2 border-t border-[var(--color-border)]">
        {problem && <p role="alert" className="max-h-24 overflow-auto text-[var(--color-warn)]">{problem}</p>}
        <p role="status">{saving ? t("speech.saving") : busy ? t("status.working") : preview && !preview.files
          ? t("idea01.summary", { n: number(preview.planned.result.missing), seconds: preview.planned.result.estimate_seconds === undefined
            ? t("idea01.unknown") : number(preview.planned.result.estimate_seconds) })
          : !preview && changes.size > 0 && t("idea16.unavailable")}</p>
        <div className="flex gap-2 flex-wrap justify-end">
          {!preview?.files && <button type="button" className={button} disabled={!local || busy || saving || !changes.size}
            onClick={event => { if (event.nativeEvent.isTrusted) void audition(); }}>{t(preview ? "idea01.render" : "idea01.plan")}</button>}
          <button type="button" className={button} disabled={saving} onClick={close}>{t("common.cancel")}</button>
          <button type="button" data-mcp-secret="proposal-apply" disabled={saving || busy || !changes.size}
            className={`${button} bg-[var(--color-accent)] text-[var(--color-on-accent)]`}
            onClick={event => { if (event.nativeEvent.isTrusted) void applySelectedEdits(); }}>{t("idea16.apply")}</button>
        </div>
      </footer>
    </div>
  </dialog>;
}
