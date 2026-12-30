import { useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { api, slot } from "../../lib/api";
import VoiceRecorder from "../voices/VoiceRecorder";
import VoicePreview from "../voices/VoicePreview";
import { prettyVoice, recentVoices, rememberVoice, useVoices, voiceLabel } from "../../lib/voices";
import { isCloudEngine, matWav, useEngines, useMatCam } from "../../lib/engines";
import { DUB_LANGS } from "../../lib/i18n";
import { MAT3, matReady, type EngineCaps, type OwnRef } from "../../lib/speech";
import Combobox, { type ComboOption } from "../Combobox";
import ActingHelp from "../performance/ActingHelp";
import VoiceVariants, { type VariantChoices } from "./VoiceVariants";

type BlockSelection = {
  voice: string | null;
  lang: string;
  ownRef?: OwnRef | null;
  matchPrevious?: boolean;
  variants: VariantChoices | null;
};

// The saved override is editable even when synthesis uses another source.
function blockSource(caps: EngineCaps, { voice, ownRef, matchPrevious }: BlockSelection) {
  if (caps.needs_voice && !voice) return { kind: "required" } as const;
  if (isCloudEngine(caps.id)) return { kind: "cloud", provider: caps.name } as const;
  const preset = voice === null ? caps.presets[0] : caps.presets.find((p) => p.id === voice);
  if (preset) return { kind: "preset", preset } as const;
  if (caps.presets.length && caps.clone === "none" && voice) return { kind: "incompatible", voice } as const;
  if (matchPrevious) return { kind: "previous" } as const;
  if (ownRef?.file) return { kind: "reference", ref: ownRef } as const;
  if (voice) return { kind: "library", voice } as const;
  return { kind: "base" } as const;
}

/** A voice from the library, or the engine's own base voice (no clone); for an engine with voices of its own, those
 * first — alone when it does not clone, beside the library when it does. `inherit` adds "as the project". */
const RECORD = "\u0000record";

export default function VoicePicker({ value, onChange, inherit, label, className, engine, block, mannerSpeaker }: {
  mannerSpeaker?: string;
  value: string | null;
  onChange: (v: string | null) => void;
  inherit?: string;
  label: string;
  className?: string;
  engine?: string;
  block?: BlockSelection;
}) {
  const { t } = useTranslation();
  const { listing, error, reload } = useVoices();
  const [recording, setRecording] = useState<boolean | null>(null);
  const caps = useEngines()?.find((e) => e.id === engine);
  const mat = engine === MAT3;
  const cam = useMatCam(mat);
  const source = caps && block ? blockSource(caps, block) : undefined;
  const presets = mat ? [] : caps?.presets ?? [];
  const clones = !presets.length || caps?.clone !== "none";
  const style = className ?? "bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2 py-1.5 text-[12px] max-w-full";
  const outer = style.split(/\s+/).filter((c) => /^(m[trblxy]?-|w-|max-w-|min-w-)/.test(c));
  const inner = style.split(/\s+/).filter((c) => !outer.includes(c));
  const voices = clones && listing ? listing.voices
    .filter(v => !mat || (cam?.ready && matReady(caps) && matWav(v) && !listing.broken.some(b => b.name === v.name)))
    .filter(v => !block || !presets.some(p => p.id === v.name))
    .sort((a, b) => Number(b.card.favorite) - Number(a.card.favorite) || voiceLabel(a).localeCompare(voiceLabel(b))) : [];
  const known = presets.some((p) => p.id === value) || (mat ? voices.some(v => v.name === value) : clones && listing?.voices.some((v) => v.name === value));
  const checkSaved = !block || ((source?.kind === "library" || source?.kind === "incompatible") && source.voice === value);
  const missing = checkSaved && !known && (!engine || caps) && (!clones || (listing && !error));
  const own = presets.length > 0 ? t("speech.engineVoices") : undefined;
  const recent = recentVoices().filter((name) => voices.some((v) => v.name === name));
  const lib = (presets.length > 0 || recent.length > 0) && voices.length > 0 ? t("speech.libraryClone") : undefined;
  const voiceOption = (v: (typeof voices)[number], group: string | undefined): ComboOption => ({
    value: v.name,
    label: `${v.card.favorite ? "★ " : ""}${voiceLabel(v)}${v.card.lang ? ` · ${v.card.lang.toUpperCase()}` : ""}`,
    search: `${prettyVoice(v.name)} ${v.card.gender} ${v.card.age} ${v.card.description ?? ""} ${(v.card.tags ?? []).join(" ")}`,
    group,
    action: !error && v.audio && v.size > 0 && v.card.kind !== "preset"
      ? (buttonRef, shortcut) => <VoicePreview voice={v} buttonRef={buttonRef} shortcut={shortcut} />
      : undefined,
  });
  const options: ComboOption[] = [
    ...(inherit ? [{ value: "", label: inherit }]
      : caps?.needs_voice ? [{ value: "", label: t("speech.pickVoice"), disabled: true }]
      : !presets.length ? [{ value: "", label: t(mat ? "mat3.generated" : "speech.baseVoice") }] : []),
    ...(missing && value ? [{ value, disabled: mat, label: t(!clones ? "speech.voiceNotPreset" : "speech.voiceMissing", { name: prettyVoice(value) }) }] : []),
    ...presets.map((p) => ({
      value: p.id,
      label: `${p.name} · ${t(p.gender === "female" ? "voice.g_female" : "voice.g_male")}${p.native ? ` · ${t(`speech.native_${p.native}` as "speech.native_en")}` : ""}`,
      hint: String(t(`presetVoice.${caps?.id}.${p.id}` as "presetVoice.supertonic.F1", { defaultValue: p.description })),
      group: own,
    })),
    ...recent.flatMap((name) => voices.filter((v) => v.name === name).map((v) => voiceOption(v, t("speech.recentVoices")))),
    ...voices.filter((v) => !recent.includes(v.name)).map((v) => voiceOption(v, lib)),
    ...(clones && !mat ? [{ value: RECORD, label: t("speech.recordVoice"), group: lib }] : []),
  ];
  const record = () => { api.capabilities().then((c) => setRecording((slot(c.selection ?? undefined, "voice_clean") ?? "1") !== "0"), () => setRecording(true)); };
  const picker = (<>
    <Combobox value={value ?? ""} options={options} onChange={(v) => { if (v === RECORD) { record(); return; } if (v && voices.some((x) => x.name === v)) rememberVoice(v); onChange(v || null); }} label={label} noResults={t("speech.noVoiceFound")}
      className={outer.join(" ")} inputClassName={`w-full text-[var(--color-text)] ${inner.join(" ")} focus:border-[var(--color-accent)] focus:outline-none`} />
    {mat && <span className="block text-xs text-muted" role="status">
      {t("mat3.wav")} {cam?.error || error || (cam && !cam.ready && t("mat3.noCam"))}
    </span>}
  </>);
  const control = recording === null ? picker : (
    <>
      {picker}
      {createPortal(<VoiceRecorder clean={recording} onClose={() => setRecording(null)} onRecorded={(name) => { reload(); rememberVoice(name); onChange(name); }} />, document.body)}
    </>
  );
  if (!block) return mannerSpeaker === undefined ? control : <>{control}<ActingHelp speaker={mannerSpeaker} /></>;

  const entry = source?.kind === "library" && !error ? listing?.voices.find((v) => v.name === source.voice) : undefined;
  const lang = block.lang.toLowerCase();
  const voiceLang = (source?.kind === "preset" ? source.preset.native : entry?.card.lang)?.toLowerCase();
  const mismatch = voiceLang && voiceLang !== lang && DUB_LANGS.some((l) => l.code === lang) && DUB_LANGS.some((l) => l.code === voiceLang);
  const needsText = caps?.ref_text_required && (source?.kind === "reference" ? !source.ref.text.trim() : entry && !entry.transcript?.trim());
  let description: string;
  switch (source?.kind) {
    case "cloud": description = `${t("speech.projectSettings")} · ${source.provider} · ${t("speech.cloudVoiceDefault")}`; break;
    case "preset": description = `${t("speech.engineVoices")}: ${source.preset.name}`; break;
    case "previous": description = t("directorPreviousUi.linked"); break;
    case "reference": description = `${t("speech.ownRef")}: ${source.ref.file}`; break;
    case "required": description = t("speech.pickVoice"); break;
    case "incompatible": description = t("speech.voiceNotPreset", { name: prettyVoice(source.voice) }); break;
    case "base": description = t(mat ? "mat3.generated" : "speech.baseVoice"); break;
    case "library":
      if (error) description = t("voice.catalogFailed", { error });
      else if (!listing) description = t("talk.voiceLoading");
      else if (!entry) description = t("speech.voiceMissing", { name: prettyVoice(source.voice) });
      else description = `${t("speech.libraryClone")}: ${voiceLabel(entry)}`;
      break;
    default: description = t("engineTable.loading");
  }
  return (
    <div className="col-span-full grid items-center gap-2 @md:grid-cols-2 text-[11px] text-[var(--color-muted)]">
      <label className="min-w-0">{label}{control}</label>
      <div role="status" className="min-w-0 wrap-anywhere">
        <div>{t("speech.blockLang")}: {lang === "auto" ? t("speech.langAuto") : lang.toUpperCase() || "—"} · {description}</div>
        {source && block.ownRef?.file && <div>{t(source.kind === "reference" ? "speech.blockRefPriority" : "speech.blockRefInactive")}</div>}
        {mismatch && <div className="text-[var(--color-warn)]">{t("speech.voiceLanguageMismatch", { lang: lang.toUpperCase(), voiceLang: voiceLang.toUpperCase() })}</div>}
        {needsText && <div className="text-[var(--color-warn)]">{t("speech.voiceTranscriptRequired")}</div>}
      </div>
      {!mat && block.variants && <VoiceVariants variants={block.variants} active={entry?.name ?? null} onChange={onChange} />}
    </div>
  );
}
