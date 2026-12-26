import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AudioLines, Camera, Crop, Loader2, Pause, Play, RotateCcw, ScanText, Scissors, Sparkles, Star, Trash2, Volume2, X } from "lucide-react";
import { api, ApiError, slot, type RefCandidate, type VoiceAge, type VoiceCard, type VoiceConsent, type VoiceEntry, type VoiceGender } from "../../lib/api";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { errorText, voiceLabel } from "../../lib/voices";
import { followJob } from "../../lib/followJob";
import ConfirmDialog from "../ConfirmDialog";
import VoiceAvatar from "./VoiceAvatar";
import RefNeeds from "./RefNeeds";
import RefTrim from "./RefTrim";
import { DENOISE_LEVELS } from "../../lib/listen";
import Hint, { Tip } from "../Hint";

const GENDERS: VoiceGender[] = ["", "female", "male"];
const AGES: VoiceAge[] = ["", "child", "teen", "adult", "senior"];
const CONSENTS: VoiceConsent[] = ["", "own", "permitted", "public"];

const field = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2.5 py-1.5 text-[13px] text-[var(--color-text)] focus:border-[var(--color-accent)] focus:outline-none";
const label = "block text-[11px] uppercase tracking-[0.12em] text-[var(--color-muted)] mb-1";

type PieceSet = Awaited<ReturnType<typeof api.voiceRefCandidates>>;
type EditorProps = {
  voice: VoiceEntry;
  /** The library, for the voices this one can be a variant of. */
  all: VoiceEntry[];
  onClose: () => void;
  onChanged: (v: VoiceEntry) => void;
  onRenamed: (to: string) => void;
  onDeleted: () => void;
};

function sameVersion(a: VoiceEntry, b: VoiceEntry) {
  return a.name === b.name && a.revision === b.revision && a.audio_revision === b.audio_revision
    && a.transcript === b.transcript && a.size === b.size && a.original === b.original;
}

export default function VoiceEditor(props: EditorProps) {
  return <Editor key={props.voice.name} {...props} />;
}

