import { useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { api, requestSetupDetails, SELECTION_CHANGED } from "../../lib/api";
import { modelRoutes, neuDraft, resolveProfile, targetProblem, validValue, type ModelRoute } from "../../lib/modelRoutes";
import ProfileSlot from "../ProfileSlot";
import { Renderer as Audio8Fields } from "../profiles/delta_audio8";
import { openSettings } from "../../lib/settingsNav";
import type { SpeechProfile } from "../../lib/speech";
import Hint from "../Hint";

let current: ModelRoute[] | null | undefined;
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
    publish(modelRoutes(status));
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
  const { t } = useTranslation();
  const routes = useSyncExternalStore(subscribe, () => current);
  const choices = routes?.filter(row => value ? row.route_id === value.route_id
    && (row.profile_stage === "tts" || row.model === "audio8" && row.task === "tts")
    : row.model === "audio8" && row.engine === "audio.cpp" && row.task === "tts" && row.mode === "streaming");
  const route = routes === undefined ? undefined : choices?.length === 1 ? choices[0] : null;
  const selected = route?.packages.filter(p => p.selected);
  const pkg = selected?.length === 1 ? selected[0] : null;
  const slotRequired = route && (route.profile_slug !== undefined || route.profile_stage !== undefined
    || route.release_id != null || route.generation != null
    || route.model !== "audio8" || route.engine !== "audio.cpp" || route.mode !== "streaming");
  const draft = route && !pkg ? neuDraft(route) : null;
  const binding = routes && route && pkg && slotRequired ? resolveProfile(routes, route, pkg, "tts") : draft;
  const ready = route && (!slotRequired || binding) && route.selectable && !route.selection_reason && !route.packageReason && !targetProblem(route)
    && pkg?.installed && !pkg.busy && pkg.route_id === route.route_id && pkg.generation
    && (!route.runningReleaseId || route.runningReleaseId === pkg.release_id)
    && (!route.running || (route.usable && route.backend === route.planned_backend))
    && (!route.reason || route.reason === "not_running");
  const language = lang && lang !== "auto" && !route?.languages?.includes(lang);
  const active = value && route && value.route_id === route.route_id && value.targetId === (route.requestedTargetId ?? undefined);
  const scopes = ["session", "request"] as const;
  const invalid = value && (!active || scopes.some(scope => Object.entries(value[scope]).some(([key, v]) => {
    const rule = (slotRequired ? binding?.rules : route?.profile_params)?.[scope]?.[key];
    return !rule || (!slotRequired && !keys[scope].some(k => k === key)) || !validValue(rule, v, !!draft);
  })));
  const conflict = draft && lang && lang !== "auto" && value?.request.language && value.request.language !== lang;
  const problem = route === undefined ? t("engineTable.loading") : draft && (language || conflict) ? t("neuTts.unsupported")
    : !ready ? t("modelSpeech.unsupported")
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
    {route && active && value && (slotRequired
      ? binding && <ProfileSlot binding={binding} values={value}
          allowed={!inherited && (!problem || !!draft && !language && !invalid)} onChange={onChange} />
      : pkg && <Audio8Fields stage="tts" route_id={route.route_id} release_id={pkg.release_id}
          rules={route.profile_params} session={value.session} request={value.request}
          allowed={!inherited && !problem} onChange={(scope, key, next) => {
            if (inherited || problem) return false;
            const fields = { ...value[scope] };
            if (next === undefined) delete fields[key];
            else fields[key] = next;
            onChange({ ...value, [scope]: fields });
            return true;
          }} />)}
    <button type="button" className="text-accent underline focus-visible:outline-accent" onClick={() => openSettings("models")}>
      {t("modelSpeech.install")}
    </button>
  </fieldset>;
}
