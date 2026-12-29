import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, ApiError, requestSetupDetails, type SetupStatus } from "../../lib/api";
import { readDataset, voxStatus, type VoxDataset, type VoxStatus } from "../../lib/voxTraining";
import { trainingSnapshot, voxTrainingSetup } from "../../lib/voxTrainingSetup";
import { active, compatible, devicesFor, history, sameAttempt, sameSet, start, type Adapter, type Run } from "../../lib/voxTrainingRuns";
import { button } from "./VoxTrainingDataset";

const defaults = { epochs: "3", rank: "16", alpha: "32", lr: "1e-4", seed: "0", max_patches: "38" };
type Field = keyof typeof defaults;
type Draft = typeof defaults & { activation_checkpointing: boolean; device: string };
const field = "block min-h-9 max-w-full rounded-lg bg-[var(--color-surface-2)] p-2 focus-visible:outline-2";
function parse(key: Field, raw: string) {
  const value = Number(raw.replace(",", "."));
  if (key === "alpha" || key === "lr") {
    return /^(?:\d+|\d*[.,]\d+)(?:e[+-]?\d+)?$/i.test(raw) && value > 0 && Number.isFinite(value) ? value : NaN;
  }
  return /^\d+$/.test(raw) && Number.isSafeInteger(value) && (key === "seed" || value > 0) ? value : NaN;
}

