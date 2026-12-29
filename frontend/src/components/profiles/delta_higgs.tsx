import { useTranslation } from "react-i18next";
import { parameters, type ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

// eslint-disable-next-line react-refresh/only-export-components -- The slot registry reads identity and Renderer from the same module.
export const identity = { slug: "delta_higgs", stages: ["tts"] } as const;

const release = "c6e9db5a2062c15accc1b9bfa54d927bbdb124dc";
const prefill = "reference_prefill_mode";
const retry = "retry_on_token_limit";
const modes = ["auto", "exact", "full"] as const;
type Prefill = typeof modes[number];

function isMode(value: unknown): value is Prefill {
  return modes.some(mode => mode === value);
}

function supportsPrefill(props: ProfileProps): props is ProfileProps & {
  session: { reference_prefill_mode?: Prefill };
  onChange: (scope: "session", key: typeof prefill, value: Prefill | undefined) => boolean;
} {
  const rule: unknown = Object.entries(props.rules.session).find(([key]) => key === prefill)?.[1];
  return Object.hasOwn(parameters, prefill) && !!rule && typeof rule === "object"
    && "type" in rule && rule.type === "string" && "enum" in rule && Array.isArray(rule.enum)
    && rule.enum.length === modes.length && rule.enum.every(isMode) && new Set(rule.enum).size === modes.length;
}

function supportsRetry(props: ProfileProps): props is ProfileProps & {
  request: { retry_on_token_limit?: boolean };
  onChange: (scope: "request", key: typeof retry, value: boolean | undefined) => boolean;
} {
  return "mode" in props && props.mode === "offline" && Object.hasOwn(parameters, retry)
    && Object.entries(props.rules.request).some(([key, rule]) => key === retry && rule.type === "boolean");
}

export function Renderer(props: ProfileProps) {
  const { t } = useTranslation();
  if (props.stage !== "tts" || props.release_id !== release || !supportsPrefill(props)) {
    return <div role="status" className="space-y-1 text-xs text-warn wrap-anywhere">
      <p>{t("modelDeltaHiggs.unavailable")}</p>
      <p>{t("modelDeltaHiggs.policy")}</p>
      <p>{t("modelDeltaHiggs.telemetry")}</p>
    </div>;
  }
  const mode = props.session.reference_prefill_mode;
  const offline = supportsRetry(props);
  if ((mode !== undefined && !isMode(mode)) || Object.keys(props.session).some(key => key !== prefill)
    || Object.entries(props.request).some(([key, value]) => !offline || key !== retry || typeof value !== "boolean")) {
    return <p role="alert" className="text-warn">{t("modelSettings.invalid")}</p>;
  }
  return <div className="min-w-0 space-y-2 text-xs text-muted wrap-anywhere">
    <label className="block">{t("modelDeltaHiggs.reference")}
      <select className="mt-1 w-full min-w-0 rounded-md border border-border bg-surface p-1 text-text focus-visible:outline-accent"
        value={mode ?? ""} disabled={!props.allowed} onChange={event => {
          const value = event.currentTarget.value;
          if (props.allowed && (value === "" || isMode(value))) props.onChange("session", prefill, value || undefined);
        }}>
        <option value="">{t("modelSpeech.builtin")}</option>
        {modes.map(value => <option key={value} value={value}>{t(`modelDeltaHiggs.${value}`)}</option>)}
      </select>
    </label>
    <p>{t("modelDeltaHiggs.cache")} <Hint text={t("modelDeltaHiggs.fullHint")} /></p>
    {offline && <label className="flex items-start gap-2 text-text">
      <input type="checkbox" className="accent-accent focus-visible:outline-accent"
        checked={props.request.retry_on_token_limit === true} disabled={!props.allowed}
        onChange={event => {
          if (props.allowed) props.onChange("request", retry, event.currentTarget.checked || undefined);
        }} />
      {t("modelDeltaHiggs.retry")}
    </label>}
    <p role="status">{t("modelDeltaHiggs.policy")}</p>
    <p className="text-warn">{t("modelDeltaHiggs.telemetry")}</p>
  </div>;
}
