import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import type { ProfileProps, Rule, Scope } from "../lib/modelRoutes";
import Hint from "./Hint";

const latency = ["very_high", "low", "very_low", "ultra_low", "asr_la0", "asr_la3", "asr_la6", "asr_la13"] as const;
const maximum = 2147483647;
const fields = [
  { scope: "session", key: "pre_encode_block_frames", labelKey: "block", minimum: 0, maximum, initial: 0 },
  { scope: "session", key: "graph_arena_mb", labelKey: "graph", minimum: 1, maximum, initial: 64 },
  { scope: "session", key: "weight_context_mb", labelKey: "weight", minimum: 1, maximum, initial: 8 },
  { scope: "request", key: "speaker_threshold", labelKey: "threshold", minimum: 0, maximum: 1, initial: 0.5 },
] as const;

type Field = typeof fields[number];
type Parameter = Field["key"] | "latency_profile";
type DiarProps = ProfileProps & {
  session: Partial<Record<Parameter, number | string>>;
  request: Partial<Record<Parameter, number | string>>;
  rules: Record<Scope, Partial<Record<Parameter, Rule>>>;
  onChange: (scope: Scope, key: Parameter, value: number | string | undefined) => boolean;
};

function validNumber(field: Field, value: unknown): value is number {
  return typeof value === "number" && value >= field.minimum && value <= field.maximum
    && (field.scope === "request" || Number.isSafeInteger(value));
}

function supported(props: ProfileProps): props is DiarProps {
  const { rules, session, request } = props as DiarProps;
  if (!rules?.session || !rules.request || Object.keys(rules).length !== 2
    || Object.keys(rules.session).length !== 4 || Object.keys(rules.request).length !== 1) return false;
  const profile = rules.session.latency_profile;
  if (profile?.type !== "string" || Object.keys(profile).length !== 2 || !Array.isArray(profile.enum)
    || profile.enum.length !== latency.length || !latency.every((name, index) => profile.enum[index] === name)) return false;
  if (!fields.every(field => {
    const rule = rules[field.scope][field.key];
    return rule && "minimum" in rule && rule.type === (field.scope === "session" ? "integer" : "number")
      && Object.keys(rule).length === 3 && rule.minimum === field.minimum && rule.maximum === field.maximum;
  })) return false;
  return (["session", "request"] as const).every(scope => {
    const values = scope === "session" ? session : request;
    return values && typeof values === "object" && !Array.isArray(values) && Object.entries(values).every(([key, value]) => {
      if (scope === "session" && key === "latency_profile") return latency.some(name => name === value);
      return fields.some(field => field.scope === scope && field.key === key && validNumber(field, value));
    });
  });
}