export type Source = { run: Run; adapter?: Adapter };
export default function VoxTrainingRecipe({ set, status, setup, source, blocked, onBusy, onStarted, refresh, visible }: {
  set: VoxDataset; status: VoxStatus; setup: SetupStatus; source: Source | null; blocked: boolean;
  visible: boolean;
  onBusy: (value: boolean) => void; onStarted: (run: Run) => void; refresh: () => void;
}) {
  const { t, i18n } = useTranslation();
  const number = (n: number) => n.toLocaleString(i18n.language, { maximumSignificantDigits: 15 });
  const [profiles, setProfiles] = useState<Record<string, string>>({});
  const [drafts, setDrafts] = useState<Record<string, Draft>>({});
  const [review, setReview] = useState("");
  const [failure, setFailure] = useState("");
  const sending = useRef<AbortController | null>(null);
  const operation = useRef<{ key: string; id: string } | null>(null);
  useLayoutEffect(() => () => sending.current?.abort(), []);
  const { dataset_id, revision } = set;
  const origin = source?.run;
  const adapter = source?.adapter;
  const slot = JSON.stringify([dataset_id, revision, origin?.run_id, adapter?.adapter_id]);
  const profile_id = profiles[slot] ?? origin?.profile_id ?? "";
  const key = JSON.stringify([slot, profile_id]);
  const profile = status.profiles.find(p => p.profile_id === profile_id);
  const devices = devicesFor(status, profile_id);
  const recipe = origin?.recipe;
  const draft = drafts[key] ?? (recipe && origin ? {
    epochs: String(recipe.epochs), rank: String(recipe.rank), alpha: String(recipe.alpha), lr: String(recipe.lr),
    seed: String(recipe.seed), max_patches: String(recipe.max_patches),
    activation_checkpointing: recipe.activation_checkpointing, device: origin.device_id,
  } : { ...defaults, activation_checkpointing: false, device: "" });
  const device = devices.find(d => d.device_id === draft.device);
  function change(patch: Partial<Draft>) {
    setReview("");
    setFailure("");
    setDrafts({ ...drafts, [key]: { ...draft, ...patch } });
  }
  const values = Object.fromEntries((Object.keys(defaults) as Field[]).map(k => [k, parse(k, draft[k])])) as Record<Field, number>;
  const plan = { dataset_id, revision, profile_id, device_id: draft.device, ...values,
    activation_checkpointing: draft.activation_checkpointing, ...(adapter && { warm_start_adapter_id: adapter.adapter_id }) };
  const included = set.clips.filter(c => c.enabled);
  const over = included.filter(c => c.patches > plan.max_patches || Math.ceil(c.frames * 16000 / c.sample_rate) > plan.max_patches * 2560
    || (c.ref_clip_id && !included.some(ref => ref.clip_id === c.ref_clip_id && ref.split === c.split && ref.patches <= plan.max_patches)));
  const valid = !blocked && device && set.consent && set.train_count > 0 && status.datasets.some(s => sameSet(s, set))
    && voxTrainingSetup(status, setup, profile_id, draft.device).availability.some(a => a.canTrain)
    && Object.values(values).every(Number.isFinite) && !over.length
    && (!adapter || (profile?.can_warm_start && adapter.rank === plan.rank && adapter.alpha === plan.alpha));
  const snapshot = trainingSnapshot(status, setup);
  const signature = JSON.stringify([snapshot, plan, slot]);
  const confirmed = review === signature;
  async function submit() {
    if (!valid || sending.current || !confirmed) return;
    sending.current = new AbortController();
    const { signal } = sending.current;
    onBusy(true);
    setFailure("");
    try {
      const release = requestSetupDetails();
      const inventory = api.setupStatus().finally(release);
      const [next, current, list, installed] = await Promise.all([
        voxStatus(signal), readDataset(dataset_id, signal), history(signal), inventory,
      ]);
      if (signal.aborted) return;
      if (list.runs.some(active)) throw new ApiError("busy", "");
      if (trainingSnapshot(next, installed) !== snapshot || !sameSet(current, set) || !current.consent
        || !next.datasets.some(s => sameSet(s, set)) || !devicesFor(next, profile_id).some(d => d.device_id === draft.device)
        || (adapter && !list.runs.some(r => origin && sameAttempt(r, origin) && r.can_warm_start &&
          list.adapters.some(a => a.adapter_id === adapter.adapter_id && a.can_warm_start && compatible(r, a)
            && a.rank === plan.rank && a.alpha === plan.alpha)))) throw new ApiError("snapshot_changed", "");
      const payload = JSON.stringify(plan);
      if (operation.current?.key !== payload) operation.current = { key: payload, id: crypto.randomUUID() };
      const run = await start(plan, operation.current.id);
      if (!signal.aborted) {
        operation.current = null;
        onStarted(run);
      }
    } catch (error) {
      if (!signal.aborted) {
        const code = error instanceof ApiError ? error.code : "";
        setFailure(/busy/i.test(code) ? t("voxsetup.busy") : /oom|out_of_memory/i.test(code) ? t("voxrun.oom")
          : t("voxrun.failedRead", { code }));
        refresh();
      }
    } finally {
      if (!signal.aborted) {
        sending.current = null;
        onBusy(false);
        setReview("");
      }
    }
  }
  if (!visible) return null;
  const warnings = ["silence", "clipping", "little_speech", "long_pause", "edge", "pause_noise"] as const;
  const input = (k: Field) => <label key={k} className="min-w-0">{t(`voxrun.${k}`)}
    <input className={field} name={k} value={draft[k]} aria-invalid={!Number.isFinite(values[k])}
      disabled={!!adapter && (k === "rank" || k === "alpha")}
      onChange={event => change({ [k]: event.target.value })} />
  </label>;
  return <fieldset disabled={blocked} className="min-w-0 space-y-3">
    <legend>{t("voxdata.version", { id: dataset_id, n: number(revision) })}</legend>
    {adapter && <p>{t("voxrun.reset", { id: adapter.adapter_id })}</p>}
    <label>{t("voxrun.profile")}
      <select className={field} value={profile ? profile_id : ""} disabled={!!adapter}
        onChange={event => { setProfiles({ ...profiles, [slot]: event.target.value }); setReview(""); }}>
        <option value="">{t("voxrun.choose")}</option>
        {status.profiles.map(p => <option key={p.profile_id} value={p.profile_id} disabled={!devicesFor(status, p.profile_id).length}>
          {p.label} · {p.profile_id}
        </option>)}
      </select>
    </label>
    <label>{t("voxrun.device")}
      <select className={field} value={device ? draft.device : ""} onChange={e => change({ device: e.target.value })}>
        <option value="">{t("voxrun.choose")}</option>
        {devices.map(d => <option key={d.device_id} value={d.device_id}>{d.label} · {d.kind} · {d.device_id}</option>)}
      </select>
    </label>
    {profile_id && (!devices.length || (draft.device && !device)) && <p role="alert">{t("voxsetup.device")}</p>}
    {device && <p>{device.label} · {device.device_id} · {t("voxrun.memory", {
      free: device.free_bytes == null ? "—" : number(device.free_bytes),
      total: device.total_bytes == null ? "—" : number(device.total_bytes),
    })}</p>}
    <div className="flex flex-wrap gap-2">{input("epochs")}{input("max_patches")}</div>
    <details>
      <summary className="cursor-pointer py-2">{t("voxrun.extra")}</summary>
      <div className="flex flex-wrap gap-2">{input("rank")}{input("alpha")}{input("lr")}{input("seed")}</div>
      <label><input type="checkbox" checked={draft.activation_checkpointing}
        onChange={e => change({ activation_checkpointing: e.target.checked })} /> {t("voxrun.recompute")}</label>
    </details>
    {!Object.values(values).every(Number.isFinite) && <p role="alert">{t("voxrun.invalid")}</p>}
    {!!over.length && <p role="alert">{t("voxrun.limit", { ids: over.map(c => c.clip_id).join(", "),
      frames: number(plan.max_patches * 2560), seconds: number(plan.max_patches * 0.16) })}</p>}
    {included.map(c => c.warnings.length > 0 && <p key={c.clip_id}>{c.clip_id}: {c.warnings.map(code => {
      const known = warnings.find(w => w === code);
      return known ? t(`voxdata.${known}`) : code;
    }).join(", ")}</p>)}
    {failure && <p role="alert">{failure}</p>}
    {confirmed && <p>{profile?.label} · {profile_id} · {draft.device} · {Object.entries(values).map(([k, n]) =>
      t(`voxrun.${k as Field}`) + ": " + number(n)).join(" · ")} · {t("voxrun.recompute")} {draft.activation_checkpointing ? "✓" : "–"}</p>}
    <button className={button} disabled={!valid} onClick={() => confirmed ? void submit() : setReview(signature)}>
      {confirmed ? t("voxrun.start") : t("voxrun.review")}
    </button>
  </fieldset>;
}
