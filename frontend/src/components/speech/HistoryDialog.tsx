import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { History, Loader2, Pause, Play, RotateCcw, X } from "lucide-react";
import { speechApi, type HistoryTake } from "../../lib/speech";
import { errorText } from "../../lib/voices";
import { useEngines, voiceName } from "../../lib/engines";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { Tip } from "../Hint";
import { useHistoricalTakes } from "../../lib/performance/useHistoricalTakes";
import type { EditorModel } from "./ProjectEditor";

type Sort = "created" | "duration" | "rtf";

export type TakeAccess = { reason: string; managed?: boolean; open?: (button: HTMLButtonElement) => void };

export function TakeProtection({ access, n }: { access: TakeAccess; n: number }) {
  const { t } = useTranslation();
  return <div className="text-[11px] text-[var(--color-muted)]">
    <span>{t("fk019.take", { n })} · {access.reason}</span>
    {access.managed && <>
      <button type="button" data-author-unlink="" disabled={!access.open}
        onClick={event => access.open?.(event.currentTarget)}
        className="mx-1 rounded border border-[var(--color-border)] px-2 py-1 hover:border-[var(--color-accent)] disabled:opacity-50">
        {t("fk019.detach")}
      </button>
      {!access.open && <span>{t("fk019.noLease")}</span>}
    </>}
  </div>;
}