function NumericField({ field, profile }: { field: Field; profile: DiarProps }) {
  const { t, i18n } = useTranslation();
  const id = useId();
  const [draft, setDraft] = useState<string>();
  const [rejected, setRejected] = useState(false);
  const saved = profile[field.scope][field.key];
  const separator = Intl.NumberFormat(i18n.language).format(0.5)[1];
  const format = (value: number | string) => String(value).replace(".", separator);
  const text = draft ?? (saved === undefined ? "" : format(saved));
  const normalized = text.replace(separator, ".");
  const decimal = field.scope === "request";
  const value = Number(normalized);
  const valid = (decimal ? /^(?:0*\.\d+|0*1(?:\.0+)?|0+)$/ : /^\d+$/).test(normalized)
    && validNumber(field, value) && !(value === 0 && /[1-9]/.test(normalized));
  const invalid = draft !== undefined && !valid;

  function edit(next?: string) {
    setDraft(next);
    setRejected(false);
  }
  function save(next: number | undefined) {
    if (!profile.allowed || (next !== undefined && !valid)) return;
    if (profile.onChange(field.scope, field.key, next)) edit();
    else setRejected(true);
  }

  return <div className="min-w-0">
    <label htmlFor={id}>{t(`nemoDiar.${field.labelKey}`)}</label>{" "}
    <Hint text={t(`nemoDiar.${field.labelKey}Hint`)} />
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      <input id={id} inputMode={decimal ? "decimal" : "numeric"} value={text}
        placeholder={format(field.initial)} disabled={!profile.allowed}
        aria-invalid={invalid || rejected} aria-describedby={invalid || rejected ? id + "-error" : undefined}
        className="min-w-0 flex-[1_1_8rem] rounded-md border border-border bg-surface-2 p-1 focus-visible:outline-accent"
        onChange={event => edit(event.currentTarget.value)}
        onKeyDown={event => {
          if (draft === undefined || event.nativeEvent.isComposing) return;
          if (event.key === "Escape" || event.key === "Enter") {
            event.preventDefault();
            event.stopPropagation();
            if (event.key === "Escape") edit();
            else save(value);
          }
        }} />
      {draft !== undefined && <>
        <button type="button" disabled={!profile.allowed || !valid} onClick={() => save(value)}
          className="text-accent disabled:text-muted">{t("nemoDiar.apply")}</button>
        <button type="button" onClick={() => edit()}>{t("nemoDiar.cancel")}</button>
      </>}
      {saved !== undefined && <button type="button" disabled={!profile.allowed}
        onClick={() => save(undefined)}>{t("nemoDiar.reset")}</button>}
    </div>
    {(invalid || rejected) && <p id={id + "-error"} role="alert" className="text-warn">
      {rejected ? t("speech.engineUnavailable") : decimal ? t("nemoDiar.range")
        : t("nemoDiar.integer", { min: field.minimum, max: maximum.toLocaleString(i18n.language) })}
    </p>}
  </div>;
}

function Controls({ profile }: { profile: DiarProps }) {
  const { t } = useTranslation();
  const id = useId();
  const [rejected, setRejected] = useState(false);
  return <fieldset disabled={!profile.allowed} className="min-w-0 space-y-2 wrap-anywhere text-xs">
    <legend className="max-w-full font-medium">{t("nemoDiar.title")}</legend>
    <p className="text-muted">{t("nemoDiar.scope")} <Hint text={t("nemoDiar.hint")} /></p>
    <div>
      <label htmlFor={id}>{t("nemoDiar.latency")}</label>{" "}
      <Hint text={t("nemoDiar.latencyHint")} />
      <select id={id} disabled={!profile.allowed} value={profile.session.latency_profile ?? ""}
        className="block w-full min-w-0 rounded-md border border-border bg-surface-2 p-1 focus-visible:outline-accent"
        onChange={event => {
          const value = event.currentTarget.value;
          if (!profile.allowed || (value && !latency.some(name => name === value))) return;
          setRejected(!profile.onChange("session", "latency_profile", value || undefined));
        }}>
        <option value="">{t("nemoDiar.default")}</option>
        {latency.map(name => <option key={name} value={name}>
          {name === "very_high" || name === "low" || name === "very_low" || name === "ultra_low"
            ? t(`nemoDiar.${name}`) : t("nemoDiar.lookahead", { count: Number(name.slice(6)) })}
        </option>)}
      </select>
      {rejected && <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>}
    </div>
    {fields.map(field => <NumericField key={field.key + ":" + profile[field.scope][field.key]}
      field={field} profile={profile} />)}
  </fieldset>;
}

export default function NemoDiarControls(props: ProfileProps) {
  const { t } = useTranslation();
  if (props.stage !== "asr" || !props.release_id?.trim() || props.release_id !== props.selectedReleaseId
    || !props.route_id?.trim() || props.unavailableModel) {
    return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
  }
  if (!supported(props)) {
    return <p role="status" className="text-warn wrap-anywhere">{t("nemoDiar.missingContract")}</p>;
  }
  return <Controls key={props.route_id + ":" + props.allowed} profile={props} />;
}
