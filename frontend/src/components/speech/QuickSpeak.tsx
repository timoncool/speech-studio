import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import FieldDictation from "../FieldDictation";
import { Loader2, Sparkles, X } from "lucide-react";
import { speechApi } from "../../lib/speech";
import { followJob } from "../../lib/followJob";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { isCloudEngine, refreshEngines, subscribeEngines, useEngines } from "../../lib/engines";
import { ApiError, useSpeechChoice } from "../../lib/api";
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

type OpenProject = (pid: string) => void;
type QuickActionsProps = {
  active?: boolean;
  draft: {
    name?: string; text: string; voice: string | null; engine: string; lang: string;
    split: "paragraphs" | "lines" | "blank" | "markers"; block_chars?: number;
  };
  blocked: boolean;
  busy: boolean;
  setBusy: (busy: boolean) => void;
  onOpen: OpenProject;
  children?: ReactNode;
};

export default function QuickSpeak(props: QuickActionsProps | { onOpen: OpenProject; onClose: () => void }) {
  return "draft" in props ? <QuickActions {...props} /> : <QuickDialog {...props} />;
}

function QuickActions({ draft, blocked, busy, setBusy, onOpen, children, active = true }: QuickActionsProps) {
  const { t } = useTranslation();
  const [result, setResult] = useState<{ pid?: string; file?: string; error?: string }>({});
  const running = useRef(false);
  const signature = JSON.stringify(draft);
  const home = children !== undefined;
  const [playNotice, setPlayNotice] = useState<"manual" | "failed" | null>(null);
  const revision = useRef(0);
  const [previousSignature, setPreviousSignature] = useState(signature);
  if (previousSignature !== signature) {
    setPreviousSignature(signature);
    setPlayNotice(null);
    setResult({});
  }
  useLayoutEffect(() => () => { revision.current++; }, [signature]);
  const speak = async () => {
    if (running.current || busy || blocked || !draft.text.trim() || result.file) return;
    running.current = true;
    const request = revision.current;
    const current = () => request === revision.current;
    setBusy(true);
    let pid = result.pid;
    try {
      const provider = CLOUD_ENGINE_NAMES[draft.engine];
      if (provider && !(await askCloud("speech", provider))) return;
      const key = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(signature));
      if (!current()) return;
      const hex = Array.from(new Uint8Array(key)).slice(0, 8).map((b) => b.toString(16).padStart(2, "0")).join("");
      const created = await speechApi.create({ ...draft, name: draft.name || draft.text.trim().slice(0, 40), key: `quick-${hex}` });
      if (!current()) return;
      if (!created.project_id?.trim()) throw new ApiError("invalid_response", "project_id");
      pid = created.project_id;
      const { project } = created;
      const ready = project.chapters.every((c) => c.blocks.every((b) => project.status?.[b.id]?.state === "ready"));
      if (!ready) {
        const synthesis = (await followJob((await speechApi.synth(pid, {})).job_id, "synth")) as { failed?: unknown[] };
        if (!current()) return;
        if (synthesis.failed?.length) {
          setResult({ pid, error: t("projectExportGuard.synthFailed", { n: synthesis.failed.length }) });
          return;
        }
      }
      let check;
      try { check = await speechApi.exportCheck(pid); }
      catch {
        if (current()) setResult({ pid, error: t("projectExportGuard.checkFailed") });
        return;
      }
      if (!current()) return;
      if (check.problems.length) {
        const summary = exportGuardMessage(check.problems, (state) => t(`speech.state_${state}`));
        setResult({ pid, error: t("projectExportGuard.blocked", { n: summary.count, states: summary.states }) });
        return;
      }
      const exported = await followJob((await speechApi.export(pid, "wav")).job_id, "export");
      if (!current()) return;
      const files = exportAudioFiles(exported);
      setResult(files.length === 1 ? { pid, file: files[0] } : { pid, error: t("projectExportGuard.exportFailed") });
    } catch (e) {
      if (current()) setResult({ pid, error: errorText(e) });
    } finally {
      running.current = false;
      setBusy(false);
    }
  };
  const { pid, file, error } = result;
  const player = useRef<HTMLAudioElement>(null);
  useEffect(() => {
    const audio = player.current;
    if (!audio || !file || !home) return;
    let current = true;
    void audio.play().catch((reason: unknown) => {
      if (current && player.current === audio) setPlayNotice(reason instanceof DOMException && reason.name === "NotAllowedError" ? "manual" : "failed");
    });
    return () => { current = false; };
  }, [file, pid, home]);
  if (!active) return null;
  return <>
    <div className="flex flex-wrap items-center gap-3">
      {!file && <button onClick={() => void speak()} disabled={busy || blocked || !draft.text.trim()} className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
        {busy ? <Loader2 size={14} className="animate-spin" /> : <Sparkles size={14} />}{t("quick.speak")}
      </button>}
      {pid ? <button disabled={busy} onClick={() => onOpen(pid)} className="text-[13px] text-[var(--color-accent)] underline">{children ? t("uxhome.editor") : t("quick.openProject")}</button> : children}
    </div>
    {error && !busy && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
    {pid && file && <div className="space-y-2">
      <audio ref={player} controls src={speechApi.exportUrl(pid, file)} className="w-full h-9" aria-label={t("quick.result")}
        onPlaying={() => setPlayNotice(null)} onError={() => setPlayNotice("failed")} />
      {playNotice && <p role={playNotice === "manual" ? "status" : "alert"} className="text-[12px]">{t(`uxhome.${playNotice}`)}</p>}
      <FileActions pid={pid} file={file} label={children ? t("uxhome.save") : undefined} primary />
    </div>}
  </>;
}

function QuickDialog({ onOpen, onClose }: { onOpen: OpenProject; onClose: () => void }) {
  const { t } = useTranslation();
  const choice = useSpeechChoice(useEngines(), isCloudEngine, "speech.quick.macEngine");
  const [text, setText] = useState("");
  const area = useRef<HTMLTextAreaElement>(null);
  const [voice, setVoice] = useState<string | null>(null);
  const { engine, blocked } = choice;
  const [busy, setBusy] = useState(false);
  useEscapeLayer(() => { if (!busy) onClose(); });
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
        <QuickActions draft={{ text, voice, engine, lang: "auto", split: "paragraphs" }}
          blocked={blocked} busy={busy} setBusy={setBusy} onOpen={onOpen} />
      </div>
    </div>
  );
}
