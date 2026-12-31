import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import FieldDictation from "../FieldDictation";
import { Loader2, Sparkles, X } from "lucide-react";
import { speechApi } from "../../lib/speech";
import { followJob } from "../../lib/followJob";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { isCloudEngine, refreshEngines, subscribeEngines, useEngines } from "../../lib/engines";
import { useSpeechChoice } from "../../lib/api";
import { SETTINGS_CHANGED, useChanged } from "../../lib/mcpBridge";
import { askCloud, CLOUD_ENGINE_NAMES } from "../../lib/cloudConsent";
import { MediaWarning } from "../setup/PresetsSection";
import VoicePicker from "./VoicePicker";
import FileActions from "./FileActions";
import { exportAudioFiles, exportGuardMessage } from "../../lib/projectExportGuard";

export function SpeechEngineSelect({ choice, className, resetVoice, quick = false }: {
  choice: ReturnType<typeof useSpeechChoice>; className: string; resetVoice: () => void; quick?: boolean;
}) {
  const { t } = useTranslation();
  const { engine, engines, mac, data, load, loading, error, confirmed, storageError } = choice;
  useChanged(SETTINGS_CHANGED, load);
  useEffect(() => subscribeEngines(() => void load()), [load]);
  const missing = mac && !engines?.some((item) => item.id === engine);
  return <>
    <select aria-label={t("speech.engine")} value={engine} disabled={loading || !!error}
      onChange={(e) => { if (choice.choose(e.target.value)) resetVoice(); }} className={className}>
      {missing && <option disabled value={engine}>{engine || t("appleSetup.choose")}</option>}
      {engines?.filter((item) => mac || !quick || !item.unavailable).map((item) => (
        <option key={item.id} value={item.id} disabled={!choice.supported(item)} title={mac ? undefined : item.unavailable ?? undefined}>{item.name}</option>
      ))}
    </select>
    {mac && data && <>
      <MediaWarning hardware={data.hardware} />
      {!confirmed && <span role="status" className="block">{engine ? t("appleSetup.unavailable") : t("appleSetup.choose")}</span>}
      {!engines?.some((item) => !isCloudEngine(item.id) && choice.supported(item)) && <span className="block">{t("appleSetup.tts")}</span>}
    </>}
    {(error || storageError) && <span role="alert">{error || storageError}</span>}
    {(mac || error) && <button type="button" disabled={loading} onClick={refreshEngines} className="underline">{t("url.retry")}</button>}
  </>;
}

/** A phrase voiced at once, without making a project of it: the same text, voice and engine again answer with the file
 * already made, as the agent's speak_text does. */
