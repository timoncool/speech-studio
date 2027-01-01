import { useId, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { useTranslation } from "react-i18next";
import { SELECTION_CHANGED, type SetupStatus } from "../../lib/api";
import { checks, packagesFor, submitPackage, updateCode, validCandidate, type Release } from "../../lib/componentUpdates";
import { refreshEngines } from "../../lib/engines";
import { fmtBytes } from "../../lib/format";
import { matchRelease, modelRoutes, neuDraft, parameters, resolveProfile, selectProfile, targetProblem, validRule, validValue,
  isVoxtream, unavailableProfile, type profileRegistry, type ProfileBinding,
  type Fields, type ModelRoute, type Package, type ProfileSelection } from "../../lib/modelRoutes";
import { queueItems } from "../../lib/setupQueue";
import type { useSetupStatus } from "../../lib/useSetupStatus";
import ConfirmDialog from "../ConfirmDialog";
import Hint from "../Hint";
import ProfileSlot from "../ProfileSlot";
import DeviceTargets from "./DeviceTargets";

type Choice = { pick: string | null; language: string; backend: string };
type Props = {
  task?: string;
  choice?: Choice;
  onChoice?: (choice: Choice) => void;
  registry?: typeof profileRegistry;
  setup: ReturnType<typeof useSetupStatus>; status: SetupStatus; disabled: boolean;
  queuePanel: RefObject<HTMLDivElement | null>;
};
type Action = "install" | "select" | "hold" | "unhold" | "rollback" | "profile";
type Review = { action: Action; snapshot: string; plan?: Awaited<ReturnType<typeof selectProfile>> };
const field = "min-w-0 max-w-full rounded-md border border-border bg-surface px-2 py-1 focus-visible:outline-accent";
const button = "max-w-full rounded-md border border-border px-2 py-1 text-accent hover:border-accent focus-visible:outline-accent disabled:text-muted";
const scopes = ["session", "request"] as const;

// Queue ids are opaque. A component name cannot identify the originating route or release.
const transfers = new Map<string, { id: string; route: string; revision?: string | null; target?: string | null }>();

function coldIndex(route: ModelRoute) {
  return route.model === "index_tts2" && route.family === "index_tts2" && route.engine === "audio.cpp"
    && route.task === "tts" && route.mode === "offline" && route.profile_slug === "index_tail"
    && route.profile_stage === "tts" && route.canActivate === true && route.running === false && route.reason === "not_running";
}

export default function ModelRouteSettings(props: Props) {
  const { t, i18n } = useTranslation();
  const { status, setup } = props;
  const routes = modelRoutes(status);
  const [local, setLocal] = useState<Choice>({ language: "", backend: "", pick: null });
  const filter = props.choice ?? local;
  const { pick } = filter;
  const setChoice = props.onChoice ?? setLocal;
  const selector = useRef<HTMLSelectElement>(null);
  const [returning, setReturning] = useState(false);
  useLayoutEffect(() => {
    if (returning) selector.current?.focus();
  }, [returning, pick]);
  if (!routes?.length) return null;
  const taskRoutes = routes.filter(r => !props.task || r.task === props.task);
  if (!taskRoutes.length) return null;
  const catalog = setup.catalogue;
  const groups = catalog && !setup.catalogueErr && catalog.status !== "error" && catalog.check_status
    && checks.includes(catalog.check_status) && (!catalog.candidate || validCandidate(catalog.candidate))
    ? packagesFor(status, catalog.digest) : null;
  const jobs = queueItems(status);
  const tracked = [...transfers.values()].filter(item => jobs.some(job => item.id === job.id)
    && taskRoutes.some(r => r.route_id === item.route));
  const visible = taskRoutes.filter(r => (!filter.language || r.languages?.includes(filter.language))
    && (!filter.backend || r.planned_backend === filter.backend));
  const rank = (r: ModelRoute) => {
    if (targetProblem(r)) return 5;
    if (r.usable && !r.reason && !r.packageReason && !r.restartRequired) {
      if (r.packages.some(p => p.selected && p.installed && !p.restartRequired)) return 0;
      return 1;
    }
    if (r.packages.some(p => p.installed)) return 2;
    if (r.packages.some(p => matchRelease(r, p, groups?.get(p.unitId))?.actions.includes("install"))) return 3;
    return 4;
  };
  visible.sort((a, b) => rank(a) - rank(b));
  // null selects the ranked default; an empty option explicitly clears the profile.
  const route = pick === null ? visible[0] : visible.find(r => r.route_id === pick);
  const preferred = route && (route.packages.find(p => p.selected) ?? route.packages.find(p => p.unitSelected)
    ?? route.packages.find(p => p.installed)
    ?? route.packages.find(p => matchRelease(route, p, groups?.get(p.unitId))?.actions.includes("install"))
    ?? route.packages[0]);
  const voices = route?.task === "tts" && route.profile_params?.request?.voice_id;
  const custom = route && (route.profile_slug !== undefined || route.profile_stage !== undefined || route.task === "duplex");
  const notice = route && unavailableProfile(route, props.registry);
  const filters = {
    language: taskRoutes.flatMap(r => r.languages ? r.languages : []),
    backend: taskRoutes.flatMap(r => r.planned_backend ? [r.planned_backend] : []),
  };
  const names = new Intl.DisplayNames(i18n.language, { type: "language" });
  const languageName = (code: string) => /^[a-z]{2,3}$/i.test(code) ? names.of(code) : code;
  const draft = route && neuDraft(route);
  const pendingActivation = route && (route.analysisProfile === true || coldIndex(route)) && route.canActivate === true && route.running === false && route.reason === "not_running";
  const problem = route && !pendingActivation && !draft && (isVoxtream(route) ? route.selection_reason
    : targetProblem(route) || route.packageReason || route.selection_reason || route.reason);
  const loaded = route?.runningReleaseId ?? (route?.running && !route.identity_reason ? route.release_id : null);
  return <section aria-label={t("modelSettings.title")} className="mb-3 space-y-2 rounded-lg border border-border bg-surface-2 p-3 text-xs wrap-anywhere">
    <h3 className="font-semibold">{t("up08.model")}</h3>
    {tracked.map(item => {
      const job = jobs.find(j => j.id === item.id)!;
      const label = job.status === "queued" ? t("queue84.position", { n: job.position!.toLocaleString(i18n.language) })
        : job.status === "cancelled" ? t("url.cancelled") : job.status === "failed" ? t("queue84.failed")
        : job.status === "downloading" ? t("setup.downloading") : t(`downloads.${job.status}`);
      return <div key={item.id} className="flex flex-wrap items-center gap-2">
        <span role="status">{job.id} · {label}</span>
        <button type="button" className={button} onClick={() => {
          setChoice({ language: "", backend: "", pick: item.route });
          setReturning(true);
          selector.current?.focus();
        }}>{t("modelSettings.back")}</button>
      </div>;
    })}
    {route && <p>{t("r34route.task")}: {route.task} · {t("r34route.engine")}: {route.engine}</p>}
    <select ref={selector} className={field + " w-full"} aria-label={t("modelSettings.title")} value={route?.route_id || ""}
      onChange={e => { setReturning(false); setChoice({ ...filter, pick: e.target.value }); }}>
      <option value="">{t(visible.length ? "modelSettings.choose" : "modelSettings.empty")}</option>
      {visible.map(r => <option key={r.route_id} value={r.route_id}>
        {[r.model, r.engine, r.mode, r.planned_backend, targetProblem(r)].filter(Boolean).join(" · ")}
      </option>)}
    </select>
    {route && <p>{route.model} · {route.languages?.map(languageName).join(", ") || t("queue84.unknown")}</p>}
    <details>
    <summary className="cursor-pointer">{[t("uxmodels.filters"), filter.language && languageName(filter.language), filter.backend].filter(Boolean).join(" · ")}</summary>
    <div className="flex flex-wrap gap-2">
      {(["language", "backend"] as const).map(key => <label key={key} className="grid min-w-0 flex-1 basis-28 gap-1">
        {t(`modelSettings.${key}`)}
        <select className={field} value={filter[key]} onChange={e => {
          setChoice({ ...filter, [key]: e.target.value, pick: null });
          setReturning(false);
        }}>
          <option value="">{t("modelSettings.all")}</option>
          {filter[key] && !filters[key].includes(filter[key]) && <option disabled value={filter[key]}>{filter[key]}</option>}
          {[...new Set(filters[key])].sort().map(v => <option key={v} value={v}>
            {key === "language" ? languageName(v) : v}
          </option>)}
        </select>
      </label>)}
    </div>
    </details>
    {pick && !route && <p role="alert">{t("up08.changed")}</p>}
    {route && <>
      {voices && voices.type === "string" && voices.enum?.length > 0 &&
        <p>{t("uxmodels.presets")}: {voices.enum.join(", ")}</p>}
      <details>
      <summary className="cursor-pointer">{t("modelSettings.title")} <Hint text={t("modelSettings.hint")} /></summary>
      <p className="mono text-muted">{route.route_id}</p>
      {route.family === "deformer" && problem === "missing_release" &&
        <p role="status" className="text-warn">{t("deformer.missing")}</p>}
      {!route.targets && <>
      <p>{t("modelSettings.requested")}: {[route.requested_backend, route.requested_device].filter(x => x != null).join(" · ") || t("queue84.unknown")}</p>
      <p>{t("modelSettings.planned")}: {route.planned_backend || t("queue84.unknown")}</p>
      <p>{t("up08.running")}: {[route.backend, route.actual_device,
        loaded || route.runningReason || route.identity_reason].filter(x => x != null).join(" · ") || t("queue84.unknown")}</p>
      </>}
      </details>
      {route.targets && !route.packages.length && <DeviceTargets route={route} disabled />}
      {(!notice || !isVoxtream(route)) && problem && problem !== "not_running" && <p className="text-warn">{t("up08.blocked")} · {problem}</p>}
      {(problem || !groups || setup.error) && <button type="button" className={button} onClick={() => {
        void setup.loadCatalogue();
        window.dispatchEvent(new Event(SELECTION_CHANGED));
      }}>{t("url.retry")}</button>}
      {(isVoxtream(route) || (custom && !route.packages.length)) && <details>
        <summary className="cursor-pointer">{t("modelSettings.title")}</summary>
        <ProfileSlot binding={draft ?? null} allowed={false} unavailable={notice}
          values={{ route_id: route.route_id, session: {}, request: {} }} onChange={null} />
      </details>}
      {!isVoxtream(route) && route.packages.map(p => {
        const key = JSON.stringify([route.route_id, p.unitId, p.release_id, p.variant]);
        const row = matchRelease(route, p, groups?.get(p.unitId));
        if (!row) return <div key={key}><DeviceTargets route={route} disabled />
          <p role="alert">{p.release_id} · {t("up08.changed")}</p></div>;
        const transfer = transfers.get(key);
        const job = transfer && jobs.find(j => j.id === transfer.id);
        const changed = job && (transfer.revision !== route.revision || transfer.target !== route.plannedTargetId);
        const waiting = job && !["completed", "cancelled"].includes(job.status);
        const binding = custom ? resolveProfile(routes, route, p, route.profile_stage, props.registry) : undefined;
        const content = <div key={key}>
          {changed && <p role="alert">{t("up08.changed")}</p>}
          {waiting && <button type="button" className={button} onClick={() => props.queuePanel.current?.querySelector("section")?.focus()}>
            {t("queue84.title")} · {job.id}
          </button>}
          {route.targets && <DeviceTargets route={route} pkg={p} disabled={props.disabled || !!waiting ||
            !!setup.catalogueBusy || !!setup.error || row.busy || row.held || !!row.reason || row.selectedReleaseId !== p.release_id} />}
          <ReleaseSettings {...props} binding={binding} key={JSON.stringify([route.revision, route.plannedTargetId,
            p.generation, p.session, p.request, custom, route.profile_slug, route.profile_stage, binding?.rules])}
            disabled={!!waiting || props.disabled || !!setup.catalogueBusy} route={route} pkg={p} row={row} transferKey={key} />
        </div>;
        return p === preferred || waiting ? content : <details key={key}>
          <summary className="cursor-pointer">{t("uxmodels.versions")} · {row.version} · {row.variant}</summary>
          {content}
        </details>;
      })}
    </>}
  </section>;
}

function ReleaseSettings({ setup, status, disabled, route, pkg, row, transferKey, queuePanel, binding }: Props & {
  binding: ProfileBinding | null | undefined;
  route: ModelRoute; pkg: Package; row: Release; transferKey: string;
}) {
  const { t, i18n } = useTranslation();
  const reasonId = useId();
  const [values, setValues] = useState<ProfileSelection>(() => ({
    route_id: route.route_id, session: pkg.session ?? {}, request: pkg.request ?? {},
  }));
  const [review, setReview] = useState<Review | null>(null);
  const [pending, setPending] = useState(false);
  const [showQueue, setShowQueue] = useState(false);
  const [error, setError] = useState("");
  const opener = useRef<HTMLButtonElement | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const snapshot = JSON.stringify([route, row, values, disabled]);
  const current = useRef("");
  useLayoutEffect(() => {
    current.current = snapshot;
    return () => { current.current = ""; };
  }, [snapshot]);
  useLayoutEffect(() => {
    if (review || pending || !opener.current) return;
    const source = opener.current;
    opener.current = null;
    if (showQueue && queuePanel.current?.querySelector("section")) {
      queuePanel.current.querySelector("section")!.focus();
      return;
    }
    if (source.isConnected && !source.disabled) source.focus();
    else root.current?.focus();
  }, [review, pending, showQueue, queuePanel]);

  const rules = binding ? binding.rules : route.profile_params;
  const invalid = !rules || scopes.some(scope => !rules[scope] || Object.entries(values[scope]).some(([k, v]) =>
    !Object.hasOwn(parameters, k) || !validValue(rules[scope][k], v)));
  const busy = disabled || pending || row.busy || pkg.busy;
  const problem = targetProblem(route) || row.reason;
  const actionLabel = (action: Action) => action === "profile" ? t("modelSettings.apply") : t(`up08.${action}`);
  const name = [row.label[i18n.language] || row.label.en, row.version, row.releaseId, row.variant].join(" · ");
  const size = t("up08.size", { size: fmtBytes(row.downloadBytes) });

  async function run(action: Action, prepare = false) {
    setPending(true);
    setError("");
    setReview(null);
    try {
      if (action === "profile") {
        const receipt = await selectProfile(route, pkg, values, review?.plan);
        if (prepare) {
          if (current.current === snapshot) setReview({ action, snapshot, plan: receipt });
          return;
        }
        refreshEngines();
        window.dispatchEvent(new Event(SELECTION_CHANGED));
      } else {
        const result = await submitPackage({ row, action, local: false }, !row.downloadBytes, () => current.current === snapshot);
        if (!result) throw new Error(t("up08.failed"));
        if ("id" in result) {
          transfers.set(transferKey, { id: result.id, route: route.route_id, revision: route.revision, target: route.plannedTargetId });
        }
        const settled = await setup.settlePackage(status, result);
        if (settled) window.dispatchEvent(new Event(SELECTION_CHANGED));
        else setShowQueue(true);
      }
    } catch (e) {
      if (current.current === snapshot) setError(updateCode(e));
    } finally {
      setPending(false);
    }
  }
  const actions: Action[] = [];
  if (row.actions.includes("install") && !pkg.installed) actions.push("install");
  const selectRelease = pkg.installed && route.targets && row.actions.includes("select");
  actions.push(selectRelease ? "select" : "profile");
  for (const action of row.actions) {
    if (action === "hold" || action === "unhold"
      || (action === "rollback" && row.previousReleaseId === row.releaseId)) actions.push(action);
  }
  // A selected, verified unit may not have an active probe yet (including after restart).
  // Only an empty activation goes through this gate. The server rechecks the generation,
  // target and ABI before it exposes the profile and accepts any parameters.
  const canProbe = (route.analysisProfile === true || (coldIndex(route)
    && route.packages.filter(p => p.unitSelected === true).length === 1
    && pkg.unitId === "index_tts2_q8_0" && pkg.variant === "q8_0" && pkg.installed
    && row.installedReleaseId === pkg.release_id && row.selectedReleaseId === pkg.release_id
    && !row.held && !row.restartRequired && (!route.selection_reason || route.selection_reason === "probe_required")
    && (!route.identity_reason || route.identity_reason === "identity_unknown") && !route.pendingTargetId
    && !!pkg.generation && !!route.revision && !targetProblem(route))) && route.canActivate === true
    && (route.reason === "not_running" || (!route.profile_slug && !route.reason))
    && !route.packageReason && !route.restartRequired && !pkg.restartRequired && pkg.unitSelected === true
    && pkg.generation === route.generation && pkg.release_id === route.release_id
    && !!route.plannedTargetId && pkg.targetId === route.plannedTargetId && pkg.revision === route.revision
    && !Object.keys(values.session).length && !Object.keys(values.request).length;
  const blocked = {
    install: !!problem || !status.queue,
    select: !!problem || row.held,
    profile: !pkg.installed || !!problem || (!canProbe && (binding === null || invalid || route.selectable !== true))
      || ((!!route.targets || row.held) && row.selectedReleaseId !== row.releaseId),
    rollback: row.held, hold: false, unhold: false,
  };

  const active = pkg.selected && route.running === true && !route.identity_reason && !route.runningReason
    && (route.runningReleaseId ?? route.release_id) === row.releaseId
    && (!row.runningReleaseId || row.runningReleaseId === row.releaseId);
  const sameRelease = row.selectedReleaseId && row.selectedReleaseId === row.installedReleaseId;
  const held = row.held && (selectRelease || (!selectRelease && blocked.profile && row.selectedReleaseId !== row.releaseId)
    || actions.includes("rollback"));
  const reasons = [];
  if (busy) reasons.push(t("up08.busy"), t("r34route.wait"));
  if (problem) reasons.push(problem);
  if (held) {
    reasons.push(t("up08.held"));
    if (!busy && actions.includes("unhold")) reasons.push(t("up08.unhold"));
  }
  if (actions.includes("install") && !status.queue) reasons.push(t("r34route.queue"));
  if (!pkg.installed) {
    reasons.push(t("up08.missing"));
    if (!busy && actions.includes("install") && !blocked.install) reasons.push(t("up08.install"));
  } else if (!selectRelease && blocked.profile && !problem && !held) {
    reasons.push(invalid ? t("modelSettings.invalid") : route.selection_reason || route.packageReason
      || route.identity_reason || route.reason || t("up08.blocked"));
  }
  const actionButton = (action: Action) => <button type="button" key={action} className={button} disabled={busy || blocked[action]}
    aria-describedby={reasons.length && (busy || blocked[action]) ? reasonId : undefined}
    onClick={e => {
      opener.current = e.currentTarget;
      setError("");
      setShowQueue(false);
      if (action === "profile" && route.targets) void run(action, true);
      else setReview({ action, snapshot });
    }}>{actionLabel(action)}</button>;
  return <div ref={root} tabIndex={-1} className="space-y-2 border-t border-border pt-2">
    <div className="flex flex-wrap items-center gap-2">
      <span>{row.label[i18n.language] || row.label.en} · {row.version} · {row.variant} · {pkg.installed ? t("modelSettings.verified") : size}</span>
      {actions.includes("install") && actionButton("install")}
    </div>
    <p>
      {t("up08.selected")}: {row.selectedReleaseId || t("queue84.unknown")}
      {" · "}{sameRelease ? t("r34route.same") : t("up08.installed") + ": " + (row.installedReleaseId || t("queue84.unknown"))}
      {active && " · " + t("modelSettings.active") + ": " + row.releaseId}
      {row.runningReleaseId && " · " + t("up08.running") + ": " + row.runningReleaseId}
      {row.held && !held && " · " + t("up08.held")}
      {row.restartRequired && " · " + t("up08.restart")}
    </p>
    {reasons.length > 0 && <p id={reasonId} className="text-warn">{reasons.join(" · ")}</p>}
    <details className="space-y-2">
    <summary className="cursor-pointer">{t("modelSettings.title")} · {t("up08.versions")}</summary>
    <p className="font-medium">{name}</p>
    {row.dependencies.length > 0 && <p>{t("up08.deps")}: {row.dependencies.map(d => [d.unitId, d.releaseId, d.variant].join(" · ")).join(", ")}</p>}
    <p>{size}</p>
    {route.profile_slug === "tcpp_vocab" || canProbe ? null : binding !== undefined ? <ProfileSlot binding={invalid ? null : binding} values={values}
      allowed={!busy && !blocked.profile && !selectRelease && !review} onChange={setValues} />
      : rules && scopes.map(scope => {
      const entries = Object.entries(rules[scope] || {}).filter(([k, rule]) => Object.hasOwn(parameters, k) && validRule(rule));
      return entries.length > 0 && <fieldset key={scope} className="flex min-w-0 flex-wrap gap-2" disabled={pending}>
        <legend className="text-muted">{t(`modelSettings.${scope}`)}</legend>
        {entries.map(([k, rule]) => {
            if (rule.type === "array" || rule.type === "string" || rule.type === "number") return null;
          const change = (raw: string) => {
            const fields: Fields = { ...values[scope] };
            if (!raw) delete fields[k];
            else fields[k] = rule.type === "boolean" ? raw === "true" : Number(raw);
            setValues({ ...values, [scope]: fields });
          };
          const value = values[scope][k];
          return <label key={k} className="grid min-w-0 flex-1 basis-36 gap-1">
            {t(parameters[k as keyof typeof parameters])}
            {rule.type === "integer" && !rule.enum
              ? <input className={field} type="number" min={rule.minimum} max={Math.min(rule.maximum!, Number.MAX_SAFE_INTEGER)}
                  step={1} placeholder={t("setup.default")} value={value === undefined ? "" : String(value)}
                  onChange={e => change(e.target.value)} />
              : <select className={field} value={value === undefined ? "" : String(value)} onChange={e => change(e.target.value)}>
                  <option value="">{t("setup.default")}</option>
                  {rule.type === "boolean" ? <>
                    <option value="true">{t("modelSettings.on")}</option>
                    <option value="false">{t("modelSettings.off")}</option>
                  </> : rule.enum!.map(n => <option key={n} value={n}>{n.toLocaleString(i18n.language)}</option>)}
                </select>}
          </label>;
        })}
      </fieldset>;
    })}
    <div className="flex flex-wrap gap-2">
      {actions.filter(action => action !== "install").map(actionButton)}
    </div>
    </details>
    {error && <p role="alert" className="text-warn">{t("up08.failed")} · {error}</p>}
    {review && <ConfirmDialog title={actionLabel(review.action)} confirmLabel={t("up08.confirm")}
      disabled={busy || snapshot !== review.snapshot} onCancel={() => setReview(null)} onConfirm={() => run(review.action)}
      message={snapshot !== review.snapshot ? t("up08.changed") : [name, route.planned_backend,
        review.action === "install" && size, review.plan?.restartRequired && t("up08.restart"),
        (review.action === "select" || review.action === "rollback") && t("up08.defer")].filter(Boolean).join(" · ")} />}
  </div>;
}