function Editor({ voice: incoming, all, onClose, onChanged, onRenamed, onDeleted }: EditorProps) {
  const { t, i18n } = useTranslation();
  const [snapshot, setSnapshot] = useState({ parent: incoming, voice: incoming });
  if (!sameVersion(snapshot.parent, incoming) || (!incoming.revision && snapshot.parent !== incoming)) {
    setSnapshot({ parent: incoming, voice: incoming });
  }
  const { voice } = snapshot;
  const current = useRef<VoiceEntry | null>(voice);
  useLayoutEffect(() => {
    current.current = voice;
    return () => { current.current = null; };
  }, [voice]);
  const [name, setName] = useState(voice.name);
  const [tagDraft, setTags] = useState<string | null>(null);
  const [sourceDraft, setSource] = useState<string | null>(null);
  const [langDraft, setLang] = useState<string | null>(null);
  const tags = tagDraft ?? voice.card.tags.join(", ");
  const source = sourceDraft ?? voice.card.source;
  const lang = langDraft ?? voice.card.lang;
  const [variant, setVariant] = useState(voice.card.variant);
  const [license, setLicense] = useState(voice.card.license);
  const [variantSeen, setVariantSeen] = useState(voice.card.variant);
  if (variantSeen !== voice.card.variant) {
    setVariantSeen(voice.card.variant);
    setVariant(voice.card.variant);
  }
  // Only a user edit creates a draft. An empty draft is an explicit deletion.
  const [draft, setDraft] = useState<string | null>(null);
  const edits = useRef(0);
  const savedText = voice.transcript ?? "";
  const transcript = draft ?? savedText;
  const textDirty = draft !== null && draft.trim() !== savedText;
  const [busy, setBusy] = useState<string | null>(null);
  const running = useRef(false);
  const [denoiseDb, setDenoiseDb] = useState(18);
  const [error, setError] = useState<string | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [photoRev, setPhotoRev] = useState(0);
  const photoInput = useRef<HTMLInputElement>(null);
  const [pieceSource, setPieceSource] = useState<PieceSet["source"] | "auto">("current");
  const [pieces, setPieces] = useState<PieceSet | null>(null);
  const [searching, setSearching] = useState(false);
  const search = useRef(0);
  const [keepAs, setKeepAs] = useState("");
  const [kept, setKept] = useState<string | null>(null);
  const [trimming, setTrimming] = useState(false);
  const [refLimit, setRefLimit] = useState(12);
  useEffect(() => {
    api.capabilities().then((c) => {
      if (current.current) setRefLimit(Number(slot(c.selection, "higgs_ref_secs") || "12"));
    }, (e: unknown) => { if (current.current) setError(errorText(e)); });
  }, []);
  const [playingPiece, setPlayingPiece] = useState<number | null>(null);
  const piecePlayer = useRef<HTMLAudioElement | null>(null);
  const preview = useRef<HTMLAudioElement>(null);
  const releasePlayer = useCallback(() => {
    const player = piecePlayer.current;
    if (!player) return;
    piecePlayer.current = null;
    player.ontimeupdate = player.onended = player.onerror = null;
    player.pause();
  }, []);
  const stopPiece = useCallback(() => {
    releasePlayer();
    if (current.current) setPlayingPiece(null);
  }, [releasePlayer]);
  const clearPieces = useCallback(() => {
    search.current++;
    setSearching(false);
    stopPiece();
    setPlayingPiece(null);
    setPieces(null);
  }, [stopPiece]);
  // Never render clips from the prior recording under the new selection.
  const [pieceBase, setPieceBase] = useState({ voice, pieceSource });
  if (!sameVersion(pieceBase.voice, voice) || pieceBase.pieceSource !== pieceSource) {
    setPieceBase({ voice, pieceSource });
    setSearching(false);
    setPlayingPiece(null);
    setPieces(null);
  }
  useLayoutEffect(() => () => {
    search.current++;
    releasePlayer();
  }, [pieceBase, releasePlayer]);
  const close = () => {
    current.current = null;
    stopPiece();
    onClose();
  };
  useEscapeLayer(close, !confirmDelete);

  const isCurrent = (base = voice) => current.current !== null && sameVersion(current.current, base);
  const accept = (next: VoiceEntry, base = voice) => {
    if (next.name !== voice.name || (!isCurrent(base) && !isCurrent(next))) return false;
    current.current = next;
    setSnapshot(previous => ({ parent: previous.parent, voice: next }));
    onChanged(next);
    return true;
  };
  const report = (e: unknown, reference = false) => {
    if (e instanceof ApiError && e.code === "voice_source_changed") {
      clearPieces();
      setError(t(reference ? "voices.piecesChanged" : "voices.editConflict"));
    } else setError(errorText(e));
  };
  const run = async (what: string, action: () => Promise<void>) => {
    if (running.current || !isCurrent()) return;
    running.current = true;
    setBusy(what);
    setError(null);
    try { await action(); } catch (e) {
      if (current.current) report(e, what === "apply");
    } finally {
      running.current = false;
      if (current.current) setBusy(null);
    }
  };
  const setCard = (patch: Partial<VoiceCard>) => run("card", async () => {
    accept((await api.voiceSetCard(voice.name, patch, voice.revision)).voice);
  });
  const cleanTags = tags.split(",").map((x) => x.trim()).filter(Boolean);
  const card: Partial<VoiceCard> = {};
  if (cleanTags.join(",") !== voice.card.tags.join(",")) card.tags = cleanTags;
  if (source.trim() !== voice.card.source) card.source = source.trim();
  if (lang.trim().toLowerCase() !== voice.card.lang) card.lang = lang.trim().toLowerCase();
  const cardDirty = Object.keys(card).length > 0;
  const saveText = () => run("text", async () => {
    const edit = edits.current;
    let base = voice;
    if (cardDirty) {
      const { voice: updated } = await api.voiceSetCard(voice.name, card, base.revision);
      if (!accept(updated)) return;
      base = updated;
      setTags(null);
      setSource(null);
      setLang(null);
    }
    if (edits.current !== edit) return;
    if (textDirty && transcript.trim() !== (base.transcript ?? "")) {
      const { voice: updated } = await api.voiceSetTranscript(voice.name, transcript.trim(), base.revision);
      if (!accept(updated, base) || edits.current !== edit) return;
      setDraft(null);
    }
    if (name.trim() && name.trim() !== voice.name) {
      setBusy("rename");
      await api.voicesRename(voice.name, name.trim());
      if (current.current) onRenamed(name.trim());
    }
  });
  const transcribe = () => run("transcribe", async () => {
    const { job_id } = await api.voiceTranscribe(voice.name);
    const result = await followJob(job_id, "voice_transcript") as { name: string; transcript: string };
    if (!isCurrent() || result.name !== voice.name) return;
    if (!voice.revision) {
      accept({ ...voice, transcript: result.transcript, card: { ...voice.card, transcript_auto: true } });
      return;
    }
    // The job returns no revision. Never attach its text to the pre-job revision.
    const listing = await api.voices();
    if (!isCurrent()) return;
    const fresh = listing.voices.find((v) => v.name === voice.name);
    if (!fresh?.revision || fresh.transcript !== result.transcript) throw new ApiError("voice_source_changed", "");
    accept(fresh);
  });
  const clean = () => run("clean", async () => {
    const { job_id } = await api.voiceClean(voice.name);
    await followJob(job_id, "voice_clean");
  });
  const denoise = () => run("denoise", async () => {
    const { job_id } = await api.voiceDenoise(voice.name, denoiseDb);
    await followJob(job_id, "voice_clean");
  });
  const findPieces = async () => {
    clearPieces();
    const request = search.current;
    setSearching(true);
    setError(null);
    setKept(null);
    setTrimming(false);
    try {
      const found = await api.voiceRefCandidates(voice.name, pieceSource);
      if (!isCurrent() || request !== search.current) return;
      if (found.name !== voice.name || !found.revision || !found.audio_revision
        || (found.source !== "original" && found.source !== "current")
        || (pieceSource !== "auto" && pieceSource !== found.source)) {
        throw new Error(t("voices.piecesChanged"));
      }
      setPieces(found);
    } catch (e) {
      if (isCurrent() && request === search.current) {
        if (e instanceof ApiError && e.code === "no_candidates") setError(t("voices.piecesTimings", { reason: errorText(e) }));
        else report(e, true);
      }
    } finally {
      if (isCurrent() && request === search.current) setSearching(false);
    }
  };
  const playPiece = (i: number, c: RefCandidate) => {
    stopPiece();
    if (!pieces || playingPiece === i) return;
    if (preview.current && !preview.current.paused) preview.current.pause();
    const a = new Audio(api.voiceSampleUrl(pieces.name, pieces.source === "original", pieces.audio_revision));
    piecePlayer.current = a;
    a.currentTime = c.start;
    const finish = () => { if (piecePlayer.current === a) stopPiece(); };
    const fail = (e: unknown) => {
      if (piecePlayer.current !== a) return;
      stopPiece();
      setError(errorText(e));
    };
    a.ontimeupdate = () => { if (a.currentTime >= c.end) finish(); };
    a.onended = finish;
    a.onerror = () => fail(a.error?.message || t("voices.piecesChanged"));
    setPlayingPiece(i);
    a.play().catch(fail);
  };
  const applyPiece = (c: RefCandidate, separate: boolean) => run("apply", async () => {
    if (!pieces) return;
    stopPiece();
    setKept(null);
    const result = await api.voiceRefApply(pieces.name, c.start, c.end, {
      source: pieces.source, expected_revision: pieces.revision, keep_as: separate ? keepAs.trim() : undefined,
    });
    if (separate) {
      if (isCurrent()) setKept(result.voice.name);
    } else if (accept(result.voice)) clearPieces();
  });
  const trim = (start: number, end: number) => run("apply", async () => {
    const r = await api.voiceRefApply(voice.name, start, end);
    if (accept(r.voice)) setTrimming(false);
  });
  const [measured, setMeasured] = useState<{ name: string; lufs: number; quiet: boolean } | null>(null);
  const level = voice.card.lufs != null ? { lufs: voice.card.lufs, quiet: !!voice.quiet } : measured?.name === voice.name ? measured : null;
  useEffect(() => {
    if (voice.card.lufs != null) return;
    let live = true;
    api.voiceLevel(voice.name, true).then((r) => { if (live) setMeasured(r); }, (e: unknown) => { if (live) setError(errorText(e)); });
    return () => { live = false; };
  }, [voice.name, voice.card.lufs, voice.size]);
  const levelUp = () => run("level", async () => {
    const result = await api.voiceLevel(voice.name, false);
    if (isCurrent()) setMeasured(result);
  });
  const restore = () => run("restore", async () => {
    if (accept((await api.voiceRestore(voice.name)).voice)) { clearPieces(); setTrimming(false); }
  });
  const photo = (f: File) => run("photo", async () => {
    if (accept((await api.voicePhoto(voice.name, f)).voice)) setPhotoRev((n) => n + 1);
  });
  const dirty = name.trim() !== voice.name || cardDirty || textDirty;
  const sampleUrl = api.voiceSampleUrl(voice.name, false, voice.audio_revision ?? voice.size);
  const seconds = (s: number) => s.toLocaleString(i18n.language, { minimumFractionDigits: 1, maximumFractionDigits: 1 });

  return (
    <div className="fixed inset-0 z-[65] flex justify-end glass-scrim anim-fade" onClick={close}>
      <aside role="dialog" aria-modal="true" aria-labelledby="voice-edit-title" className="w-[min(100vw,440px)] h-full overflow-y-auto glass-panel border-l border-[var(--color-border)] p-5 space-y-4" onClick={(e) => e.stopPropagation()}>
        <div className="flex items-center gap-3">
          <button type="button" disabled={!!busy} onClick={() => photoInput.current?.click()} className="relative group rounded-full" {...named(t("voices.photo"))}>
            <VoiceAvatar voice={voice} size={56} rev={photoRev} />
            <span className="absolute inset-0 rounded-full grid place-items-center bg-black/50 opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100 transition-opacity">
              {busy === "photo" ? <Loader2 size={16} className="animate-spin" /> : <Camera size={16} />}
            </span>
          </button>
          <input ref={photoInput} type="file" accept="image/jpeg,image/png,image/webp" className="hidden" onChange={(e) => { const f = e.target.files?.[0]; if (f) photo(f); e.target.value = ""; }} />
          <div className="min-w-0 flex-1">
            <div id="voice-edit-title" className="font-semibold truncate">{voiceLabel(voice)}</div>
            <div className="text-[11px] text-[var(--color-muted)]">{voice.card.cleaned ? t("voices.cleanedBadge") : t("voices.notCleaned")} · {voice.audio.toUpperCase()}</div>
          </div>
          <button disabled={!!busy} onClick={() => setCard({ favorite: !voice.card.favorite })} aria-pressed={voice.card.favorite} {...named(t("voices.favorite"))}
            className={`p-1.5 rounded-md ${voice.card.favorite ? "text-[var(--color-warn)]" : "text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}><Star size={17} fill={voice.card.favorite ? "currentColor" : "none"} /></button>
          <button onClick={close} {...named(t("a11y.close"))} className="p-1.5 text-[var(--color-muted)] hover:text-[var(--color-text)]"><X size={16} /></button>
        </div>

        <audio ref={preview} controls preload="none" src={sampleUrl} onPlay={stopPiece} className="w-full h-9" aria-label={t("voice.preview")} />

        <fieldset disabled={!!busy} className="space-y-4">
        <div>
          <label className={label} htmlFor="ve-name">{t("voices.name")}</label>
          <input id="ve-name" value={name} onChange={(e) => setName(e.target.value)} maxLength={48} className={field} />
        </div>
        <div className="grid grid-cols-3 gap-2">
          <div>
            <label className={label} htmlFor="ve-gender">{t("voices.gender")} <Hint text={t("hint.voiceGender")} /></label>
            <select id="ve-gender" value={voice.card.gender} onChange={(e) => setCard({ gender: e.target.value as VoiceGender })} className={field}>
              {GENDERS.map((g) => <option key={g} value={g}>{t(`voices.gender_${g || "unknown"}`)}</option>)}
            </select>
          </div>
          <div>
            <label className={label} htmlFor="ve-age">{t("voices.age")}</label>
            <select id="ve-age" value={voice.card.age} onChange={(e) => setCard({ age: e.target.value as VoiceAge })} className={field}>
              {AGES.map((a) => <option key={a} value={a}>{t(`voices.age_${a || "unknown"}`)}</option>)}
            </select>
          </div>
          <div>
            <label className={label} htmlFor="ve-lang">{t("voices.lang")} <Hint text={t("hint.voiceLang")} /></label>
            <input id="ve-lang" value={lang} onChange={(e) => setLang(e.target.value)} maxLength={3} className={`${field} mono`} />
          </div>
        </div>
        <div>
          <label className={label} htmlFor="ve-tags">{t("voices.tags")} <Hint text={t("hint.voiceTags")} /></label>
          <input id="ve-tags" value={tags} onChange={(e) => setTags(e.target.value)} placeholder={t("voices.tagsHint")} className={field} />
        </div>
        <div className="grid grid-cols-2 gap-2">
          <div>
            <label className={label} htmlFor="ve-source">{t("voices.source")} <Hint text={t("hint.voiceSource")} /></label>
            <input id="ve-source" value={source} onChange={(e) => setSource(e.target.value)} placeholder={t("voices.sourceHint")} className={field} />
          </div>
          <div>
            <label className={label} htmlFor="ve-consent">{t("voices.consent")} <Hint text={t("hint.voiceConsent")} /></label>
            <select id="ve-consent" value={voice.card.consent} onChange={(e) => setCard({ consent: e.target.value as VoiceConsent })} className={field}>
              {CONSENTS.map((c) => <option key={c} value={c}>{t(`voices.consent_${c || "unknown"}`)}</option>)}
            </select>
          </div>
        </div>
        <div>
          <label className={label} htmlFor="ve-license">{t("voices.license")} <Hint text={t("hint.voiceLicense")} /></label>
          <input id="ve-license" list="ve-licenses" value={license} onChange={(e) => setLicense(e.target.value)} onBlur={() => { if (license.trim() !== voice.card.license) void setCard({ license: license.trim() }); }} placeholder={t("voices.licenseHint")} className={field} />
          <datalist id="ve-licenses">{["CC0-1.0", "CC-BY-4.0", "CC-BY-SA-4.0", "CC-BY-NC-4.0", "CC-BY-NC-SA-4.0"].map((l) => <option key={l} value={l} />)}</datalist>
        </div>
        {!all.some((v) => v.card.variant_of === voice.name) && (
          <div className="grid grid-cols-2 gap-2">
            <div>
              <label className={label} htmlFor="ve-variant-of">{t("voices.variantOf")} <Hint text={t("hint.voiceVariantOf")} /></label>
              <select id="ve-variant-of" value={voice.card.variant_of} onChange={(e) => setCard(e.target.value ? { variant_of: e.target.value, variant: variant.trim() || t("voices.variantDefault") } : { variant_of: "", variant: "" })} className={field}>
                <option value="">{t("voices.variantNone")}</option>
                {all.filter((v) => v.name !== voice.name && !v.card.variant_of).map((v) => <option key={v.name} value={v.name}>{voiceLabel(v)}</option>)}
              </select>
            </div>
            {voice.card.variant_of && (
              <div>
                <label className={label} htmlFor="ve-variant">{t("voices.variantName")}</label>
                <input id="ve-variant" value={variant} onChange={(e) => setVariant(e.target.value)} onBlur={() => { if (variant.trim() && variant.trim() !== voice.card.variant) void setCard({ variant: variant.trim() }); }} placeholder={t("voices.variantHint")} className={field} />
              </div>
            )}
          </div>
        )}
        </fieldset>
        <div>
          <div className="flex items-center justify-between mb-1">
            <label className={label + " mb-0"} htmlFor="ve-text">{t("voices.transcript")} <Hint text={t("voices.transcriptHint")} /></label>
            <span className="text-[10px] text-[var(--color-muted)]">{voice.transcript ? (voice.card.transcript_auto ? t("voices.transcriptAuto") : t("voices.transcriptManual")) : t("voices.transcriptNoneShort")}</span>
          </div>
          <textarea id="ve-text" readOnly={busy === "rename"} value={transcript} onChange={(e) => { edits.current++; setDraft(e.target.value); }} rows={4} placeholder={t("voices.transcriptHint")} className={`${field} resize-y leading-relaxed`} />
          <button onClick={transcribe} disabled={!!busy} className="mt-1.5 inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[12px] text-[var(--color-accent-2)] hover:border-[var(--color-accent)] disabled:opacity-40">
            {busy === "transcribe" ? <Loader2 size={12} className="animate-spin" /> : <ScanText size={12} />}{t("voices.transcribe")}
          </button>
        </div>
        <RefNeeds hasText={!!voice.transcript?.trim()} />
        <div>
          <div className="flex flex-wrap gap-1.5 items-center justify-between mb-1">
            <span className={label + " mb-0"}>{t("voices.pieces")} <Hint text={t("voices.piecesHint")} /></span>
            <button onClick={findPieces} disabled={!!busy || searching || (pieceSource === "original" && !voice.original)}
              className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[12px] text-[var(--color-accent-2)] hover:border-[var(--color-accent)] disabled:opacity-40">
              {searching ? <Loader2 size={12} className="animate-spin" /> : <Crop size={12} />}{t("voices.findPieces")}
            </button>
            <button disabled={!!busy} onClick={() => { clearPieces(); setPieceSource("current"); setTrimming((v) => !v); }} aria-pressed={trimming}
              className="ml-1.5 inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[12px] text-[var(--color-accent-2)] hover:border-[var(--color-accent)]">
              <Scissors size={12} />{t("voices.trimOpen")}
            </button>
          </div>
          <label className="flex items-center gap-2 text-[12px]">
            {t("voices.pieceSource")}
            <select id="ve-piece-source" value={pieceSource} disabled={!!busy} className={field}
              onChange={(e) => { setPieceSource(e.target.value as typeof pieceSource); setKept(null); setError(null); setTrimming(false); }}>
              <option value="current">{t("voices.pieceCurrent")}</option>
              <option value="original" disabled={!voice.original}>{t("voices.pieceOriginal")}</option>
              <option value="auto">{t("voices.pieceAuto")}</option>
            </select>
          </label>
          <p className="my-1.5 text-[11px] text-[var(--color-muted)]">{t(voice.original ? "voices.originalAvailable" : "voices.originalUnavailable")}</p>
          <label className="mb-2 flex items-start gap-2 text-[12px] cursor-pointer">
            <input type="checkbox" disabled={!!busy} checked={voice.card.rotate} onChange={(e) => void setCard({ rotate: e.target.checked })} className="mt-0.5 w-3.5 h-3.5 accent-[var(--color-accent)]" />
            <span>{t("voices.rotate")} <Hint text={t("voices.rotateHint", { s: refLimit })} /></span>
          </label>
          {trimming && <div className="mb-2"><RefTrim key={sampleUrl} url={sampleUrl} limit={refLimit} busy={!!busy} onApply={trim} /></div>}
          {pieces && <p role="status" className="mb-2 text-[12px]">{t("voices.pieceResult", {
            source: t(pieces.source === "original" ? "voices.pieceOriginal" : "voices.pieceCurrent"), duration: seconds(pieces.duration), limit: seconds(pieces.max_len),
          })}</p>}
          {pieces && pieces.candidates.length === 0 && <p className="text-[12px] text-[var(--color-muted)]">{t("voices.noPieces")}</p>}
          {pieces && pieces.candidates.length > 0 && (
            <>
            <label className="block mb-2 text-[12px]">{t("voices.pieceName")}
              <input id="ve-keep-as" value={keepAs} disabled={!!busy} onChange={(e) => setKeepAs(e.target.value)} className={field} maxLength={48} />
            </label>
            {kept && <p role="status" className="mb-2 text-[12px] break-words">{t("voices.pieceSaved", { name: kept })}</p>}
            <ul className="space-y-1.5">
              {pieces.candidates.map((c, i) => (
                <li key={`${c.start}-${c.end}`} className={`rounded-lg border p-2 ${i === 0 ? "border-[var(--color-accent)]" : "border-[var(--color-border)]"} bg-[var(--color-surface-2)]`}>
                  <div className="flex flex-wrap items-center gap-2">
                    <button disabled={!!busy} onClick={() => playPiece(i, c)} {...named(t(playingPiece === i ? "voices.stop" : "voice.preview"))} className="p-1 rounded-md text-[var(--color-text)] hover:text-[var(--color-accent)]">{playingPiece === i ? <Pause size={13} /> : <Play size={13} />}</button>
                    <span className="mono text-[11px] tabnum">{seconds(c.duration)} {t("settings.sec")}</span>
                    <span className="mono text-[11px] text-[var(--color-muted)] tabnum">{t("voices.snr", { db: Math.round(c.snr_db) })}</span>
                    <span className="mono text-[11px] text-[var(--color-muted)] tabnum">{t("voices.pause", { s: seconds(c.max_pause) })}</span>
                    {i === 0 && <span className="text-[10px] uppercase tracking-wide text-[var(--color-accent)]">{t("voices.best")}</span>}
                  </div>
                  <div className="mt-1 text-[11px] leading-snug text-[var(--color-muted)] line-clamp-2">{c.text}</div>
                  {c.issues.length > 0 && <div className="mt-1 flex flex-wrap gap-1">{c.issues.map((k) => <span key={k} className="text-[10px] px-1.5 py-0.5 rounded bg-[color-mix(in_oklab,var(--color-warn)_14%,transparent)] text-[var(--color-warn)]">{t(`voices.issue_${k}`)}</span>)}</div>}
                  <div className="mt-2 flex flex-wrap justify-end gap-2">
                    <button onClick={() => applyPiece(c, true)} disabled={!!busy || !keepAs.trim() || keepAs.trim() === voice.name}
                      className="px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] disabled:opacity-40">{t("voices.pieceKeep")}</button>
                    <button onClick={() => applyPiece(c, false)} disabled={!!busy} className="px-2 py-1 rounded-md bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[11px] font-semibold disabled:opacity-40">{t("voices.usePiece")}</button>
                  </div>
                </li>
              ))}
            </ul>
            </>
          )}
        </div>
        {level && (
          <div className="flex items-center gap-2 text-[12px]">
            <span className={`mono tabnum ${level.quiet ? "text-[var(--color-warn)]" : "text-[var(--color-muted)]"}`}>{t("voices.refLevel", { lufs: level.lufs.toFixed(1) })}</span>
            {level.quiet && (
              <Tip text={t("voices.levelHint")}><button onClick={levelUp} disabled={!!busy} className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40">
                {busy === "level" ? <Loader2 size={12} className="animate-spin" /> : <Volume2 size={12} />}{t("voices.levelUp")}
              </button></Tip>
            )}
          </div>
        )}
        <div className="flex flex-wrap gap-2">
          {voice.original ? (
            <button onClick={restore} disabled={!!busy} className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40">
              {busy === "restore" ? <Loader2 size={12} className="animate-spin" /> : <RotateCcw size={12} />}{t("voices.restore")}
            </button>
          ) : null}
          <Tip text={t("voices.cleanHint")}><button onClick={clean} disabled={!!busy} className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40">
            {busy === "clean" ? <Loader2 size={12} className="animate-spin" /> : <Sparkles size={12} />}{voice.card.cleaned ? t("voices.cleanAgain") : t("voices.clean")}
          </button></Tip>
          <Tip text={t("voices.denoiseHint")}><span className="inline-flex items-stretch rounded-lg border border-[var(--color-border)] focus-within:border-[var(--color-accent)]">
            <button onClick={denoise} disabled={!!busy} className="inline-flex items-center gap-1.5 px-2.5 py-1.5 text-[12px] hover:text-[var(--color-accent)] disabled:opacity-40">
              {busy === "denoise" ? <Loader2 size={12} className="animate-spin" /> : <AudioLines size={12} />}{t("voices.denoise")}
            </button>
            <select value={denoiseDb} onChange={(e) => setDenoiseDb(Number(e.target.value))} disabled={!!busy} aria-label={t("denoise.strength")} className="bg-transparent border-l border-[var(--color-border)] px-1.5 text-[11px] text-[var(--color-muted)] focus:outline-none">
              {DENOISE_LEVELS.map((db) => <option key={db} value={db}>{db ? t("denoise.db", { db }) : t("denoise.full")}</option>)}
            </select>
          </span></Tip>
          <button onClick={() => setConfirmDelete(true)} disabled={!!busy} className="ml-auto inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] text-[var(--color-muted)] hover:text-[var(--color-warn)] hover:border-[var(--color-warn)] disabled:opacity-40">
            <Trash2 size={12} />{t("voices.delete")}
          </button>
        </div>
        {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
        <div className="sticky bottom-0 pt-2 flex justify-end gap-2">
          <button onClick={close} className="px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[13px] hover:border-[var(--color-accent)]">{t("voices.close")}</button>
          <button onClick={saveText} disabled={!dirty || !!busy} className="px-4 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
            {busy === "text" || busy === "rename" ? <Loader2 size={13} className="animate-spin" /> : t("voices.save")}
          </button>
        </div>
      </aside>
      {confirmDelete && (
        <ConfirmDialog title={t("voices.deleteTitle")} message={t("voices.deleteMessage", { name: voiceLabel(voice) })} confirmLabel={t("voices.delete")} danger
          onCancel={() => setConfirmDelete(false)}
          onConfirm={async () => { await api.voicesDelete(voice.name); setConfirmDelete(false); onDeleted(); }} />
      )}
    </div>
  );
}