export default function QuickSpeak({ onOpen, onClose }: { onOpen: (pid: string) => void; onClose: () => void }) {
  const { t } = useTranslation();
  const choice = useSpeechChoice(useEngines(), isCloudEngine, "speech.quick.macEngine");
  const [text, setText] = useState("");
  const area = useRef<HTMLTextAreaElement>(null);
  const [voice, setVoice] = useState<string | null>(null);
  const { engine, blocked } = choice;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [made, setMade] = useState<{ pid: string; file: string } | null>(null);
  const [blockedPid, setBlockedPid] = useState<string | null>(null);
  const player = useRef<HTMLAudioElement>(null);
  useEscapeLayer(() => { if (!busy) onClose(); });
  const speak = async () => {
    if (busy || blocked) return;
    setBusy(true);
    setError(null);
    setMade(null);
    setBlockedPid(null);
    let pid: string | undefined;
    try {
      const provider = CLOUD_ENGINE_NAMES[engine];
      if (provider && !(await askCloud("speech", provider))) return;
      const key = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(JSON.stringify({ text, voice, engine })));
      const hex = Array.from(new Uint8Array(key)).slice(0, 8).map((b) => b.toString(16).padStart(2, "0")).join("");
      const created = await speechApi.create({ name: text.trim().slice(0, 40), text, voice, engine, key: `quick-${hex}` });
      pid = created.project_id;
      const { project } = created;
      const ready = project.chapters.every((c) => c.blocks.every((b) => project.status?.[b.id]?.state === "ready"));
      if (!ready) {
        const synthesis = (await followJob((await speechApi.synth(pid, {})).job_id, "synth")) as { failed?: unknown[] };
        if (synthesis.failed?.length) {
          setBlockedPid(pid);
          setError(t("projectExportGuard.synthFailed", { n: synthesis.failed.length }));
          return;
        }
      }
      let check;
      try { check = await speechApi.exportCheck(pid); }
      catch {
        setBlockedPid(pid);
        setError(t("projectExportGuard.checkFailed"));
        return;
      }
      if (check.problems.length) {
        const summary = exportGuardMessage(check.problems, (state) => t(`speech.state_${state}`));
        setBlockedPid(pid);
        setError(t("projectExportGuard.blocked", { n: summary.count, states: summary.states }));
        return;
      }
      const result = await followJob((await speechApi.export(pid, "wav")).job_id, "export");
      const files = exportAudioFiles(result);
      if (files.length !== 1) {
        setBlockedPid(pid);
        setError(t("projectExportGuard.exportFailed"));
        return;
      }
      setMade({ pid, file: files[0] });
    } catch (e) {
      if (pid) setBlockedPid(pid);
      setError(errorText(e));
    } finally { setBusy(false); }
  };
  const field = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1.5 text-[13px] focus:border-[var(--color-accent)] focus:outline-none";
  return (
    <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade" onClick={() => { if (!busy) onClose(); }}>
      <div role="dialog" aria-modal="true" aria-label={t("quick.title")} onClick={(e) => e.stopPropagation()} className="w-[min(94vw,560px)] rounded-xl glass-panel anim-pop p-5 space-y-3">
        <div className="flex items-center justify-between">
          <h2 className="font-semibold flex items-center gap-2"><Sparkles size={16} className="text-[var(--color-accent)]" />{t("quick.title")}</h2>
          <button onClick={onClose} disabled={busy} className="text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("a11y.close"))}><X size={16} /></button>
        </div>
        <div className="dictation-field">
          <textarea ref={area} value={text} onChange={(e) => setText(e.target.value)} rows={4} placeholder={t("quick.placeholder")} aria-label={t("quick.text")} className={`${field} resize-y`} />
          <FieldDictation inset area={area} value={text} onChange={setText} targetKey="quick" disabled={busy} />
        </div>
        <div className="grid grid-cols-2 gap-2">
          <label className="text-[12px] text-[var(--color-muted)] space-y-1">{t("speech.voice")}
            {choice.data && engine && <VoicePicker engine={engine} value={voice} onChange={setVoice} label={t("speech.voice")} className={field} />}
          </label>
          <label className="text-[12px] text-[var(--color-muted)] space-y-1">{t("speech.engine")}
            <SpeechEngineSelect choice={choice} className={field} resetVoice={() => setVoice(null)} quick />
          </label>
        </div>
        <div className="flex items-center gap-2">
          <button onClick={() => void speak()} disabled={busy || blocked || !text.trim()} className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
            {busy ? <Loader2 size={14} className="animate-spin" /> : <Sparkles size={14} />}{t("quick.speak")}
          </button>
          {made && <button onClick={() => onOpen(made.pid)} className="text-[12px] text-[var(--color-muted)] hover:text-[var(--color-text)] underline">{t("quick.openProject")}</button>}
          {!made && blockedPid && <button onClick={() => onOpen(blockedPid)} className="text-[12px] text-[var(--color-muted)] hover:text-[var(--color-text)] underline">{t("quick.openProject")}</button>}
        </div>
        {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
        {made && (
          <div className="space-y-2">
            <audio ref={player} controls src={speechApi.exportUrl(made.pid, made.file)} className="w-full h-9" aria-label={t("quick.result")} />
            <FileActions pid={made.pid} file={made.file} />
          </div>
        )}
      </div>
    </div>
  );
}