/** Every take of the project with the parameters it was made with; play one or voice its block again with the same seed. */
export default function HistoryDialog({ pid, level, access, canAssign, onRepeat, onClose, editor }: {
  editor?: Pick<EditorModel, "pid" | "blocks" | "conflict"> & {
    actions: (block: EditorModel["blocks"][number]) => { setText: (text: string) => void };
  };
  pid: string; level: string; access: (row: HistoryTake) => TakeAccess | null;
  canAssign: (id: string) => boolean; onRepeat: (row: HistoryTake) => void; onClose: () => void;
}) {
  const { t, i18n } = useTranslation();
  const dialog = useRef<HTMLDivElement>(null);
  useEscapeLayer(onClose, true, true, dialog);
  const [preview, setPreview] = useState<HistoryTake | null>(null);
  const engines = useEngines();
  const [takes, setTakes] = useState<HistoryTake[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [sort, setSort] = useState<Sort>("created");
  const [playing, setPlaying] = useState<string | null>(null);
  const audio = useRef<HTMLAudioElement | null>(null);
  const history = useHistoricalTakes(pid);
  useEffect(() => {
    let current = true;
    speechApi.history(pid).then(r => { if (current) setTakes(r.takes); },
      (e: unknown) => { if (current) setError(errorText(e)); });
    return () => { current = false; audio.current?.pause(); audio.current = null; };
  }, [pid]);
  const rows = useMemo(() => [...(takes ?? [])].sort((a, b) => b[sort] - a[sort]), [takes, sort]);
  const selected = preview?.pid === pid ? preview : null;
  const block = selected && editor?.pid === pid ? editor.blocks.find(item => item.id === selected.block) : undefined;
  const active = selected && rows.find(row => row.pid === pid && row.block === selected.block && row.active);
  const canRestore = selected && editor && block && !editor.conflict && !block.hidden && block.review !== "approved"
    && selected.text.trim() && block.text !== selected.text && !access(selected) && canAssign(block.id);
  const stop = () => {
    audio.current?.pause();
    audio.current = null;
    setPlaying(null);
  };
  const play = (r: HistoryTake) => {
    history.stop();
    const key = `${r.block}-${r.n}`;
    stop();
    if (playing === key) return;
    const url = speechApi.takeUrl(pid, r.file, null, undefined, null, level);
    const a = new Audio(`${url}${url.includes("?") ? "&" : "?"}n=${r.n}`);
    audio.current = a;
    a.onended = () => { if (audio.current === a) stop(); };
    a.play().then(() => { if (audio.current === a) setPlaying(key); },
      (e: unknown) => { if (audio.current === a) setError(errorText(e)); });
  };
  const head = (key: Sort, label: string) => (
    <th className="px-2 py-1 font-medium text-right">
      <button onClick={() => setSort(key)} className={sort === key ? "text-[var(--color-accent)]" : "hover:text-[var(--color-text)]"}>{label}</button>
    </th>
  );
  return (
    <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade" onClick={onClose}>
      <div ref={dialog} role="dialog" aria-modal="true" aria-labelledby="hist-title" className="w-[min(96vw,1040px)] h-[min(88vh,720px)] flex flex-col rounded-xl glass-panel anim-pop wrap-anywhere" onClick={(e) => e.stopPropagation()}>
        <div className="flex items-center gap-3 px-5 pt-4 pb-3 border-b border-[var(--color-border)]">
          <History size={16} className="text-[var(--color-accent)]" />
          <h2 id="hist-title" className="font-semibold">{t("history.title")}</h2>
          <span className="text-[12px] text-[var(--color-muted)] tabnum">{takes ? t("history.count", { n: takes.length }) : ""}</span>
          <button onClick={onClose} {...named(t("a11y.close"))} className="ml-auto text-[var(--color-muted)] hover:text-[var(--color-text)]"><X size={16} /></button>
        </div>
        {error && <p role="alert" className="mx-5 mt-2 max-h-24 overflow-auto text-[12px] text-[var(--color-warn)]">{error}</p>}
        {selected && <section aria-live="polite" aria-labelledby="hist-line" className="flex flex-col max-h-[45%] min-h-0 border-b border-[var(--color-border)] px-5 py-3 text-sm gap-2">
          <div key={`${selected.block}-${selected.n}`} tabIndex={0} className="min-h-0 overflow-auto overscroll-contain">
            <h3 id="hist-line" className="font-semibold">{selected.project} · {selected.speaker} · {selected.block}</h3>
            <div className="grid grid-cols-2 gap-4">
              <div>
                <h4 className="text-accent">{block ? t("uxhistory.current") : t("uxhistory.active")}
                  {!block && active && ` · ${t("fk019.take", { n: active.n })}`}</h4>
                <p className="whitespace-pre-wrap select-text">{block ? block.text : active ? active.text : "—"}</p>
                {block?.note && <details>
                  <summary className="cursor-pointer text-muted">{t("speech.note")}</summary>
                  <p className="whitespace-pre-wrap select-text">{block.note}</p>
                </details>}
              </div>
              <div>
                <h4 className="text-accent">{t("fk019.take", { n: selected.n })}</h4>
                <p className="whitespace-pre-wrap select-text">{selected.text}</p>
              </div>
            </div>
          </div>
          {editor && block && block.text !== selected.text && <div className="flex shrink-0 flex-wrap items-center gap-2">
            <p className="text-warn" id="hist-risk">{t("uxhistory.risk")}</p>
            <button type="button" aria-describedby="hist-risk" disabled={!canRestore}
              className="rounded border border-[var(--color-border)] px-2 py-1 hover:border-[var(--color-accent)] disabled:opacity-40"
              onClick={() => {
                if (canRestore && !access(selected) && canAssign(block.id)) editor.actions(block).setText(selected.text);
              }}>{t("speech.takeTextRestore")}</button>
          </div>}
        </section>}
        <div className="flex-1 min-h-0 overflow-auto px-3 pb-3">
          {takes === null ? !error && <Loader2 size={16} className="m-4 animate-spin text-[var(--color-muted)]" /> : !rows.length ? <p className="p-6 text-center text-[13px] text-[var(--color-muted)]">{t("history.empty")}</p> : (
            <table className="w-full text-[12px]">
              <thead className="sticky top-0 bg-[var(--color-surface)] text-[11px] text-[var(--color-muted)]">
                <tr>
                  <th className="px-2 py-1" />
                  <th className="px-2 py-1 font-medium text-left">{t("history.text")}</th>
                  <th className="px-2 py-1 font-medium text-left">{t("history.voice")}</th>
                  <th className="px-2 py-1 font-medium text-left">{t("history.params")}</th>
                  {head("duration", t("history.duration"))}
                  {head("rtf", t("history.rtf"))}
                  <th className="px-2 py-1 font-medium text-right"><Tip text={t("history.firstSoundHint")} className="inline">{t("history.firstSound")}</Tip></th>
                  {head("created", t("history.when"))}
                  <th className="px-2 py-1" />
                </tr>
              </thead>
              <tbody>
                {rows.map((r) => {
                  const key = `${r.block}-${r.n}`;
                  const protection = access(r);
                  const controls = protection && r.pid === pid && history.controls(r.block, r, !!protection.managed);
                  return (
                    <tr key={key} className={`border-t border-[var(--color-border)] ${r.active ? "" : "opacity-80"}`}>
                      <td className="px-2 py-1">{controls ? <div onClickCapture={stop}>{controls}</div>
                        : <button onClick={() => play(r)} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(playing === key ? t("speech.stopPlaying") : t("speech.play"))}>{playing === key ? <Pause size={13} /> : <Play size={13} />}</button>}</td>
                      <td className="px-2 py-1 max-w-[28ch]">
                        <button type="button" disabled={r.pid !== pid} aria-pressed={selected === r}
                          className="block w-full text-left hover:underline aria-pressed:text-accent" onClick={() => setPreview(r)}>
                          <span className="block truncate">{r.speaker} · {r.block}</span>
                          <span className="block truncate" title={r.text}>#{r.n.toLocaleString(i18n.language)} {r.active && t("uxhistory.active")} · {r.text}</span>
                        </button>
                      </td>
                      <td className="px-2 py-1 truncate max-w-[16ch]" title={r.voice}>{r.voice ? voiceName(r.voice, engines, r.engine) : t("speech.baseVoice")}</td>
                      <td className="px-2 py-1 mono text-[11px] text-[var(--color-muted)]">{t("history.paramLine", { seed: r.seed, t: r.temperature.toFixed(2), k: r.top_k, p: r.top_p.toFixed(2) })}{r.wer != null ? ` · ${t("speech.takeWer", { wer: Math.round(r.wer * 100) })}` : ""}</td>
                      <td className="px-2 py-1 text-right tabnum">{r.duration.toFixed(1)}{t("settings.sec")}</td>
                      <td className="px-2 py-1 text-right tabnum"><Tip text={t("history.rtfHint")} className="inline">×{r.rtf > 0 ? (1 / r.rtf).toFixed(1) : "—"}</Tip></td>
                      <td className="px-2 py-1 text-right tabnum">{r.first_ms != null ? t("history.ms", { ms: r.first_ms }) : "—"}</td>
                      <td className="px-2 py-1 text-right tabnum text-[var(--color-muted)]">{new Date(r.created * 1000).toLocaleString(i18n.language, { dateStyle: "short", timeStyle: "short" })}</td>
                      <td className="px-2 py-1">
                        {protection && <TakeProtection access={protection} n={r.n} />}
                        <button disabled={!!protection || !canAssign(r.block)}
                          onClick={() => { if (!access(r) && canAssign(r.block)) onRepeat(r); }}
                          className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-accent)] disabled:opacity-40" {...named(t("history.repeat"))}><RotateCcw size={13} /></button>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
        </div>
      </div>
    </div>
  );
}
