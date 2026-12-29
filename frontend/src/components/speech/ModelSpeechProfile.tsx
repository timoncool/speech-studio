import { useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { api, requestSetupDetails, SELECTION_CHANGED } from "../../lib/api";
import { modelRoutes, parameters, targetProblem, validRule, validValue, type ModelRoute } from "../../lib/modelRoutes";
import { openSettings } from "../../lib/settingsNav";
import type { SpeechProfile } from "../../lib/speech";
import Hint from "../Hint";

let current: ModelRoute | null | undefined;
let sequence = 0;
const listeners = new Set<() => void>();
function refresh() {
  const ticket = ++sequence;
  const release = requestSetupDetails();
  const publish = (route: typeof current) => {
    if (ticket !== sequence) return;
    current = route;
    for (const notify of listeners) notify();
  };
  publish(undefined);
  api.setupStatus().then(status => {
    const rows = modelRoutes(status)?.filter(row => row.model === "audio8" && row.engine === "audio.cpp"
      && row.task === "tts" && row.mode === "streaming");
    publish(rows?.length === 1 ? rows[0] : null);
  }, () => publish(null)).finally(release);
}

function subscribe(notify: () => void) {
  listeners.add(notify);
  if (listeners.size === 1) {
    window.addEventListener(SELECTION_CHANGED, refresh);
    refresh();
  }
  return () => {
    listeners.delete(notify);
    if (!listeners.size) {
      window.removeEventListener(SELECTION_CHANGED, refresh);
      sequence++;
      current = undefined;
    }
  };
}

const keys = { session: ["incremental_streaming"], request: ["seed", "stream_chunk_frames"] } as const;
const field = "min-w-0 w-full rounded-md border border-border bg-surface px-2 py-1 focus-visible:outline-accent";

export default function ModelSpeechProfile({ value, onChange, lang, inherited, required }: {
  value?: SpeechProfile; onChange: (next?: SpeechProfile) => void;
  lang?: string; inherited?: boolean; required?: boolean;
}) {
  const { t, i18n } = useTranslation();
  const route = useSyncExternalStore(subscribe, () => current);
  const selected = route?.packages.filter(p => p.selected);
  const pkg = selected?.length === 1 ? selected[0] : null;
  const ready = route && route.selectable && !route.selection_reason && !route.packageReason && !targetProblem(route)
    && pkg?.installed && !pkg.busy && pkg.route_id === route.route_id && pkg.generation
    && (!route.runningReleaseId || route.runningReleaseId === pkg.release_id)
    && (!route.running || (route.usable && route.backend === route.planned_backend))
    && (!route.reason || route.reason === "not_running");
  const language = lang && lang !== "auto" && !route?.languages?.includes(lang);
  const active = value && route && value.route_id === route.route_id && value.targetId === (route.requestedTargetId ?? undefined);
  const scopes = ["session", "request"] as const;
  const invalid = value && (!active || scopes.some(scope => Object.entries(value[scope]).some(([key, v]) => {
    const rule = route?.profile_params?.[scope]?.[key];
    return !rule || !keys[scope].some(k => k === key) || !validValue(rule, v);
  })));
  const problem = route === undefined ? t("engineTable.loading") : !ready ? t("modelSpeech.unsupported")
    : language ? t("speech.langNotByEngine", { engine: route.model }) : invalid ? t("modelSettings.invalid") : null;
  return <fieldset className="min-w-0 space-y-1 rounded-lg border border-border p-2 text-xs text-muted wrap-anywhere">
    <legend>{t("modelSpeech.title")} <Hint text={t("modelSettings.hint")} /></legend>
    <label className={inherited ? "text-muted" : "text-accent"}>
      {t(inherited ? "modelSpeech.inherit" : "modelSpeech.own")}
      <select className={field} value={!value ? "" : active ? "profile" : "missing"}
        disabled={inherited} onChange={event => {
          if (!event.target.value) onChange();
          else if (route && ready && !language) onChange({
            route_id: route.route_id, session: {}, request: {},
            ...(route.requestedTargetId && { targetId: route.requestedTargetId }),
          });
        }}>
        <option value="" disabled={required}>{t("modelSpeech.builtin")}</option>
        {value && !active && <option disabled value="missing">{t("modelSpeech.unsupported")}</option>}
        {route && <option value="profile" disabled={!ready || !!language}>{route.model} · {route.mode}</option>}
      </select>
    </label>
    <p>{t("modelSettings.requested")}: {value ? active ? [route?.model, pkg?.release_id, route?.planned_backend].filter(Boolean).join(" · ") : t("queue84.unknown") : t("modelSpeech.builtin")}</p>
    <p>{t("up08.running")}: {route?.running && route.runningReleaseId ? [route.model, route.runningReleaseId, route.backend].join(" · ") : t("queue84.unknown")}</p>
    {problem && <p role="status" className="text-warn">{problem}</p>}
    {route && active && value && scopes.map(scope => {
      const fields = keys[scope].map(key => {
        const rule = route.profile_params?.[scope]?.[key];
        if (!rule || !validRule(rule) || rule.type !== (key === "incremental_streaming" ? "boolean" : "integer")) return null;
        const change = (raw: string) => {
          const next = { ...value[scope] };
          if (!raw) delete next[key];
          else {
            const v = rule.type === "boolean" ? raw === "true" : Number(raw);
            if (!validValue(rule, v)) return;
            next[key] = v;
          }
          onChange({ ...value, [scope]: next });
        };
        const raw = value[scope][key];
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
      return fields.some(Boolean) && <fieldset key={scope} disabled={inherited || !!problem} className="min-w-0 grid gap-1">
        <legend className="text-text">{t(`modelSettings.${scope}`)}</legend>{fields}
      </fieldset>;
    })}
    <button type="button" className="text-accent underline focus-visible:outline-accent" onClick={() => openSettings("models")}>
      {t("modelSpeech.install")}
    </button>
  </fieldset>;
}
