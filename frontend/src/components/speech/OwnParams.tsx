import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { blockSeed } from "../../lib/blockEdits";
import { useEngines } from "../../lib/engines";
import type { ParamSpec, SpeechParams } from "../../lib/speech";
import Hint from "../Hint";
import ModelSpeechProfile from "./ModelSpeechProfile";
import VoxAdapterPicker from "./VoxAdapterPicker";
import { voxParent, type VoxParent } from "../../lib/voxAdapterChoice";

import { PARAM_LABEL } from "./paramLabel";

type SeedControl = NonNullable<ReturnType<typeof blockSeed>>;

function SeedField({ seed, params, own, field }: { seed: SeedControl; params: SpeechParams; own: boolean; field: string }) {
  const { t, i18n } = useTranslation();
  const { override, projectBase, next, commit } = seed;
  const base = own && override !== undefined ? override ?? projectBase : params.seed;
  const [draft, setDraft] = useState(String(base));
  const valid = /^\d+$/.test(draft) && Number(draft) <= 2147483647;
  const format = (n: number) => n.toLocaleString(i18n.language, { useGrouping: false });
  const random = params.seed_mode === "random";
  const forecast = next && next.base === base && next.mode === params.seed_mode && draft === String(base);
  return (
    <div className="mt-1 space-y-1">
      {own && <>
        <label className="block">{t("fk009.base")}
          <input inputMode="numeric" className={field} value={draft} aria-invalid={!valid}
            onChange={event => setDraft(event.target.value)} />
        </label>
        {!valid && <p role="alert">{t("fk009.invalid")}</p>}
        <div className="flex flex-wrap gap-2">
          <button type="button" className="underline disabled:opacity-40" disabled={!valid || Number(draft) === override}
            onClick={() => commit({ seed_override: Number(draft) })}>{t("fk009.set")}</button>
          <button type="button" className="underline disabled:opacity-40" disabled={override === null && draft === String(base)}
            onClick={() => {
              setDraft(String(projectBase));
              if (override !== null) commit({ seed_override: null });
            }}>{t("fk009.reset", { seed: format(projectBase) })}</button>
        </div>
        <p>{override === null ? t("fk009.project") : override === undefined ? t("fk009.legacy") : t("fk009.own")}</p>
      </>}
      {random ? <p>{t("fk009.random")}</p> : forecast && (
        <p role="status">{t("fk009.next", { take: format(next.take), seed: format(next.seed) })}</p>
      )}
    </div>
  );
}

/** Sampling of a speaker or a block of its own: off, it takes what it inherits; on, it starts from that and changes. */
export default function OwnParams({ engine, value: saved, inherited, onChange, label, seed, pid = "", oneVoice, adapterParent }: {
  engine: string; value: SpeechParams | null | undefined; inherited: SpeechParams; onChange: (v: SpeechParams | null) => void;
  label: string; seed?: SeedControl; pid?: string; oneVoice?: boolean; adapterParent?: VoxParent;
}) {
  const { t } = useTranslation();
  const caps = useEngines()?.find((e) => e.id === engine);
  const value = saved?.inherit_sampling ? null : saved;
  const params = value ?? inherited;
  const choice = saved?.voxcpm_adapter;
  const supported = seed && caps?.deterministic_seed && caps.seed_modes.includes(params.seed_mode);
  if (!caps) return null;
  const sampling = { ...inherited };
  delete sampling.voxcpm_adapter;
  delete sampling.inherit_sampling;
  const adapterOnly = { ...sampling, inherit_sampling: true };
  delete adapterOnly.model_profile;
  const picker = engine === "voxcpm2" && !oneVoice && (
    <VoxAdapterPicker key={pid} pid={pid} value={choice} parent={adapterParent ?? voxParent(inherited)}
      onChange={next => {
        if (next.mode === "inherit") {
          if (!value) return onChange(null);
          const own = { ...value };
          delete own.voxcpm_adapter;
          onChange(own);
        } else onChange({ ...(saved ?? adapterOnly), voxcpm_adapter: next });
      }} />
  );
  if (!caps.params.length && !supported) return picker || null;
  const specs = caps.params;
  const clamp = (raw: string, spec: ParamSpec) => { const n = Number(raw); const v = Number.isFinite(n) ? Math.min(spec.max, Math.max(spec.min, n)) : spec.default; return spec.kind === "int" ? Math.round(v) : v; };
  const field = "mt-0.5 w-full bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-1.5 py-0.5 text-[11px] mono";
  return (
    <div className="text-[11px] text-[var(--color-muted)]">
      {picker}
      <label className="flex items-center gap-1.5 cursor-pointer">
        <input type="checkbox" checked={!!value} disabled={oneVoice} onChange={(e) => {
          const params = e.target.checked
            ? { ...sampling, ...(choice && { voxcpm_adapter: choice }) }
            : choice && choice.mode !== "inherit" ? { ...adapterOnly, voxcpm_adapter: choice } : null;
          if (supported) seed.commit(params ? { params, seed_override: null } : { params });
          else onChange(params);
        }} className="w-3.5 h-3.5 accent-[var(--color-accent)]" />
        {label} <Hint text={t("hint.ownParams")} />
      </label>
      {engine === "audio8" && <ModelSpeechProfile inherited={!value} value={params.model_profile}
        onChange={profile => {
          if (!value) return;
          const next = { ...value };
          if (profile) next.model_profile = profile;
          else delete next.model_profile;
          onChange(next);
        }} />}
      {value && (
        <div className="mt-1 grid grid-cols-2 gap-1.5">
          {specs.map((spec) => {
            const meta = PARAM_LABEL[spec.key];
            return (
              <label key={spec.key}>{meta.label.startsWith("speech.") ? t(meta.label as "speech.temperature") : meta.label} <Hint text={t(meta.hint as "speech.topKHint")} />
                <input type="number" step={spec.step} min={spec.min} max={spec.max} value={value[spec.key]} onChange={(e) => onChange({ ...value, [spec.key]: clamp(e.target.value, spec) })} className={field} />
              </label>
            );
          })}
        </div>
      )}
      {supported && <>
        {value && <label className="block mt-1">{t("speech.seed")}
          <select className={field} value={value.seed_mode} onChange={event => {
            const mode = caps.seed_modes.find(item => item === event.target.value);
            if (mode) seed.commit({ params: { ...value, seed_mode: mode } });
          }}>
            {caps.seed_modes.map(mode => <option key={mode} value={mode}>{t(`speech.seed_${mode}`)}</option>)}
          </select>
        </label>}
        <SeedField key={`${engine}:${!!value}:${params.seed_mode}:${params.seed}:${seed.override}:${seed.projectBase}`}
          seed={seed} own={!!value} params={params} field={field} />
      </>}
    </div>
  );
}
