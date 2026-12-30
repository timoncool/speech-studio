import { useTranslation } from "react-i18next";
import Hint from "../Hint";
import { parameters, validRule, validValue, type ProfileProps } from "../../lib/modelRoutes";

// eslint-disable-next-line react-refresh/only-export-components -- The slot registry reads identity and Renderer from the same module.
export const identity = { slug: "delta_audio8", stages: ["tts"] } as const;

const keys = { session: ["incremental_streaming"], request: ["seed", "stream_chunk_frames"] } as const;
const field = "min-w-0 w-full rounded-md border border-border bg-surface px-2 py-1 focus-visible:outline-accent";

export function Renderer({ stage, allowed, rules, session, request, onChange }: ProfileProps) {
  const { t, i18n } = useTranslation();
  if (stage !== "tts") return <p role="status" className="text-warn">{t("speech.engineUnavailable")}</p>;
  const incremental = rules.session?.incremental_streaming;
  const scopes = ["session", "request"] as const;
  return <>
    {incremental?.type !== "boolean" || !validRule(incremental)
      ? <p role="status" className="text-warn">{t("audio8Session.unavailable")}</p>
      : <p className="text-muted">{t("audio8Session.latency")} <Hint text={t("audio8Session.hint")} /></p>}
    {scopes.map(scope => {
      const fields = keys[scope].map(key => {
        const rule = rules[scope]?.[key];
        if (!rule || !validRule(rule) || rule.type !== (key === "incremental_streaming" ? "boolean" : "integer")) return null;
        const change = (raw: string) => {
          if (!allowed) return;
          if (!raw) { onChange(scope, key, undefined); return; }
          if (rule.type === "boolean" && raw !== "true" && raw !== "false") return;
          const next = rule.type === "boolean" ? raw === "true" : Number(raw);
          if (validValue(rule, next)) onChange(scope, key, next);
        };
        const raw = (scope === "session" ? session : request)[key];
        return <label key={key} className="grid min-w-0 gap-1">{t(parameters[key])}
          {rule.type === "integer" && !rule.enum
            ? <input type="number" className={field} min={rule.minimum} max={Math.min(rule.maximum!, Number.MAX_SAFE_INTEGER)}
                value={raw === undefined ? "" : String(raw)} placeholder={t("setup.default")} onChange={e => change(e.target.value)} />
            : <select className={field} value={raw === undefined ? "" : String(raw)} onChange={e => change(e.target.value)}>
                <option value="">{t("setup.default")}</option>
                {rule.type === "boolean" ? <>
                  <option value="true">{t("modelSettings.on")}</option>
                  <option value="false">{t("modelSettings.off")}</option>
                </> : rule.enum!.map(n => <option key={n} value={n}>{n.toLocaleString(i18n.language)}</option>)}
              </select>}
        </label>;
      });
      return fields.some(Boolean) && <fieldset key={scope} disabled={!allowed} className="min-w-0 grid gap-1">
        <legend className="text-text">{t(`modelSettings.${scope}`)}</legend>{fields}
      </fieldset>;
    })}</>;
}
