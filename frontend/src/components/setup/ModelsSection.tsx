import { useCallback, useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import { ASR_VARIANT_I18N, GIGAAM_VARIANT_I18N, activeVariantId, audioSetup, retiredEngine, type VariantI18n } from "../../lib/modelVariants";
import { useTranslation } from "react-i18next";
import { Download, FolderDown, RefreshCw, Undo2, Users, X } from "lucide-react";
import SettingSwitch from "../settings/SettingSwitch";
import TinyAsrLanguages from "./TinyAsrLanguages";
import RuAccentV2 from "./RuAccentV2";
import YoBackups from "./YoBackups";
import { api, BASE, llmProviderOf, requestSetupDetails, SELECTION_CHANGED, slot, SetupError, type Capabilities, type SetupComponent, type SetupStatus } from "../../lib/api";
import { ModelFocusContext, OPEN_SETTINGS_EVENT, openSettings } from "../../lib/settingsNav";
import { SETTINGS_CHANGED, useChanged } from "../../lib/mcpBridge";
import { useSetupStatus, cachedStatus } from "../../lib/useSetupStatus";
import { isCloudEngine, refreshEngines, subscribeEngines, useEngines } from "../../lib/engines";
import { MAT3, MAT_CAM } from "../../lib/speech";
import { useDownloadErrorText, useGpuReasonText } from "../../lib/setupText";
import { fmtBytes } from "../../lib/format";
import CloudKeyTabs from "../cloud/CloudKeyTabs";
import GoogleTts from "../GoogleTts";
import OpenRouterModelSelect, { OpenRouterCatalogRow } from "../OpenRouterModelSelect";
import LlmProviders from "../LlmProviders";
import YtDlpTool from "../YtDlpTool";
import GpuNotice from "../GpuNotice";
import EngineTable from "../shell/EngineTable";
import DownloadQueuePanel from "./DownloadQueuePanel";
import IpaDictionaryDownload from "./IpaDictionaryDownload";
import ModelRouteSettings from "./ModelRouteSettings";
import ComponentUpdates from "./ComponentUpdates";
import { trainingModel, voxRunner } from "../../lib/componentUpdates";
import MatTts from "./MatTts";
import { LegacyDevice } from "./DeviceTargets";
import { modelRoutes } from "../../lib/modelRoutes";
import { defaultAsrEngine } from "../listening/engines";
import { tinyAsrLanguageCode } from "../../lib/blockDictation";
import DramaRuntimeStatus from "./DramaRuntimeStatus";
import { queueItems, queueSupported } from "../../lib/setupQueue";
import SetupRequirements from "./SetupRequirements";
import RemoveComponent from "../RemoveComponent";
import ConfirmDialog from "../ConfirmDialog";
import Hint from "../Hint";
import { takenFromLabel } from "../../lib/programs";
import HiggsModel from "./HiggsModel";
import { FishBatchTool } from "./AudioTools";
import VoxTrainingComponents from "./VoxTrainingComponents";
import { voxStatus } from "../../lib/voxTraining";
import { trainingSnapshot, validProfiles } from "../../lib/voxTrainingSetup";

// Модели и компоненты в настройках: список из /setup/status с кнопками скачки/докачки и прогрессом.
// part="cloud" — раздел «Облако» (ключ OpenRouter и потоки) на том же состоянии выбора.

type StorageInfo = {
  path: string;
  default_path: string;
  moved: boolean;
  used_bytes: number | null;
  free_bytes: number | null;
  job: { running: boolean; copied_bytes: number; total_bytes: number; error: string | null };
};

function knownBytes(value: number | null): value is number {
  return value !== null && Number.isSafeInteger(value) && value >= 0;
}

export function StorageMoveCard({ status, disabled, onDone, adopt }: {
  status: SetupStatus; disabled: boolean; onDone: () => void; adopt: (status: SetupStatus) => void;
}) {
  const { t, i18n } = useTranslation();
  const [info, setInfo] = useState<StorageInfo | null>(null);
  const [target, setTarget] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [readError, setReadError] = useState<string | null>(null);
  const [revision, reload] = useState(0);
  const [confirming, setConfirming] = useState(false);
  const opener = useRef<HTMLButtonElement>(null);
  const tracking = useRef(false);
  const completed = useRef(onDone);
  useLayoutEffect(() => { completed.current = onDone; }, [onDone]);
  useEffect(() => {
    let active = true;
    let timer: number | undefined;
    async function read() {
      try {
        const response = await fetch(BASE + "/setup/storage");
        if (!response.ok) throw new Error(String(response.status));
        const data = await response.json();
        if (!active) return;
        if (!data?.path || !data.default_path || typeof data.job?.running !== "boolean" || typeof data.moved !== "boolean") {
          throw new Error(data?.error || t("setup.catalogError"));
        }
        setInfo(data);
        setReadError(null);
        if (data.job.running) {
          tracking.current = true;
          timer = window.setTimeout(read, 1000);
        } else if (tracking.current) {
          tracking.current = false;
          setBusy(false);
          if (!data.job.error) {
            setTarget("");
            completed.current();
          }
        }
      } catch (error) {
        if (active) setReadError(error instanceof Error ? error.message : String(error));
      }
    }
    void read();
    return () => { active = false; window.clearTimeout(timer); };
  }, [revision, t]);
  const locked = disabled || status.active?.status === "downloading" || busy || !!info?.job.running || !!readError;
  const browse = async () => {
    if (locked) return;
    setBusy(true);
    setErr(null);
    try {
      const result = await api.setupBrowse();
      if (result.picked) {
        adopt(result.status);
        reload(n => n + 1);
      }
      if (result.errors.length) setErr(t("downloads.importErrors") + " · " + result.errors.join("; "));
    } catch (error) {
      setErr(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  };
  const destination = info?.moved ? info.default_path : target.trim();
  const startMove = async () => {
    if (locked || !info || !destination) return;
    setConfirming(false);
    setBusy(true);
    setErr(null);
    try {
      const response = await fetch(BASE + "/setup/storage/move", {
        method: "POST", headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ target: info.moved ? null : destination }),
      });
      if (!response.ok) {
        const failure = await response.json();
        throw new Error(failure.detail || failure.error || String(response.status));
      }
      tracking.current = true;
      reload(n => n + 1);
    } catch (e) {
      setBusy(false);
      setErr(e instanceof Error ? e.message : String(e));
    }
  };
  if (readError) return <p role="alert" className="text-xs text-warn wrap-anywhere">{readError}{" "}
    <button type="button" className="underline" onClick={() => reload(n => n + 1)}>{t("url.retry")}</button>
  </p>;
  if (!info) return <p role="status">{t("engineTable.loading")}</p>;
  const free = knownBytes(info.free_bytes) ? info.free_bytes : null;
  const job = info.job;
  const download = status.active;
  const failedId = download?.errorCode === "disk_space" && download.ids.length === 1 ? download.ids[0] : null;
  const need = status.components.find(component => component.id === failedId)?.spaceNeeded;
  const error = err || (!busy && job.error);
  const action = t(info.moved ? "setup.storageMoveBack" : "uxstorage.move");
  const done = job.running ? job.copied_bytes : download?.downloaded;
  const total = job.running ? job.total_bytes : download?.total;
  const ratio = total && total > 0 && done != null && done >= 0 ? Math.min(1, done / total) : undefined;
  const progressLabel = t(job.running ? "uxstorage.moving" : "setup.downloading");
  return (
    <div className="min-w-0 space-y-3 text-xs wrap-anywhere">
      <div className="space-y-2 rounded-lg border border-border bg-surface-2 p-3">
        <div className="flex flex-wrap justify-between gap-2">
          <span className="font-medium">{t("downloads.folder")}</span>
          <button type="button" className="text-accent-2 underline" onClick={() => {
            setErr(null);
            api.setupOpenModels().catch(error => setErr(error instanceof Error ? error.message : String(error)));
          }}>{t("downloads.openFolder")}</button>
        </div>
        <input readOnly aria-label={t("downloads.folder")} value={info.path} title={info.path} onFocus={event => event.target.select()}
          className="mono w-full min-w-0 rounded bg-surface px-2 py-1.5 focus-visible:outline-accent" />
        <div className="flex flex-wrap justify-between gap-2 text-muted">
          <span>{knownBytes(info.used_bytes) && info.used_bytes > 0
            ? t("uxstorage.used", { size: fmtBytes(info.used_bytes) }) : t("uxstorage.unknown")}</span>
          <span>{free === null ? t("downloads.freeUnknown") : t("downloads.free", { size: fmtBytes(free) })}</span>
        </div>
      </div>
      {(job.running || download?.status === "downloading") && <div role="status" className="space-y-1">
        <span>{progressLabel}{" "}
          {ratio !== undefined && ratio.toLocaleString(i18n.language, { style: "percent" })}</span>
        <progress className="w-full accent-accent" value={ratio} max={1}
          aria-label={progressLabel} />
      </div>}
      <div className="rounded-lg border border-border p-3 space-y-1">
        <button type="button" onClick={browse} disabled={locked}
          className="inline-flex items-center gap-2 text-accent-2 disabled:opacity-40">
          <FolderDown size={14} />{t("uxstorage.ready")}
        </button>
        <p className="text-muted">{t("uxstorage.import")}</p>
      </div>
      <div className="px-3 py-2.5 rounded-lg bg-surface-2 border border-border space-y-2">
      <div className="text-[12px] font-medium">{t("setup.storageMoveTitle")}</div>
      <div className="text-[11px] text-[var(--color-muted)]">{t("setup.storageMoveHint")}</div>
      {free !== null && need !== undefined && Number.isSafeInteger(need) && need > free &&
        <p role="alert" className="text-warn">{t("uxstorage.short", { size: fmtBytes(need - free) })}</p>}
      <div className="flex flex-wrap items-center gap-2">
        {info.moved ? <span className="mono">{destination}</span> :
        <input type="text" value={target} onChange={(e) => setTarget(e.target.value)} disabled={locked}
          aria-label={t("setup.storageMovePlaceholder")}
          placeholder={t("setup.storageMovePlaceholder")}
          className="flex-auto min-w-0 px-2.5 py-1.5 rounded-md bg-surface border border-border mono focus-visible:outline-accent disabled:opacity-40" />}
        <button type="button" ref={opener} onClick={() => setConfirming(true)} disabled={locked || !destination}
          className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-md border border-border text-accent-2 hover:border-accent disabled:opacity-40">
          {info.moved && <Undo2 size={12} />}{action}
        </button>
      </div>
      {confirming && <ConfirmDialog title={action} message={t("uxstorage.confirm", { path: destination })}
        confirmLabel={t("setup.storageMoveBtn")} disabled={locked} onConfirm={startMove}
        onCancel={() => { setConfirming(false); opener.current?.focus(); }} />}
      </div>
      {error && <p role="alert" className="text-warn">{error}</p>}
    </div>
  );
}

function VoxCpmStatus({ refreshAfterInstall }: { refreshAfterInstall: boolean }) {
  const { t } = useTranslation();
  // Invalidate before any newly mounted useEngines subscriber starts its read.
  useLayoutEffect(() => {
    if (refreshAfterInstall) refreshEngines();
  }, [refreshAfterInstall]);
  const engines = useEngines();
  // useEngines returns the cached snapshot first; only a new response can confirm readiness.
  const [staleSnapshot, setStaleSnapshot] = useState(engines);
  const checking = refreshAfterInstall || !engines || engines === staleSnapshot;
  const [timedOut, setTimedOut] = useState(false);
  // useEngines exposes no rejection. Bound the wait without discarding a late successful response.
  useEffect(() => {
    if (!checking || timedOut) return;
    const timer = setTimeout(() => setTimedOut(true), 10_000);
    return () => clearTimeout(timer);
  }, [checking, timedOut]);
  useLayoutEffect(() => subscribeEngines(() => {
    setStaleSnapshot(engines);
    setTimedOut(false);
  }), [engines]);
  useChanged(SETTINGS_CHANGED, () => {
    if (checking && timedOut) refreshEngines();
  });
  const engine = engines?.find((item) => item.id === "voxcpm2");
  const reason = typeof engine?.unavailable === "string" ? engine.unavailable.trim() : "";
  let message: string;
  let failed = false;
  if (checking) {
    failed = timedOut;
    message = t(timedOut ? "speech.engineUnavailable" : "settings.voxcpm2.checking");
  } else if (engine?.unavailable === null) message = t("settings.voxcpm2.ready");
  else {
    failed = true;
    if (!engine) message = t("settings.voxcpm2.notRegistered");
    else if (reason) message = t("settings.voxcpm2.unavailable", { reason });
    else message = t("speech.engineUnavailable");
  }
  return (
    <>
      <p role="status" className={failed ? "text-[var(--color-bad)]" : undefined}>{message}</p>
      {checking && timedOut && (
        <button type="button" className="text-[var(--color-accent-2)] underline" onClick={refreshEngines}>{t("url.retry")}</button>
      )}
    </>
  );
}

function VoiceRequirements() {
  const { t } = useTranslation();
  const engines = useEngines();
  if (!engines) return null;
  const local = engines.filter(engine => !isCloudEngine(engine.id));
  const groups = [
    { label: t("uxmodels.presets"), items: local.filter(engine => engine.presets?.length) },
    { label: t("uxmodels.sample"), items: local.filter(engine => engine.needs_voice && engine.presets?.length === 0 && !engine.ref_text_required) },
    { label: t("uxmodels.transcript"), items: local.filter(engine => engine.needs_voice && engine.presets?.length === 0 && engine.ref_text_required) },
  ];
  return groups.map(({ label, items }) => items.length > 0 && <p className="text-xs wrap-anywhere" key={label}>
    <span className="text-muted">{label}: </span>{items.map(engine => engine.name).join(", ")}
  </p>);
}

const engineIds = ["higgs-engine", "audiocpp-cuda13", "audiocpp-cuda12", "audiocpp-vulkan", "audiocpp-cpu", "qwen3-tts-engine", "qwen3-tts-vulkan", "qwen3-tts-cuda", "bsroformer-engine", "bsroformer-engine-cpu", "bsroformer-engine-vulkan", "bsroformer-engine-cuda12", "llama"];
const runtimeIds = ["onnxruntime", "onnxruntime-gpu", "cudnn", "ffmpeg", "cuda-runtime", "cuda12-runtime", "vcruntime"];

function sectionFor(id: string) {
  if (engineIds.includes(id) || runtimeIds.includes(id) || ["ytdlp", voxRunner, trainingModel].includes(id)) return "engines";
  if (/^(tinyasr|parakeet|asr-|crisperwhisper|silero-vad|langid)/.test(id)) return "asr";
  if (/^(ruaccent|ipa-)/.test(id)) return "text";
  if (/^(roformer|dpdfnet)/.test(id)) return "sep";
  if (id === "sortformer") return "diar";
  if (id.startsWith("gemma")) return "mt";
  return "tts";
}

export default function ModelsSection({ part = "models", focus: explicitFocus, keyRequest }: { part?: "models" | "cloud"; focus?: string; keyRequest?: number }) {
  const modalFocus = useContext(ModelFocusContext);
  const focus = explicitFocus ?? modalFocus;
  const { t, i18n } = useTranslation();
  const errText = useDownloadErrorText();
  const gpuReasonText = useGpuReasonText();
  // Выбор ASR-движка — из capabilities.selection. Legacy selection.asr остаётся старше нового default.
  const [cap, setCap] = useState<Capabilities | null>(null);
  const [capError, setCapError] = useState<string | null>(null);
  const capRequest = useRef<Promise<Capabilities> | null>(null);
  const asrEngine = defaultAsrEngine(cap ?? undefined);
  const [savingAsr, setSavingAsr] = useState(false);
  const [dramaVram, setDramaVram] = useState<string>("0");
  // Сохранения по очереди: при быстрой смене (стрелками) последним на сервер приходит последнее значение.
  const dramaSaves = useRef<Promise<unknown>>(Promise.resolve());
  const [tab, setTab] = useState<string>(() => sectionFor(focus || ""));
  const [routeChoices, setRouteChoices] = useState<Record<string, { language: string; backend: string; pick: string | null }>>({});
  const [focusId, setFocusId] = useState(focus || "");
  const [previousFocus, setPreviousFocus] = useState(focus);
  if (previousFocus !== focus) {
    setPreviousFocus(focus);
    setFocusId(focus || "");
    setTab(sectionFor(focus || ""));
  }
  useEffect(() => {
    const open = (e: Event) => {
      const [section, part] = String((e as CustomEvent<string>).detail ?? "").split(":");
      if (section === "models") {
        scrolledFor.current = null;
        setFocusId(part || "");
        setTab(sectionFor(part || ""));
      }
    };
    window.addEventListener(OPEN_SETTINGS_EVENT, open);
    return () => window.removeEventListener(OPEN_SETTINGS_EVENT, open);
  }, []);
  const trainingFocus = focusId === voxRunner || focusId === trainingModel;
  const showTraining = tab === "tts" || (tab === "engines" && trainingFocus);
  const modelPanel = useRef<HTMLDivElement>(null);
  const settingsPanel = useRef<HTMLDivElement>(null);
  const tinyLanguage = focusId.startsWith("tinyasr/") ? tinyAsrLanguageCode(focusId.slice("tinyasr/".length)) : "";
  const queuePanel = useRef<HTMLDivElement>(null);
  const scrolledFor = useRef<string | null>(null);
  // Выбор варианта в дропдаунах поднят СЮДА (а не в локальный useState VariantPicker) — иначе ре-рендер
  // секции ремаунтил пикер и сбрасывал выбор на дефолт. Ключ = ids[0] группы.
  const [picks, setPicks] = useState<Record<string, string>>({});
  const [err, setErr] = useState<string | null>(null);            // ошибки скачки/импорта — показываем, не глотаем
  // Облачные движки OpenRouter — НЕ отдельный блок, а альтернатива локальному движку ВНУТРИ каждой группы
  // (перевод: Gemma|свой сервер|OpenRouter, TTS: Higgs|OpenRouter), как Parakeet|Whisper в ASR. Ключ общий на все стадии.
  const [orVoices, setOrVoices] = useState<{ name: string; gender: string; age: string; ru: boolean }[]>([]);
  const [ttsRu, setTtsRu] = useState<boolean | null>(null);
  const loadCap = useCallback(() => {
    const request = api.capabilities();
    capRequest.current = request;
    return request.then((c) => {
      if (request !== capRequest.current) return;
      setCap(c);
      setCapError(null);

      setDramaVram(slot(c.selection, "drama_vram_gb") || "0");
    }, (e: unknown) => {
      if (request === capRequest.current) setCapError(e instanceof Error ? e.message : String(e));
    });
  }, []);
  // Статус компонентов + фоновая закачка (опрос, пока она идёт). Скачанный вариант становится активным на
  // бэке — после закачки перечитываем выбор.
  const [initialStatus] = useState(cachedStatus);
  useLayoutEffect(requestSetupDetails, []);
  const setup = useSetupStatus(() => { loadCap(); }, initialStatus);
  const { status, error: statusErr, refresh: refreshStatus, adopt, downloading } = setup;
  const voxInstalled = status?.components.find(c => c.id === "voxcpm2")?.installed;
  const [awaitingInstall, setAwaitingInstall] = useState(voxInstalled === false);
  if (voxInstalled === false && !awaitingInstall) setAwaitingInstall(true);
  // Settlement and import publish status before invalidating engines, even while the row is unmounted.
  useLayoutEffect(() => subscribeEngines(() => {
    if (cachedStatus()?.components.some(c => c.id === "voxcpm2" && c.installed)) setAwaitingInstall(false);
  }), []);
  const prog = downloading ? status?.active ?? null : null;
  const partPct = (id: string) => {
    const p = prog?.parts.find((x) => x.id === id);
    return p && p.total > 0 ? (p.done / p.total) * 100 : !prog?.requirement && prog?.ids.includes(id) ? 0 : null;
  };
  useEffect(() => {
    if (!focusId) scrolledFor.current = null;
  }, [focusId]);
  useLayoutEffect(() => {
    if (part !== "models" || !focusId || tab !== sectionFor(focusId)) return;
    if (scrolledFor.current === focusId) return;
    if (!settingsPanel.current) return;
    const target = Array.from(settingsPanel.current.querySelectorAll<HTMLElement>("[data-model]"))
      .find(el => el.dataset.model === (tinyLanguage ? "tinyasr" : focusId));
    if (!target) return;
    const disclosure = target.closest("details");
    if (disclosure) disclosure.open = true;
    target.scrollIntoView({ block: "nearest" });
    target.focus({ preventScroll: true });
    scrolledFor.current = focusId;
  });

  useEffect(() => {
    void loadCap();
    return () => { capRequest.current = null; };
  }, [loadCap]);
  const selv = (k: string) => slot(cap?.selection, k) ?? "";
  const hasOrKey = cap?.selection?.or_key_set === true;
  async function chooseAsr(id: string, cloud: boolean) {
    if (savingAsr) return;
    if (cloud && !hasOrKey) { openSettings("cloud:key"); return; }
    setSavingAsr(true);
    try {
      // Keep the previous provider until the requested local engine has been saved.
      if (!cloud) await api.setSelection("asr_engine", id);
      if (cloud || selv("or_asr_on") === "1") await api.setSelection("or_asr_on", cloud ? "1" : "0");
    } catch (error) {
      setErr(error instanceof Error ? error.message : String(error));
    } finally {
      await loadCap();
      setSavingAsr(false);
    }
  }
  // the status follows too: which engine build and which components a choice owes is the server's answer
  const setSel = (k: string, v: string) => api.setSelection(k, v).catch((error) => {
    setupErr(error);
    window.dispatchEvent(new Event(SELECTION_CHANGED));
  });
  // Голоса выбранной облачной TTS-модели (пол/возраст/русский) для дропдауна + предупреждения о русском.
  const ttsProvider = slot(cap?.selection, "tts_provider") ?? (selv("or_tts_on") === "1" ? "openrouter" : "local");
  const orTtsModel = slot(cap?.selection, ttsProvider === "google" ? "google_tts_model" : "or_tts_model") ?? "";
  const autocast = selv("or_tts_autocast") !== "0";
  useEffect(() => {
    let active = true;
    const voices = orTtsModel ? api.openrouterVoices(orTtsModel) : Promise.resolve({voices:[],supportsRussian:null});
    voices.then((r) => { if (active) { setOrVoices(r.voices); setTtsRu(r.supportsRussian); } }).catch((e:unknown)=>{ if (active) setErr(e instanceof Error ? e.message : String(e)); });
    return () => { active = false; };
  }, [orTtsModel]);
  const setupErr = (e: unknown) => setErr(e instanceof SetupError ? `${errText(e.code)} · ${e.detail}` : e instanceof Error ? e.message : String(e));
  const [asking, setAsking] = useState<{ ids: string[]; group?: string; training?: string } | null>(null);
  const opener = useRef<{ button: HTMLButtonElement; card: HTMLElement | null } | null>(null);
  const live = queueItems(status).filter(job => job.status === "queued" || job.status === "downloading");
  const waiting = (id: string) => live.find(job => !job.requirement && job.ids.includes(id));
  const positionLabel = (id: string) => {
    const position = waiting(id)?.position;
    return position && t("queue84.position", { n: position.toLocaleString(i18n.language) });
  };
  const legacyBusy = downloading && !queueSupported(status);
  const addLabel = live.length ? t("queue84.add") : t("setup.downloadOne");
  const starting = useRef(false);
  const [pending, setPending] = useState(false);
  const [profileRevision, setProfileRevision] = useState(0);
  const dl = (button: HTMLButtonElement, target: string | string[], group?: string, training?: string) => {
    const ids = typeof target === "string" ? [target] : target;
    if (legacyBusy || starting.current || ids.some(waiting)) return;
    opener.current = { button, card: button.closest("[data-model]") };
    setAsking({ ids, group, training });
  };
  useLayoutEffect(() => {
    if (asking || pending || !opener.current) return;
    const { button, card } = opener.current;
    opener.current = null;
    if (button.isConnected && !button.disabled) button.focus();
    else (card?.querySelector<HTMLElement>("select:not(:disabled)") ?? card)?.focus();
  }, [asking, pending]);
  const startDownload = async (target: string[] | string, confirmed?: string, training?: string) => {
    if (typeof target === "string" ? retiredEngine(target) : target.some(retiredEngine)) {
      setErr(t("audioMigration.retired"));
      return;
    }
    setAsking(null);
    if (starting.current || legacyBusy || (!queueSupported(status) && cachedStatus()?.active?.status === "downloading")) return;
    if (typeof target === "string" ? live.some(job => job.requirement === target) : target.some(waiting)) {
      setErr(t("queue84.failed"));
      await refreshStatus().catch(setupErr);
      return;
    }
    starting.current = true;
    setPending(true);
    setErr(null);
    let started = false;
    try {
      if (training && typeof target !== "string") {
        const [profiles, current] = await Promise.all([voxStatus(AbortSignal.timeout(15000)), refreshStatus()]);
        const component = current.components.find(c => c.id === target[0]);
        if (current.active?.status === "downloading" || queueItems(current).some(j => j.status === "queued" || j.status === "downloading")) {
          setErr(t("downloads.errBusy"));
          return;
        }
        if (!validProfiles(profiles) || trainingSnapshot(profiles, current) !== training ||
            !component || component.delivery !== "download" || component.fitsVram === false ||
            (current.freeBytes != null && current.freeBytes < component.spaceNeeded) ||
            cachedStatus() !== current || !modelPanel.current?.isConnected) {
          setErr(t("synthesisSetup.changed"));
          return;
        }
      }
      if (typeof target === "string") await api.setupRequirement(target, confirmed);
      else await api.setupDownload(target);
      started = true;
    } catch (e) {
      if (training) {
        setErr(e instanceof SetupError ? errText(e.code) : t("voxsetup.error"));
      } else if (e instanceof SetupError && (e.code === "requirement_changed" || e.code === "requirement_blocked")) {
        setErr(t("synthesisSetup.changed"));
      } else setupErr(e);
    } finally {
      try {
        const current = await refreshStatus();
        if (started && current.active?.status !== "downloading") {
          refreshEngines();
          await loadCap();
        }
      } catch (e) { setupErr(e); }
      starting.current = false;
      if (training) setProfileRevision(n => n + 1);
      setPending(false);
    }
  };
  const confirmDownload = () => {
    if (!asking || !status) return null;
    const stale = asking.group && picks[asking.group] && picks[asking.group] !== asking.ids[0];
    const comps = asking.ids.map((id) => status.components.find((c) => c.id === id)).filter((c): c is SetupComponent => !!c);
    if (legacyBusy || stale || comps.length !== asking.ids.length || (statusErr !== null && asking.ids.includes("voxcpm2"))
        || (asking.training && (statusErr !== null || downloading || live.length || !showTraining))) {
      setAsking(null);
      return null;
    }
    const size = comps.reduce((n, c) => n + Math.max(0, c.size - c.bytesOnDisk), 0);
    const need = comps.reduce((n, c) => n + c.spaceNeeded, 0);
    const vram = Math.max(0, ...comps.map((c) => c.vram ?? 0));
    const fits = status.freeBytes == null || need <= status.freeBytes;
    const message = [
      t("settings.dlSize", { size: fmtBytes(size), need: fmtBytes(need) }),
      status.freeBytes != null ? t(fits ? "settings.dlFree" : "settings.dlNoSpace", { free: fmtBytes(status.freeBytes) }) : "",
      vram ? t("settings.dlVram", { vram: fmtBytes(vram) }) : "",
    ].filter(Boolean).join(" ");
    return <ConfirmDialog title={t("settings.dlTitle", { name: comps.map((c) => c.name).join(", ") })} message={message} confirmLabel={addLabel}
      disabled={!fits || legacyBusy || comps.some(c => waiting(c.id) || c.delivery !== "download" || ((!c.installed || c.id === "drama3") && exceedsVram(c)))}
      onConfirm={() => startDownload(asking.ids, undefined, asking.training)} onCancel={() => setAsking(null)} />;
  };
  useChanged(SETTINGS_CHANGED, () => { loadCap(); refreshStatus().catch(setupErr); });
  useChanged(SELECTION_CHANGED, () => { loadCap(); refreshStatus().catch(setupErr); });
  const browseId = async (id: string) => {
    if (prog) return;
    try {
      const r = await api.setupBrowse(id);
      if (r.picked) adopt(r.status);
      if (r.errors.length > 0) setErr(`${t("downloads.importErrors")} · ${r.errors.join("; ")}`);
    } catch (e) { setupErr(e); }
  };
  const browseBtn = (id: string) => (
    <button onClick={() => browseId(id)} disabled={!!prog || !!waiting(id)} title={t("settings.browseFolder")}
      aria-label={t("settings.browseFolder") + ": " + get(id)?.name}
      className="shrink-0 inline-flex items-center px-1.5 py-1 rounded-md border border-[var(--color-border)] text-[var(--color-muted)] hover:border-[var(--color-accent)] hover:text-[var(--color-text)] disabled:opacity-40">
      <FolderDown size={12} />
    </button>
  );
  if (part === "cloud") return (
    <CloudKeyTabs onSaved={loadCap} keyRequest={keyRequest}>
      {capError && <p role="alert">{t("up08.failed")} <button onClick={loadCap}>{t("url.retry")}</button></p>}
      {err && <p role="alert">{err}</p>}
      {hasOrKey && <OpenRouterCatalogRow />}
      {hasOrKey && (
        <div className="px-2.5 py-2 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)]">
          <div className="flex items-center gap-2.5">
            <span className="w-1.5 h-1.5 rounded-full shrink-0 bg-[var(--color-muted)]" />
            <div className="min-w-0 flex-1">
              <div className="text-[12px] font-medium truncate">{t("cloud.threads")} <Hint text={t("cloud.threadsHint")} /></div>
            </div>
            <select aria-label={t("cloud.threads")} value={selv("or_concurrency") || "6"} onChange={(e) => { setErr(null); void setSel("or_concurrency", e.target.value); }}
              className="shrink-0 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[11px] mono focus:border-[var(--color-accent)] focus:outline-none">
              {["1", "2", "4", "6", "8", "12", "16"].map((o) => <option key={o} value={o}>{o}</option>)}
            </select>
          </div>
        </div>
      )}
    </CloudKeyTabs>
  );

  const audio = status && audioSetup(status, t, statusErr || capError);
  const routes = audio && modelRoutes(audio.status);
  const tabs = new Map([
    ["tts", t("settings.roleTts")], ["asr", t("settings.roleAsr")],
    ["text", t("settings.roleText")], ["mt", t("settings.roleMt")],
    ["sep", t("settings.roleSep")], ["diar", t("settings.roleDiar")],
  ]);
  if (routes) for (const route of routes) {
    if (!tabs.has(route.task)) tabs.set(route.task, route.task);
  }
  tabs.set("engines", t("engineTable.engines"));
  tabs.set("storage", t("engineTable.storage"));
  const navigation = <div role="tablist" aria-label={t("engineTable.pageTitle")} className="mb-3 flex flex-wrap gap-1">
    {[...tabs].map(([id, label]) => <button type="button" key={id} role="tab" aria-selected={tab === id}
      onClick={() => {
        if (id !== tab) scrolledFor.current = focusId;
        setTab(id);
      }}
      className="min-w-0 max-w-full flex-auto rounded-md border border-border px-2 py-1.5 text-xs font-medium wrap-anywhere text-muted hover:text-text focus-visible:outline-accent aria-selected:border-accent aria-selected:bg-accent/10 aria-selected:text-text">
      {label}
    </button>)}
  </div>;
  if (!status || !audio) {
    const section = tabs.get(tab);
    const label = section && (status || (focusId && tab === sectionFor(focusId)))
      ? t(status ? "r34wait.audio" : "r34wait.models", { section })
      : t("engineTable.loading");
    return (
      <>
        {navigation}
        {statusErr !== null ? (
          <p role="alert">{t("setup.catalogError")}{" "}
            <button type="button" onClick={() => refreshStatus().catch(setupErr)}>{t("url.retry")}</button>
          </p>
        ) : (
          <p role="status" aria-label={label}
            className="rounded-lg border border-border bg-surface-2 p-4 text-sm font-medium wrap-anywhere">
            {label}
          </p>
        )}
      </>
    );
  }
  const byId = Object.fromEntries(status.components.map((c) => [c.id, c]));
  const get = (id: string) => byId[id] as SetupComponent | undefined;

  // строка одного компонента (кнопка скачать/докачать + прогресс)
  const visible = new Set<string>();
  const progress = (c: SetupComponent, pct: number) => (
    <div className="w-24 shrink-0">
      <div role="progressbar" aria-label={c.name} aria-valuenow={Math.round(pct)}
        className="h-1.5 rounded-full bg-[var(--color-border)] overflow-hidden">
        <div className="h-full bg-[var(--color-accent)] transition-[width] motion-reduce:transition-none" style={{ width: `${pct}%` }} />
      </div>
      <div className="mono text-[10px] text-[var(--color-muted)] text-right mt-0.5">{Math.round(pct).toLocaleString(i18n.language)}%</div>
    </div>
  );
  const rowView = (c: SetupComponent, training?: string) => {
    const pct = partPct(c.id);
    const active = pct != null;
    const runtime = c.id === "drama3" ? c.dramaRuntime : null;
    const repairId = runtime?.state === "outdated" && c.installed && runtime.canRepair === true &&
      typeof runtime.repairId === "string" && runtime.repairId.trim() && runtime.repairId !== c.id && status.queue
      ? runtime.repairId : null;
    const runtimeBusy = !!runtime && (runtime.state === "busy" || !!(runtime.repairId && waiting(runtime.repairId)));
    return (
      <div key={c.id} tabIndex={-1} data-model={c.id} data-settings-part={c.id} className={`flex flex-wrap items-center gap-2.5 px-2.5 py-2 rounded-lg border ${focusId === c.id ? "border-[var(--color-accent)]" : "border-[var(--color-border)]"} bg-[var(--color-surface-2)]`}>
        <span className={`w-1.5 h-1.5 rounded-full shrink-0 ${c.installed ? "bg-[var(--color-accent)]" : "bg-[var(--color-muted)]"}`} />
        <div className="min-w-0 flex-1 basis-40 [overflow-wrap:anywhere]">
          <div className="text-[12px] font-medium">{c.name} {c.purpose && <Hint text={c.purpose} />}</div>
          <div className="text-[11px] text-[var(--color-accent)]">{positionLabel(c.id)}</div>
          <div className="mono text-[10px] text-[var(--color-muted)] break-words">{c.vram ? `${fmtBytes(c.vram)} VRAM · ` : ""}{fmtBytes(c.size)} {t("settings.disk")}</div>
          {c.id.startsWith("ruaccent") && <div className="text-[11px]">
            {t("ru2.bytes", { size: c.size.toLocaleString(i18n.language) })} · {t(c.installed ? "setup.installed" : "settings.notInstalled")}
          </div>}
          {c.id === "ruaccent" && !statusErr && status !== initialStatus && <YoBackups info={status.yoBackups} />}
          {c.id === "voxcpm2" && <div className="text-[11px] text-[var(--color-muted)] break-words">
            <p>{t("settings.voxcpm2.hint")}</p>
            {c.installed ? <VoxCpmStatus refreshAfterInstall={awaitingInstall} />
              : <p role="status">{t("settings.notInstalled")}</p>}
          </div>}
          {runtime && <DramaRuntimeStatus runtime={runtime} component={c} status={status} repairId={repairId}
            disabled={requirementsDisabled || active || !!waiting(c.id) || !!asking}
            refresh={refreshStatus} start={startDownload} />}
          {c.takenFrom && <div className="text-[10px] text-[var(--color-accent)]">{takenFromLabel(t, c.takenFrom)}</div>}
        </div>
        {active ? progress(c, pct) : (
          <div role="group" aria-label={c.name} className="flex flex-wrap items-center gap-1.5">
            <RemoveComponent c={c} disabled={runtimeBusy || !!prog || !!waiting(c.id)} onDone={(s) => { adopt(s); loadCap(); }} onError={setErr} />
            {!training && !runtimeBusy && !repairId && browseBtn(c.id)}
            {training && c.delivery !== "download" ? <span>{t(c.delivery === "bundled" ? "setup.bundled" : "setup.external")}</span>
            : c.fitsVram === false && (!c.installed || c.id === "drama3" || training)
              ? <span className="text-[11px] text-[var(--color-warn)]">{t("setup.noVramShort")}</span>
              : <button onClick={e => dl(e.currentTarget, c.id, undefined, training)} disabled={runtimeBusy || pending || legacyBusy || !!waiting(c.id) || c.delivery !== "download" || (!!training && (downloading || live.length > 0))}
                  aria-label={(c.installed ? t("settings.redownload") : addLabel) + ": " + c.name}
                  className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md text-[12px] border border-[var(--color-border)] text-[var(--color-accent-2)] hover:border-[var(--color-accent)] disabled:opacity-40">
                  {c.installed ? <RefreshCw size={12} /> : <Download size={12} />}{c.installed ? t("settings.redownload") : addLabel}
                </button>}
          </div>
        )}
      </div>
    );
  };

  // модель с выбором кванта: дропдаун вариантов + скачать выбранный. КОНТРОЛИРУЕМЫЙ — выбранное значение
  // берётся из поднятого picks / активного выбора (active.json), НЕ из внутреннего useState (иначе ре-рендер
  // секции сбрасывал бы дропдаун на дефолт). При смене — пишем picks и активируем на бэке (если установлен).
  const qwenIds = ["qwen3-tts", "qwen3-tts-q8_0"];
  const exceedsVram = (v: SetupComponent) => {
    if (v.fitsVram !== false) return false;
    if (!qwenIds.includes(v.id) || !Array.isArray(status.requirements)) return true;
    const suffix = v.id === qwenIds[1] ? ":Q8_0" : ":Q4_K_M";
    return !status.requirements.some(row => row?.backend === "cpu" && typeof row.key === "string" && row.key.endsWith(suffix));
  };
  const shownVariant = (ids: string[], variants: SetupComponent[]) =>
    picks[ids[0]] ?? activeVariantId(ids, cap?.selection ?? {}) ?? variants.find(v => v.installed)?.id ??
    variants.find(v => !exceedsVram(v))?.id ?? variants[0]?.id ?? "";
  const qwenPick = shownVariant(qwenIds, qwenIds.map(get).filter(Boolean) as SetupComponent[]);
  const quant = qwenPick === "qwen3-tts-q8_0" ? "Q8_0" : "Q4_K_M";
  const requirementsDisabled = legacyBusy || pending || statusErr !== null || status === initialStatus;
  const requirementsProps = { status, start: startDownload, disabled: requirementsDisabled };
  const activeQuant = selv("qwen_tts_quant") || "Q4_K_M";
  const activateQwen = async (id: string) => {
    if (starting.current || legacyBusy) return;
    starting.current = true;
    setPending(true);
    setErr(null);
    try {
      await api.selectModel(id);
      refreshEngines();
      await loadCap();
    } catch (e) {
      setupErr(e);
    } finally {
      starting.current = false;
      setPending(false);
    }
  };
  const requirementVersion = JSON.stringify(status.requirements);
  const variantPicker = (base: string, ids: string[], i18n?: VariantI18n) => {
    const variants = ids.map(get).filter(Boolean) as SetupComponent[];
    const pick = shownVariant(ids, variants);
    const c = get(pick);
    if (!c) return null;
    visible.add(c.id);
    const quant = (v: SetupComponent) => i18n?.[v.id] ? t(i18n[v.id].label) : (v.name.match(/\b(q\d[\w]*|int8|fp32|f16|large-v3-turbo|large-v3|tiny|base|small|medium)\b/i)?.[1] ?? v.name);
    const hint = i18n?.[c.id] ? t(i18n[c.id].hint) : "";
    const pct = partPct(c.id);
    const active = pct != null;
    return (
      <div data-model={c.id} tabIndex={-1} className={`@container min-w-0 px-2.5 py-2 rounded-lg border bg-[var(--color-surface-2)] ${focusId === c.id ? "border-[var(--color-accent)]" : "border-[var(--color-border)]"}`}>
        <div className="grid grid-cols-1 items-center gap-2 @min-[34rem]:grid-cols-[minmax(0,1fr)_minmax(0,38%)_auto]">
          <div className="min-w-0 [overflow-wrap:anywhere]">
            <div className="text-[12px] font-medium [overflow-wrap:anywhere]">{base} · {quant(c)} {hint && <Hint text={hint} />}</div>
            <div className="mono text-[10px] text-[var(--color-muted)] [overflow-wrap:anywhere]">{c.vram ? `${fmtBytes(c.vram)} VRAM · ` : ""}{fmtBytes(c.size)} {t("settings.disk")} · {t(c.installed ? "setup.installed" : "settings.notInstalled")}</div>
            {exceedsVram(c) && !c.installed && <div className="text-[11px] text-[var(--color-warn)]">{t("setup.noVram")}</div>}
            <div className="text-[11px] text-[var(--color-accent)]">{positionLabel(c.id)}</div>
          </div>
          <select aria-label={base} value={pick} disabled={ids === qwenIds && (pending || legacyBusy)} onChange={(e) => {
              if (ids === qwenIds && (starting.current || legacyBusy)) return;
              const id = e.target.value;
              if (ids === qwenIds) setAsking(null);
              setPicks((p) => ({ ...p, [ids[0]]: id }));
              const sv = get(id);
              // установлен -> активируем сразу; не установлен -> активируется автоматически после скачки
              if (sv?.installed && ids === qwenIds) void activateQwen(id);
              else if (sv?.installed) api.selectModel(id).then(loadCap).catch((er) => setErr(er instanceof Error ? er.message : String(er)));
            }}
            className="w-full min-w-0 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[11px] mono focus:outline-2 focus:outline-[var(--color-accent)]">
            {variants.map((v) => <option key={v.id} value={v.id} disabled={exceedsVram(v) && !v.installed}>{quant(v)}{v.installed ? " ✓" : ""}{exceedsVram(v) ? ` · ${t("setup.noVramShort")}` : ""}</option>)}
          </select>
          {active ? (
            <span className="mono text-[11px] text-[var(--color-accent)] w-10 text-right">{Math.round(pct ?? 0)}%</span>
          ) : (
            <div role="group" aria-label={c.name} className="flex flex-wrap items-center gap-1.5">
              <RemoveComponent c={c} disabled={!!prog || !!waiting(c.id)} onDone={(s) => { adopt(s); loadCap(); }} onError={setErr} />
              {browseBtn(c.id)}
              <button onClick={e => dl(e.currentTarget, c.id, ids[0])}
                disabled={pending || legacyBusy || !!waiting(c.id) || c.delivery !== "download" || (exceedsVram(c) && !c.installed)}
                aria-label={(c.installed ? t("settings.redownload") : addLabel) + ": " + c.name}
                title={exceedsVram(c) && !c.installed ? t("setup.noVram") : c.installed ? t("settings.redownload") : addLabel}
                className="shrink-0 inline-flex items-center gap-1 px-2 py-1 rounded-md text-[12px] border border-[var(--color-border)] text-[var(--color-accent-2)] hover:border-[var(--color-accent)] disabled:opacity-40">
                {c.installed ? <RefreshCw size={12} /> : <Download size={12} />}
              </button>
            </div>
          )}
        </div>
      </div>
    );
  };

  const group = (label: string, children: React.ReactNode) => (
    <div className="mb-3">
      <div className="text-[11px] uppercase tracking-[0.14em] text-[var(--color-muted)] mb-1.5">{label}</div>
      <div className="space-y-1.5">{children}</div>
    </div>
  );

  const rowOf = (id: string) => {
    const c = get(id);
    if (!c) return null;
    visible.add(id);
    return rowView(c);
  };

  // Тумблер движка «локально | OpenRouter» — тот же вид, что переключатель Parakeet|Whisper в группе ASR.
  const orRowCls = "px-2.5 py-2 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)]";
  // На чём считать стадию (устройство): Авто / GPU (CUDA) / Vulkan / CPU — свои табы в каждом разделе, по
  // аналогии с провайдерами. Независимый ключ на стадию (tts_backend / sep_backend / diar_backend / asr_backend).
  // Озвучка, распознавание, сепарация и диаризация идут на audio.cpp и BSRoformer, у которых
  // есть сборки Vulkan и CUDA 12.9.
  const deviceRoutes = routes?.some(route => route.targets !== undefined);
  const backendTabs = (k: string) => {
    if (deviceRoutes) return null;
    const cur = selv(k) || "auto";
    const gpuOff = !status.gpu.cudaBuild;
    return (
      <div className="flex gap-1 mb-1.5">
        {([["auto", t("settings.auto")], ["gpu", "GPU (CUDA)"], ["vulkan", "Vulkan"], ["cpu", "CPU"]] as const).map(([id, label]) => (
          <button key={id} onClick={() => setSel(k, id)} disabled={id === "gpu" && gpuOff && cur !== "gpu"}
            title={id === "gpu" && gpuOff ? gpuReasonText(status.gpu) : undefined}
            className={`flex-1 px-2 py-1.5 rounded-md text-[12px] font-medium border transition-colors ${cur === id ? "border-[var(--color-accent)] bg-[color-mix(in_oklab,var(--color-accent)_14%,transparent)] text-[var(--color-text)]" : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"} disabled:opacity-40`}>{label}</button>
        ))}
      </div>
    );
  };
  const orSelectCls = "w-full bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[11px] mono focus:border-[var(--color-accent)] focus:outline-none";
  // Модели OpenRouter стадии: имя, цена, контекст — из каталога (кэш на сервере).
  const orModelSelect = (kind: "tts" | "asr", k: string, empty: string) => (
    <OpenRouterModelSelect kind={kind} value={selv(k)} onChange={(id) => { if (id) setSel(k, id); }} placeholder={empty} />
  );
  const needsGemma = llmProviderOf(cap?.selection, "llm") === "local";

  const driverUrl = get("nvidia-driver")?.externalUrl;
  const fish = get("fish-audio");
  const hasMat = get(MAT3) || get(MAT_CAM) || ("packages" in status && Array.isArray(status.packages)
    && status.packages.some(row => row?.unitId === MAT3 || row?.unitId === MAT_CAM));
  const updateProps = { setup, status, loadCap, selection: JSON.stringify([cap?.selection, picks, tab]),
    disabled: requirementsDisabled || !!capError || !cap || !!asking };

  return (
    <>
      {navigation}
    <div ref={settingsPanel}>
      {confirmDownload()}
      <div ref={queuePanel}>
        <DownloadQueuePanel status={status} refresh={refreshStatus} onResume={startDownload} onResumeRequirement={startDownload} />
        {legacyBusy && status.components.map(component => {
          const pct = partPct(component.id);
          if (pct === null || sectionFor(component.id) === tab) return null;
          return <div key={component.id} data-model={component.id} className="mb-2 flex flex-wrap items-center gap-2 text-xs wrap-anywhere">
            {component.name}{progress(component, pct)}
          </div>;
        })}
      </div>
      {tab === "asr" && audio.notice && <p role="status" className="mb-2 text-xs text-muted">{audio.notice}</p>}
      {statusErr && (tab !== "tts" || !get("voxcpm2") || ttsProvider !== "local") && <div role="alert" className="text-[var(--color-warn)]">{t("setup.catalogError")}{" "}
        <button type="button" onClick={() => refreshStatus().catch(setupErr)}>{t("url.retry")}</button>
      </div>}
      {tab === "engines" && (
        <div className="space-y-3">
          <details open={trainingFocus}>
            <summary className="cursor-pointer text-xs font-medium">{t("up08.title")}</summary>
            <ComponentUpdates {...updateProps} />
          </details>
          <p className="text-[11px] leading-relaxed text-[var(--color-muted)]">{t("engineTable.hint")}</p>
          <VoiceRequirements />
          <EngineTable onDownload={id => { setFocusId(id); setTab(sectionFor(id)); }} />
          <div>
            <div className="text-[11px] uppercase tracking-[0.14em] text-[var(--color-muted)] mb-1.5">{t("engineTable.engineComponents")}</div>
            <div className="space-y-1.5">
              {engineIds.map(rowOf)}
            </div>
          </div>
          <div>
            <div className="text-[11px] uppercase tracking-[0.14em] text-[var(--color-muted)] mb-1.5">{t("engineTable.runtimeLibraries")}</div>
            <div className="space-y-1.5">
              {runtimeIds.map(rowOf)}
              <YtDlpTool installed={!!get("ytdlp")?.installed} row={rowOf("ytdlp")} />
            </div>
          </div>
        </div>
      )}
      {tab === "storage" && (
        <StorageMoveCard status={status} disabled={requirementsDisabled || downloading || live.length > 0 || !!asking}
          adopt={adopt} onDone={() => { refreshStatus().catch(setupErr); }} />
      )}
      {err && (
        <div className="mb-3 flex items-start gap-2 px-2.5 py-2 rounded-lg border border-[var(--color-danger,#ef4444)]/40 bg-[color-mix(in_oklab,#ef4444_10%,transparent)] text-[11px]">
          <span className="mono text-[var(--color-danger,#ef4444)] break-words flex-1">{err}</span>
          <button onClick={() => setErr(null)} className="shrink-0 text-[var(--color-muted)] hover:text-[var(--color-text)]"><X size={12} /></button>
        </div>
      )}
      {tab !== "storage" && tab !== "engines" && (<div>
      {!tabs.has(tab) && <p role="alert">{t("up08.changed")}</p>}
      <ModelRouteSettings key={tab} status={audio.status} setup={setup} queuePanel={queuePanel}
        task={tab} choice={routeChoices[tab]} onChoice={choice => setRouteChoices(previous => ({ ...previous, [tab]: choice }))}
        disabled={updateProps.disabled} />
      <div className="mb-3 space-y-2">
        <GpuNotice gpu={status.gpu} driverUrl={driverUrl} />
        {!deviceRoutes && (status.gpu.cards.length > 0 || status.gpu.reason === "gpu_missing" || !!selv("gpu_index")) &&
          <LegacyDevice gpu={status.gpu} saved={selv("gpu_index") || "auto"}
            disabled={requirementsDisabled || !cap || !!capError} />}
        {capError && <div role="alert" className="text-xs text-warn">{t("up08.failed")}{" "}
          <button type="button" onClick={() => window.dispatchEvent(new Event(SELECTION_CHANGED))}>{t("url.retry")}</button>
        </div>}
      </div>
      {tab === "tts" && group(t("settings.roleTts"), <>
        <div className="flex gap-1 mb-2">
          {(["local", "openrouter", "google"] as const).map(provider => <button key={provider} onClick={() => api.setSelection("tts_provider",provider).then(loadCap).catch(e=>setErr(String(e)))}
            className={`flex-1 px-2 py-1.5 rounded-md border text-[12px] ${ttsProvider === provider ? "border-[var(--color-accent)]" : "border-[var(--color-border)]"}`}>{t(`google.provider_${provider}`)}</button>)}
        </div>
        {ttsProvider !== "local" ? (
          <div className={`${orRowCls} space-y-2`}>
            {ttsProvider === "google" ? <GoogleTts model={selv("google_tts_model")} mode={selv("google_tts_mode")} onChange={(key,value)=>{ api.setSelection(key,value).then(loadCap).catch(e=>setErr(String(e))); }} /> : orModelSelect("tts", "or_tts_model", t("providers.pickTtsModel"))}
            {ttsRu === false && <div className="text-[11px] text-[var(--color-warn)]">{t("cloud.ttsNoRussian")}</div>}
            <div className="@container">
              <SettingSwitch icon={Users} label={t("cloud.autocast")} hint={t("cloud.autocastHint")} on={autocast}
                onToggle={() => api.setSelection("or_tts_autocast", autocast ? "0" : "1").catch(setupErr)} />
              <span className="text-[9px] px-1.5 py-0.5 rounded bg-[var(--color-accent)]/20 text-[var(--color-accent)] uppercase tracking-wider">{t("cloud.beta")}</span>
            </div>
            {!autocast && (
              <select value={selv("or_tts_voice")} onChange={(e) => setSel("or_tts_voice", e.target.value)} className={orSelectCls}>
                <option value="">{t("cloud.oneVoice")}</option>
                {orVoices.map((v) => <option key={v.name} value={v.name}>{v.gender === "male" ? "♂" : v.gender === "female" ? "♀" : "•"} {v.name}{v.age === "teen" ? ` · ${t("voice.ageTeen")}` : v.age === "child" ? ` · ${t("voice.ageChild")}` : ""}</option>)}
              </select>
            )}
          </div>
        ) : (
          <>
            {backendTabs("tts_backend")}
            {status !== initialStatus && (hasMat || (!statusErr && voxInstalled)) && <VoiceRequirements />}
            {variantPicker("Higgs Audio v3", ["higgs", "higgs-q6_k", "higgs-q4_k_m"])}
            <HiggsModel capabilities={cap} loadError={capError} onReload={loadCap}
              onConfirmed={(selection) => {
                // SELECTION_CHANGED already started the authoritative read; don't invalidate it here.
                setCap((current) => current && {
                  ...current,
                  selection: {
                    ...current.selection,
                    higgs_model: selection.higgs_model,
                    higgs_model_error: selection.higgs_model_error,
                  },
                });
              }} />
            {rowOf("drama3")}
            {get("drama3") && <>
              <p className="text-[11px] text-[var(--color-muted)] px-1">{t("settings.dramaNote")}</p>
              <div className="flex items-center gap-2 px-1">
                <label htmlFor="drama-vram" className="text-[12px] flex-1">{t("settings.dramaVram")} <Hint text={t("settings.dramaVramHint")} /></label>
                <select id="drama-vram" value={dramaVram} onChange={(e) => {
                  const v = e.target.value;
                  setDramaVram(v);
                  dramaSaves.current = dramaSaves.current.then(() => api.setSelection("drama_vram_gb", v)).catch((er) => { setErr(er instanceof Error ? er.message : String(er)); loadCap(); });
                }}
                  className="bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none">
                  <option value="0">{t("settings.auto")}</option>
                  {[5, 6, 8, 10, 12, 16, 20, 24].map(gb => <option key={gb} value={String(gb)}>{gb} {t("units.gb")}</option>)}
                </select>
              </div>
            </>}
            {rowOf("supertonic3")}
            <SetupRequirements key={"supertonic:" + requirementVersion} {...requirementsProps} />
            {rowOf("audio8")}
            {status !== initialStatus && hasMat && <MatTts status={status} setup={setup}
              disabled={requirementsDisabled || !!capError || !cap || !!asking} queuePanel={queuePanel} />}
            {statusErr !== null && get("voxcpm2") ? (
              <div role="alert" className="px-1 text-[11px] text-[var(--color-bad)]">
                {get("voxcpm2")?.name} · {t("setup.catalogError")}{" "}
                <button type="button" className="text-[var(--color-accent-2)] underline"
                  onClick={() => refreshStatus().catch(setupErr)}>{t("url.retry")}</button>
              </div>
            ) : status !== initialStatus && rowOf("voxcpm2")}
            {variantPicker("Qwen3-TTS 1.7B", qwenIds)}
            <SetupRequirements key={quant + requirementVersion} {...requirementsProps} quant={quant}
              activate={cap && !capError && get(qwenPick) && activeQuant !== quant ? () => activateQwen(qwenPick) : undefined} />
            {rowOf("qwen3-tts-ru-stress")}
            {rowOf(quant === "Q8_0" ? "qwen3-tts-design-q8_0" : "qwen3-tts-design")}
          </>
        )}
      </>)}
      {tab === "tts" && fish && <div className="mb-3 space-y-1.5">
        {rowOf("fish-audio")}
        <FishBatchTool installed={fish.installed} cudaBuild={status.gpu.cudaBuild} capabilities={cap} loadError={capError} />
      </div>}
      {tab === "text" && group(t("settings.roleText"), <>
        {status.components.some(c => c.id.startsWith("ruaccent2-")) && <RuAccentV2 selection={cap?.selection} components={status.components}
          download={dl} canDownload={id => !waiting(id) && get(id)?.delivery === "download"}
          disabled={requirementsDisabled || !cap || !!capError || !!asking} reload={loadCap} />}
        {rowOf("ruaccent")}{rowOf("ruaccent-omograph-big")}
        {rowOf("ruaccent2-small")}{rowOf("ruaccent2-stress-small")}{rowOf("ruaccent2-patch")}
        {rowOf("ruaccent2-dictionary")}{rowOf("ruaccent2-medium")}{rowOf("ruaccent2-large")}{rowOf("ruaccent2-stress-big")}
      </>)}
      {tab === "text" && window.__SPEECH_DICTIONARIES__ && <IpaDictionaryDownload focus={focusId} />}
      {tab === "asr" && group(t("settings.roleAsr"), <>
        {/* Модель ASR — одна кнопка на модель: Parakeet-TDT и Nemotron 3.5 на audio.cpp, CrisperWhisper в audiocpp_server, OpenRouter (облако). */}
        <div className="flex flex-wrap gap-1 mb-1.5">
          {[
            { id: "parakeet", label: "Parakeet-TDT", cloud: false },
            { id: "nemotron", label: "Nemotron 3.5", cloud: false },
            { id: "gigaam", label: "GigaAM", cloud: false },
            { id: "whisper", label: "CrisperWhisper", cloud: false },
            ...(cap?.asr_engines?.includes("tinyasr") ? [{ id: "tinyasr", label: t("tinyAsrLanguages.engine"), cloud: false }] : []),
            { id: "openrouter", label: "OpenRouter", cloud: true },
          ].map((e) => {
            const asrCloud = selv("or_asr_on") === "1";
            const active = e.cloud ? asrCloud : (!asrCloud && asrEngine === e.id);
            const dis = e.cloud && !hasOrKey;
            return (
              <button key={e.id} type="button" title={dis ? t("cloud.needKey") : ""}
                aria-pressed={active} disabled={savingAsr || !cap || !!capError}
                onClick={() => { void chooseAsr(e.id, e.cloud); }}
                className={`min-w-0 flex-1 basis-28 px-2 py-1.5 rounded-md text-[12px] font-medium border transition-colors ${active ? "border-[var(--color-accent)] bg-[color-mix(in_oklab,var(--color-accent)_14%,transparent)] text-[var(--color-text)]" : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"} ${dis ? "opacity-50" : ""}`}>
                {e.label}
              </button>
            );
          })}
        </div>
        {selv("or_asr_on") !== "1" && backendTabs("asr_backend")}
        {selv("or_asr_on") === "1" ? (
          <div className={`${orRowCls} space-y-2`}>
            {orModelSelect("asr", "or_asr", t("providers.pickAsrModel"))}
            <div className="text-[11px] text-[var(--color-muted)]">{t("providers.asrCloudHint")}</div>
          </div>
        ) : asrEngine === "parakeet" ? (
          <>
            {variantPicker("Parakeet-TDT 0.6B v3", ["parakeet", "parakeet-ultra"], ASR_VARIANT_I18N)}
          </>
        ) : asrEngine === "nemotron" ? (
          <>
            {rowOf("asr-gguf-nemotron")}
          </>
        ) : asrEngine === "gigaam" ? (
          <>
            {variantPicker("GigaAM", ["asr-gguf-gigaam-v4", "asr-gguf-gigaam-multilingual"], GIGAAM_VARIANT_I18N)}
          </>
        ) : asrEngine === "whisper" ? rowOf("crisperwhisper-turbo") : asrEngine === "tinyasr" ? (
          <p className="text-[11px] text-[var(--color-muted)]">{t("tinyAsrLanguages.installHint")}</p>
        ) : (
          <p role="alert" className="text-xs text-warn">{t("speech.engineUnavailable")} · {asrEngine}</p>
        )}
        {rowOf("silero-vad")}
        {rowOf("langid")}
      </>)}
      {tab === "asr" && <details key={tinyLanguage} open={focusId.startsWith("tinyasr") || asrEngine === "tinyasr"}>
        <summary className="cursor-pointer text-xs">{t("tinyAsrLanguages.title")}</summary>
        <TinyAsrLanguages initialLanguage={tinyLanguage} {...updateProps}
          preferredPack={slot(cap?.selection, "tinyasr_pack") ?? "auto"}
          dictationLanguage={slot(cap?.selection, "tinyasr_dictation_lang") ?? "auto"} />
      </details>}
      {tab === "mt" && group(t("settings.roleMt"), <>
        {/* Перевод и vision — каждый своим провайдером: своя Gemma, локальный сервер или OpenRouter. */}
        <LlmProviders selection={cap?.selection} hasOrKey={hasOrKey} onChanged={loadCap} />
        {needsGemma && (
          <>
            {variantPicker("Gemma-4 12B QAT + vision", ["gemma", "gemma-q5_0", "gemma-q6_k", "gemma-q8_0"])}
            {rowOf("llama")}
            {status.llamaNote && <p className="text-[11px] text-[var(--color-muted)] px-1">{status.llamaNote}</p>}
          </>
        )}
      </>)}
      {tab === "sep" && group(t("settings.roleSep"), <>
        {/* На чём считать сепарацию — свои табы (GPU CUDA-сборка / CPU-сборка BSRoformer). */}
        {backendTabs("sep_backend")}
        {variantPicker("Mel-Band Roformer voc_fv6", ["roformer", "roformer-q5", "roformer-q4"])}
        {rowOf(selv("sep_backend") === "cpu" ? "bsroformer-engine-cpu" : selv("sep_backend") === "vulkan" ? "bsroformer-engine-vulkan" : get("bsroformer-engine-cuda12") ? "bsroformer-engine-cuda12" : "bsroformer-engine")}
        {rowOf("dpdfnet")}
      </>)}
      {tab === "diar" && group(t("settings.roleDiar"), <>
        {/* На чём считать диаризацию — свои табы (Nemotron 3 Diarization на сервере audio.cpp). */}
        {backendTabs("diar_backend")}
        {rowOf("sortformer")}
      </>)}
      {/* Производительность / экономия RAM — ВИДИМЫЕ контролы (не авто-магия): против OOM на слабой памяти. */}
      {(tab === "tts" || tab === "mt") && <details className="mb-3 text-xs">
        <summary className="cursor-pointer">{t("settings.perfTitle")}</summary>
        {[
          { key: "llama_ubatch", label: t("settings.llamaUbatch"), hint: t("settings.llamaUbatchHint"), opts: cap?.llama_ubatches ?? ["0", "512", "256", "128"], def: "0", fmt: (v: string) => (v === "0" ? t("settings.auto") : v) },
          { key: "higgs_ref_secs", label: t("settings.higgsRef"), hint: t("settings.higgsRefHint"), opts: cap?.higgs_ref_secs_opts ?? ["12", "8", "6", "4"], def: "12", fmt: (v: string) => `${v}${t("settings.sec")}` },
        ].filter(row => row.key === (tab === "tts" ? "higgs_ref_secs" : "llama_ubatch")).map((row) => {
          const cur = slot(cap?.selection, row.key) ?? row.def;
          return (
            <div key={row.key} className="px-2.5 py-2 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)]">
              <div className="flex items-center gap-2.5">
                <span className="w-1.5 h-1.5 rounded-full shrink-0 bg-[var(--color-muted)]" />
                <div className="min-w-0 flex-1">
                  <div className="text-[12px] font-medium truncate">{row.label} <Hint text={row.hint} /></div>
                </div>
                <select value={cur} onChange={(e) => { api.setSelection(row.key, e.target.value).then(loadCap).catch((er) => setErr(er instanceof Error ? er.message : String(er))); }}
                  className="shrink-0 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[11px] mono focus:border-[var(--color-accent)] focus:outline-none">
                  {row.opts.map((o) => <option key={o} value={o}>{row.fmt(o)}</option>)}
                </select>
              </div>
            </div>
          );
        })}
      </details>}
      </div>)}
      {showTraining && status !== initialStatus && !statusErr && (
        <div ref={modelPanel}>
          <VoxTrainingComponents revision={profileRevision} setup={status} visible={visible}
            row={rowView} focus={focusId} refresh={() => { refreshStatus().catch(setupErr); }} />
        </div>
      )}
    </div>
    </>
  );
}
