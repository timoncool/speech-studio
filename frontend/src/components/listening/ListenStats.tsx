import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2, Pencil, Play, Square, X } from "lucide-react";
import { clock, listenApi, type ListenLine, type SpeakerStats } from "../../lib/listen";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { Tip } from "../Hint";

type Rename = (speaker: string, name: string) => void;

export function SpeakerName({ speaker, name, onRename }: { speaker: string; name: string; onRename: Rename }) {
  const { t } = useTranslation();
  const input = useRef<HTMLInputElement>(null);
  const cancelled = useRef(false);
  const [focused, setFocused] = useState(false);
  const [draft, setDraft] = useState<string | null>(null);
  useEscapeLayer(() => {
    cancelled.current = true;
    input.current?.blur();
  }, focused, false);

  return (
    <label className="inline-flex min-w-0 items-center gap-1 rounded-md border border-transparent px-1 cursor-text hover:border-[var(--color-border)] focus-within:border-[var(--color-accent)]">
      <Pencil size={12} aria-hidden="true" className="shrink-0 text-[var(--color-muted)]" />
      <input ref={input} value={draft ?? name} size={Math.max(6, Math.min(20, name.length))}
        className="min-w-0 max-w-40 bg-transparent focus:outline-none"
        aria-label={`${t("listen.speakerName")}: ${name} (${speaker})`} title={name}
        onFocus={e => {
          cancelled.current = false;
          setFocused(true);
          e.currentTarget.select();
        }}
        onChange={e => setDraft(e.currentTarget.value)}
        onKeyDown={e => {
          if (e.key === "Enter" && !e.nativeEvent.isComposing && e.keyCode !== 229) {
            e.preventDefault();
            e.currentTarget.blur();
          }
        }}
        onBlur={() => {
          const next = draft?.trim();
          setFocused(false);
          setDraft(null);
          if (!cancelled.current && next && next !== name) onRename(speaker, next);
        }} />
    </label>
  );
}

/** Who speaks how much in the recording, over the lines shown: talk time and share, lines, words, pace, longest stretch. */
/** `refresh` changes when the saved project changes; `undefined` while a save is on its way. */
export default function ListenStats({ pid, refresh, speakers, onRename, saveError, onClose,
  sampleFor, previewSpeaker, onPreview, audioError }: {
  pid: string; refresh: unknown; speakers: Record<string, string>; onRename: Rename;
  saveError: string | null; onClose: () => void;
  sampleFor: (speaker: string) => ListenLine | undefined;
  previewSpeaker: string | null; onPreview: (line: ListenLine) => void; audioError: boolean;
}) {
  const { t } = useTranslation();
  const dialog = useRef<HTMLDivElement>(null);
  useEscapeLayer(onClose, true, true, dialog);
  const [stats, setStats] = useState<SpeakerStats | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (refresh === undefined) return;
    let alive = true;
    listenApi.stats(pid).then((s) => { if (alive) { setStats(s); setError(null); } }, (e: unknown) => { if (alive) setError(errorText(e)); });
    return () => { alive = false; };
  }, [pid, refresh]);
  return (
    <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade" onClick={onClose}>
      <div ref={dialog} role="dialog" aria-modal="true" aria-labelledby="ls-title" className="w-[min(94vw,720px)] max-h-[90vh] flex flex-col rounded-xl glass-panel anim-pop p-5 gap-3" onClick={(e) => e.stopPropagation()}>
        <div className="flex items-center justify-between">
          <h2 id="ls-title" className="font-semibold">{t("listen.statsTitle")}</h2>
          <button onClick={onClose} className="text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("a11y.close"))}><X size={16} /></button>
        </div>
        {saveError && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{saveError}</p>}
        {audioError && <p role="alert" className="text-xs text-warn">{t("listenProcess.audioError")}</p>}
        {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
        {!stats && !error && <Loader2 size={14} className="animate-spin text-[var(--color-muted)]" />}
        {stats && (
          <>
            <p className="text-[12px] text-[var(--color-muted)] tabnum">{t("listen.statsTalk", { talk: clock(stats.talk_seconds), total: clock(stats.duration) })}</p>
            <div className="overflow-auto">
              <table className="w-full text-[12px] tabnum">
                <thead className="text-[var(--color-muted)] text-left">
                  <tr>
                    <th className="font-normal pb-1 pr-3">{t("listen.statsSpeaker")}</th>
                    <th className="font-normal pb-1 pr-3"><Tip text={t("listen.statsShareHint")} className="inline">{t("listen.statsShare")}</Tip></th>
                    <th className="font-normal pb-1 pr-3">{t("listen.statsTime")}</th>
                    <th className="font-normal pb-1 pr-3">{t("listen.statsLines")}</th>
                    <th className="font-normal pb-1 pr-3">{t("listen.statsWords")}</th>
                    <th className="font-normal pb-1 pr-3"><Tip text={t("listen.statsWpmHint")} className="inline">{t("listen.statsWpm")}</Tip></th>
                    <th className="font-normal pb-1"><Tip text={t("listen.statsLongestHint")} className="inline">{t("listen.statsLongest")}</Tip></th>
                  </tr>
                </thead>
                <tbody>
                  {stats.speakers.map((s) => {
                    const name = speakers[s.speaker] ?? s.name;
                    const sample = sampleFor(s.speaker);
                    const active = previewSpeaker === s.speaker;
                    return (
                    <tr key={s.speaker} className="border-t border-[var(--color-border)]">
                      <td className="py-1.5 pr-3 font-semibold">
                        <div className="flex items-center gap-1">
                          <SpeakerName speaker={s.speaker} name={name} onRename={onRename} />
                          {sample ? (
                            <button type="button" className="shrink-0 rounded p-1 text-muted hover:text-accent focus-visible:outline-accent"
                              {...named(`${t(active ? "uxspeakerpreview.stop" : "uxspeakerpreview.play")}: ${name} (${s.speaker})`)}
                              onClick={() => onPreview(sample)}>
                              {active ? <Square size={13} /> : <Play size={13} />}
                            </button>
                          ) : <span className="text-muted text-[11px] font-normal">{t("uxspeakerpreview.missing")}</span>}
                        </div>
                      </td>
                      <td className="py-1.5 pr-3">
                        <span className="inline-flex items-center gap-2">
                          <span className="block h-1.5 w-16 rounded bg-[var(--color-surface-2)] overflow-hidden"><span className="block h-full bg-[var(--color-accent)]" style={{ width: `${s.share}%` }} /></span>
                          {s.share}%
                        </span>
                      </td>
                      <td className="py-1.5 pr-3">{clock(s.seconds)}</td>
                      <td className="py-1.5 pr-3">{s.lines}</td>
                      <td className="py-1.5 pr-3">{s.words}</td>
                      <td className="py-1.5 pr-3">{s.wpm}</td>
                      <td className="py-1.5">{clock(s.longest)}</td>
                    </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
