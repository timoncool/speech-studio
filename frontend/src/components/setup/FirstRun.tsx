import { FamilyList, ModelCatalogue } from "./ModelCatalogue";
import { inventoryPlan, rememberPlan, type Upgrade } from "../../lib/upgrade";
import { setupCatalogue, catalogueLanguages } from "../../lib/setupCatalogue";
import { validCandidate, packagesFor, submitPackage } from "../../lib/componentUpdates";
import packLanguages from "../../lib/tinyAsrPackLanguages.json";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { motion } from "motion/react";
import { useEscapeLayer } from "../../lib/escape";
import { ArrowDownWideNarrow, ChevronDown, Search, Check, Download, ExternalLink, FolderDown, Loader2, X } from "lucide-react";
import { api, postCoded, SetupError, type DownloadJob, type SetupComponent, type SetupStatus } from "../../lib/api";
import { useStore } from "../../store";
import { playSfx } from "../../lib/sfx";
import { useSetupStatus, type SetupCatalogue } from "../../lib/useSetupStatus";
import { useDownloadErrorText } from "../../lib/setupText";
import { fmtBytes } from "../../lib/format";
import { HubPrivacyChoices } from "../settings/PrivacySection";
import GpuNotice from "../GpuNotice";
import DownloadQueuePanel from "./DownloadQueuePanel";
import { queueItems, queueSupported } from "../../lib/setupQueue";
import ModelsFolder from "../ModelsFolder";
import Hint from "../Hint";
import ProxySection from "../ProxySection";
import CloudKeyTabs from "../cloud/CloudKeyTabs";
import HubTelemetryPreview from "../HubTelemetryPreview";
import PresetsSection from "./PresetsSection";
import { ASR_VARIANT_I18N, audioBuild, audioSetup, retiredEngine } from "../../lib/modelVariants";
import { takenFromLabel } from "../../lib/programs";

function InventoryCheck() {
  const { t } = useTranslation();
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    const start = Date.now();
    const timer = window.setInterval(() => setSeconds(Math.floor((Date.now() - start) / 1000)), 1000);
    return () => window.clearInterval(timer);
  }, []);
  return (
    <div className="flex flex-1 items-center justify-center p-6">
      <div className="flex w-full max-w-md items-start gap-4 rounded-2xl border border-[var(--color-border)] bg-[var(--color-surface)] p-6 shadow-sm">
        <Loader2 aria-hidden="true" size={24} className="mt-0.5 shrink-0 text-[var(--color-accent)] motion-safe:animate-spin" />
        <div className="min-w-0 flex-1" role="status">
          <h1 className="text-lg font-semibold leading-6">{t("setup.checkingInventory")}</h1>
          <p className="mt-1.5 text-sm leading-5 text-[var(--color-muted)]">{t("setup.inventoryNext")}</p>
        </div>
        <span role="timer" aria-live="off" className="mt-1 text-xs tabular-nums text-[var(--color-muted)]">
          {Math.floor(seconds / 60)}:{String(seconds % 60).padStart(2, "0")}
        </span>
      </div>
    </div>
  );
}


// Семейства квантов: разные варианты ОДНОЙ модели (выбор одного, «ИЛИ»). Явная карта по id — надёжнее
// префикса (higgs — квант TTS, higgs-engine — движок, это РАЗНЫЕ вещи). Остальные компоненты — одиночные.
const QUANT_GROUP: Record<string, string> = {
  "ruaccent2-large":"ruaccent2", "ruaccent2-small":"ruaccent2", "ruaccent2-medium":"ruaccent2",
  higgs: "higgs", "higgs-q6_k": "higgs", "higgs-q4_k_m": "higgs",
  gemma: "gemma", "gemma-q5_0": "gemma", "gemma-q6_k": "gemma", "gemma-q8_0": "gemma",
  parakeet: "parakeet", "parakeet-ultra": "parakeet",
  roformer: "roformer", "roformer-q5": "roformer", "roformer-q4": "roformer",
  "qwen3-tts": "qwen3", "qwen3-tts-q8_0": "qwen3",
  "qwen3-tts-design": "qwen3design", "qwen3-tts-design-q8_0": "qwen3design",
};

// Engines, runtimes and helper models: the studio takes them for the models chosen and for this computer's card, so they
// are not a choice on this screen.
const SERVICE_IDS = new Set([
  "higgs-engine", "qwen3-tts-engine",
  "ruaccent2-patch", "ruaccent2-stress-small", "ruaccent2-stress-big",
  "langid", "silero-vad", "bsroformer-engine", "bsroformer-engine-cpu", "llama", "onnxruntime", "onnxruntime-gpu",
  "ffmpeg", "cuda-runtime", "cuda12-runtime", "cudnn", "vcruntime",
]);
// the other builds of the audio.cpp server and of Qwen3-TTS, fetched when a stage is set to their device
const isService = (id: string) => SERVICE_IDS.has(id) || /^(bsroformer-engine-(vulkan|cuda12)|qwen3-tts-cuda)$/.test(id) || /^(audiocpp|qwen3-tts)-(cuda13|cuda12|vulkan|cpu)$/.test(id);

/** The service parts a chosen model runs on; of two builds of one engine, the one the server asks for on this computer. */
function needs(id: string, s: SetupStatus): string[] {
  const build = (gpu: string, cpu: string) => {
    const req = (x: string) => s.components.find((c) => c.id === x)?.requirement ?? "optional";
    if (req(gpu) !== "optional") return gpu;
    if (req(cpu) !== "optional") return cpu;
    return s.gpu?.cuda13Ok ? gpu : cpu;
  };
  if (/^ruaccent2-(large|small|medium)$/.test(id)) return ["ruaccent2-patch",id==="ruaccent2-large"?"ruaccent2-stress-big":"ruaccent2-stress-small","onnxruntime"];
  if (id.startsWith("higgs")) return ["higgs-engine"];
  if (id.startsWith("qwen3-tts")) return ["qwen3-tts-engine"];
  if (id.startsWith("parakeet") || id === "asr-gguf-nemotron" || id.startsWith("asr-gguf-gigaam") || id === "crisperwhisper-turbo") {
    const builds = s.components.filter(c => audioBuild(c.id) && c.requirement !== "optional");
    const helpers = id === "crisperwhisper-turbo" ? ["langid"] : ["langid", "silero-vad"];
    return [...builds.map(c => c.id), ...helpers];
  }
  if (id.startsWith("roformer")) return [build("bsroformer-engine", "bsroformer-engine-cpu")];
  if (id.startsWith("gemma")) return ["llama"];
  return [];
}

// ── «Первый запуск»: панель автозакачки компонентов (модели/движки/системные библиотеки) ──
// По умолчанию отмечено всё недостающее скачиваемое, кроме опциональных квантов (их качают вручную).
const preselect = (s: SetupStatus) =>
  new Set(s.components.filter((c) => c.delivery === "download" && !c.installed && c.fitsVram !== false && c.requirement !== "optional" && !(c.requirement==="recommended" && /^(bsroformer-engine|llama$|qwen3-tts-engine$)/.test(c.id))).map((c) => c.id));

function owedNames(s: SetupStatus): string {
  return s.components.filter((c) => !retiredEngine(c.id) && c.requirement === "required" && !c.installed && c.delivery !== "external").map((c) => c.name).join(", ");
}

function SetupDisclosure({id,label,open,onToggle}:{id:string;label:string;open:boolean;onToggle:()=>void}) {
  return <button type="button" aria-expanded={open} aria-controls={id} onClick={onToggle}
    className="mt-3 flex min-h-10 w-full items-center gap-2 rounded-lg border border-border bg-surface px-3 py-2 text-left text-sm font-medium hover:border-accent focus-visible:outline-accent">
    <ChevronDown size={16} aria-hidden className={"shrink-0 text-accent motion-safe:transition-transform"+(open?" rotate-180":"")}/>
    {label}
  </button>;
}

export default function FirstRun({plan,onFinished,embedded=false}: {plan?: Upgrade; onFinished?:()=>void;embedded?:boolean} = {}) {
  const [extras,setExtras] = useState<string[]>([]);
  const [cleared,setCleared] = useState(false);
  const [keepOld,setKeepOld]=useState(false);
  const sendingPackages=useRef(false);
  const batchPackages=useRef<import("../../lib/componentUpdates").Release[]>([]);
  const batch = useRef<string[] | null>(null);
  const [finishing,setFinishing]=useState(false);
  const [refreshedPlan,setRefreshedPlan]=useState<Upgrade>();
  plan=refreshedPlan ?? plan;
  const retired = cleared ? [] : plan?.retired ?? [];
  function enter() {
    if(embedded) return;
    rememberPlan(plan);
    if (onFinished) onFinished(); else setStage("ready");
  }
  async function finishUpgrade() {
    if (finishing) return;
    batch.current=null;
    setFinishing(true);
    try {
      if (retired.length && !keepOld) await api.retireVerified(retired.map(r=>r.path));
      setCleared(true);
      enter();
    } catch { setErr(t("upgrade.cleanupFailed")); }
    finally {setFinishing(false);}
  }
  const { t, i18n } = useTranslation();
  const [telemetryPreview, setTelemetryPreview] = useState(false);
  const errText = useDownloadErrorText();
  const setStage = useStore((s) => s.setStage);
  // Выбор пользователя; null — ещё не трогал, берём преселект из текущего статуса (опрос его не сбрасывает).
  const [picked, setPicked] = useState<Set<string> | null>(null);
  const [err, setErr] = useState<string | null>(null);
  // Закачка идёт фоном на сервере: прогресс — опросом статуса, переживает перезагрузку окна и приложения.
  const onSettled = (job: DownloadJob, s: SetupStatus) => {
    if (job.status !== "completed" && job.ids.some(id=>batch.current?.includes(id))) batch.current=null;
    if (job.status === "completed" && (plan?.show || batch.current || starting.current && sendingPackages.current)) return;
    if (job.status === "completed") useStore.getState().pushActivity(s.ready ? t("setup.ready") : t("setup.owed", { list: owedNames(s) }), "done");
    if (job.status === "completed" && s.ready && !queueItems(s).some(item => item.status === "downloading" || item.status === "queued")) { enter(); playSfx("success"); }
    else if (job.status === "failed") useStore.getState().pushActivity(`${errText(job.errorCode)} · ${job.error ?? ""}`, "error");
  };
  const { catalogue, catalogueErr, catalogueBusy, runCatalogue, settlePackage, status: inventory, error: statusErr, refresh, adopt, downloading: busy } = useSetupStatus(onSettled, undefined, !!plan?.show);
  const [retrying, setRetrying] = useState(false);
  const [unconfirmedDownload, setUnconfirmedDownload] = useState(false);
  async function retryInventory() {
    if (retrying) return;
    setRetrying(true);
    try { await refresh(); setUnconfirmedDownload(false); }
    catch { /* useSetupStatus keeps the latest error visible. */ }
    finally { setRetrying(false); }
  }
  const audio = inventory && audioSetup(inventory, t, statusErr);
  const status = audio ? audio.status : null;
  const [devices,setDevices]=useState<Record<string,string>>({});
  const [networkOpen,setNetworkOpen]=useState<boolean | null>(null);
  const [manualOpen, setManualOpen] = useState<boolean | null>(null);
  const [typesOpen, setTypesOpen] = useState(false);
  const [category, changeCategory] = useState("all");
  const [spokenFilter,setSpokenFilter]=useState("");
  const [series, setSeries] = useState("");
  const setCategory=(key:string)=>{changeCategory(key);setSeries("");};
  const [newest,setNewest]=useState(false);
  const [scope,setScope]=useState<"featured"|"all"|"set"|"installed">("featured");
  const onlyPicked=scope==="set" || scope==="installed";
  const [query, setQuery] = useState("");
  const hasChanges = !embedded && (!!status?.updates?.length || !!plan?.show);
  const [wasUpdating, setWasUpdating] = useState(false);
  if (hasChanges && !wasUpdating) setWasUpdating(true);
  const updating = hasChanges || (wasUpdating && (status?.ready || busy));
  const checked = useRef(false);
  useEffect(()=>{
    if (embedded || !catalogue?.digest || !status || onFinished || busy || checked.current) return;
    let active=true;
    const timer=setTimeout(()=>{
      checked.current=true;
      void postCoded<SetupCatalogue>("/setup/catalogue/check",{offline:false}).then(result=>{
        const next=result.candidate;
        if (active && next && validCandidate(next) && next.revision>result.revision && !starting.current) {
          return runCatalogue("accept",{revision:next.revision,digest:next.digest}).then(async()=>{
            const state=await api.setupReadiness(true);
            if (state.revision===next.revision) setRefreshedPlan(inventoryPlan(state));
          });
        }
      }).catch(()=>{ /* Keep the installed catalogue available offline. */ });
    },0);
    return ()=>{active=false;clearTimeout(timer)};
  },[catalogue?.digest,!!status,onFinished,busy,runCatalogue]);
  const mandatory = status?.components.filter(c=>c.delivery==="download" && !c.installed && c.requirement==="required") ?? [];
  const sel = updating ? new Set([...mandatory.map(c=>c.id), ...extras, ...(status?.updates?.map(u=>u.id) ?? [])]) : picked ?? (status && !embedded ? preselect(status) : new Set<string>());
  const setSel = (f: (prev: Set<string>) => Set<string>) => setPicked(f(sel));
  const active = status?.active ?? null;
  const starting = useRef(false);
  const [pending, setPending] = useState(false);
  const blocked = finishing || !!statusErr || pending || (busy && !queueSupported(status));
  const live = queueItems(status).filter(job => job.status === "queued" || job.status === "downloading");
  const waiting = (id: string) => live.some(job => !job.requirement && job.ids.includes(id));
  const addLabel = live.length ? t("queue84.add") : t("setup.downloadOne");
  const partPct = (id: string): number | null => {
    if (!busy || !active) return null;
    const p = active.parts.find((x) => x.id === id);
    return p && p.total > 0 ? (p.done / p.total) * 100 : active.ids.includes(id) ? 0 : null;
  };

  async function syncStatus() {
    try {
      await refresh();
      setUnconfirmedDownload(false);
    } catch (error) {
      // useSetupStatus surfaces current failures as statusErr, not download errors.
      console.warn(error);
    }
  }

  function resetSelection(id: string) {
    setDevices({}); setManualOpen(id === "custom"); setTypesOpen(false);
    setCategory("all");setSpokenFilter(""); setScope(id === "custom" ? "all" : "featured"); setQuery("");
    setPicked(null);
    void syncStatus();
  }

  async function download(ids: string[], wholePlan=false) {
    if (ids.some(retiredEngine)) return setErr(t("audioMigration.retired"));
    if (!ids.length || starting.current || blocked || ids.some(waiting)) return;
    starting.current = true;
    setPending(true);
    setErr(null);
    try {
      const local=ids.filter(id=>!releases.has(id));
      const chosen=ids.flatMap(id=>releases.get(id) ?? []);
      sendingPackages.current=!!chosen.length;
      if (chosen.length && (!inventory || catalogueBusy || catalogueErr)) throw Error(t("upgrade.failed"));
      if (local.length) await api.setupDownload(local);
      for (const row of chosen) {
        const action=row.actions.includes("repair")?"repair":row.actions.includes("update")?"update":row.actions.includes("select")?"select":"install";
        const result=await submitPackage({row,action,local:false},false,()=>true);
        if(result && inventory) await settlePackage(inventory,result);
      }
      if (updating && plan && wholePlan) {
        batch.current=local;
        batchPackages.current=chosen;
      }
      setUnconfirmedDownload(true);
    } catch (e) {
      const msg = e instanceof SetupError ? `${errText(e.code)} · ${e.detail}` : String(e);
      setErr(msg); useStore.getState().pushActivity(msg, "error");
    } finally {
      await syncStatus();
      sendingPackages.current=false;
      starting.current = false;
      setPending(false);
    }
  }

  const names = new Intl.DisplayNames(i18n.language, { type: "language" });
  const groups = status && packagesFor(status, catalogue?.digest);
  const languages = Object.entries(packLanguages).flatMap(([unit, codes]) => {
    const rows = groups?.get(unit)?.filter(r => r.kind === "model" && r.family === "audio"
      && r.backend === "any" && r.variant === "q4_0" && !r.dependencies.length);
    const row = rows?.find(r => r.selectedReleaseId === r.releaseId)
      ?? rows?.find(r => r.installedReleaseId === r.releaseId) ?? rows?.find(r => r.actions.includes("install") || r.actions.includes("repair"));
    if (!row) return [];
    const label = catalogueLanguages(codes.filter(code => !code.includes("-")),i18n.language).join(" · ");
    return [{ row, label, codes }];
  }).sort((a,b) => Number(b.codes.includes(i18n.language.split("-")[0]))-Number(a.codes.includes(i18n.language.split("-")[0])) || a.label.localeCompare(b.label, i18n.language));
  const {dates,languages:spoken,sources,variants,engines,descriptions,components:allComponents,releases,category:kind,family}=setupCatalogue(status,groups,i18n.language,catalogue?.revision);
  const packs=languages.map(({row,label,codes})=>{
    const id=JSON.stringify([row.unitId,row.releaseId,row.variant]);
    releases.set(id,row);
    const installed=row.installedReleaseId===row.releaseId && !row.damaged;
    const component:SetupComponent={id,name:label,installed,size:row.downloadBytes,spaceNeeded:row.downloadBytes,
      bytesOnDisk:0,delivery:"download",requirement:"optional",purpose:"",missing:[]};
    return {row,label,codes,id,installed,component};
  });
  const pendingPacks=packs.filter(p=>sel.has(p.id)&&!p.installed);
  const remoteModels=allComponents.filter(c=>{
    const row=releases.get(c.id);
    return row && !row.held && (row.actions.includes("update") || plan?.added.has("pkg:"+row.unitId) && !c.installed);
  });
  const offers=remoteModels.map(c=>releases.get(c.id)!);
  const unitOf=(id:string)=>releases.get(id)?.unitId ?? id;
  const engineOf=(id:string)=>{
    const unit=unitOf(id);
    if(unit==="drama3") return "drama-rs";
    if(unit.startsWith("gemma")) return "llama.cpp";
    if(unit.startsWith("roformer")) return t("startPlan.separator");
    if(unit.startsWith("qwen3-tts")) return "Qwen3-TTS";
    if(unit==="voxcpm2-training-q8") return "voxr";
    if(/^(higgs|mat-tts|audio8|supertonic3|voxcpm2|fish-audio|haru|index_tts|cohere|asr-|nemotron|crisperwhisper|parakeet|tcpp_sava|sortformer|smart-turn|wespeaker|dpdfnet)/.test(unit)) return "audio.cpp";
    return engines.get(unit)??"";
  };
  function linked(id:string) {
    if(!status || releases.get(id)?.kind==="engine") return [];
    const ids=needs(unitOf(id),status);
    if(engineOf(id)==="audio.cpp" && !ids.some(x=>audioBuild(x)||x==="higgs-engine")) ids.push("higgs-engine");
    if(/^weights-auk_(base|flash)_/.test(id)) ids.push(id.endsWith("q8_0")?"weights-auk_qwen_q8_0":"weights-auk_qwen_bf16","weights-auk_vae_f32");
    if(unitOf(id)==="weights-drama_fp8") ids.push("drama3");
    return ids;
  }
  const toggle = (id: string) => setSel((prev) => { const n = new Set(prev); if (n.has(id)) n.delete(id); else n.add(id); return n; });
  // what Download fetches: the models chosen, what they run on and the service parts this computer needs anyway
  function engineService(id:string) {
    const row=releases.get(id);
    if(row?.kind!=="engine"||row.actions.includes("update")||row.actions.includes("repair")) return;
    const unit=row.unitId;
    if(unit.startsWith("ggml-llama-")) return "llama";
    if(unit.startsWith("qwen3-tts-")) return "qwen3-tts-engine";
    if(unit.startsWith("bsroformer-engine")) return unit;
    if(unit.startsWith("timoncool-audiocpp-")) {
      const build="audiocpp-"+row.backend;
      return status?.components.some(c=>c.id===build && c.size===row.downloadBytes) ? build : "higgs-engine";
    }
  }
  // A runtime bundle can contain more than the standalone build (e.g. Qwen's codec).
  function pairedService(id:string) {
    const base=engineService(id);
    if(!base) return;
    return status?.components.find(c=>c.id===base && c.size===releases.get(id)?.downloadBytes);
  }
  const componentsFor = (sel: Set<string>) => {
    const fetchIds = new Set<string>(sel);
    if (status) for (const id of sel) {
      if (!waiting(id)) linked(id).forEach((x) => fetchIds.add(x));
    }
    for(const id of sel){
      const service=pairedService(id);
      if(service && fetchIds.has(service.id)) fetchIds.delete(id);
    }
    return status ? [...allComponents,...packs.map(p=>p.component)].filter((c) => fetchIds.has(c.id) && c.delivery === "download" && !c.installed && !waiting(c.id)) : [];
  };
  const selectedComps = componentsFor(sel);
  useEffect(()=>{
    const ids=batch.current;
    if (!ids || !status?.ready || pending || busy || live.length || statusErr || finishing) return;
    const confirmed=batchPackages.current.every(row=>groups?.get(row.unitId)?.some(r=>
        r.releaseId===row.releaseId && r.variant===row.variant && r.installedReleaseId===row.releaseId && !r.damaged));
      if (confirmed && ids.every(id=>status.components.some(c=>c.id===id && c.installed))) void finishUpgrade();
  },[status,pending,busy,live.length,statusErr,finishing]);
  const serviceComps = selectedComps.filter((c) => isService(c.id));
  const serviceIds = new Set(serviceComps.map(c=>c.id));
  const installedIds=new Set(embedded?allComponents.filter(c=>c.installed).map(c=>c.id):[]);
  const inSet = (id:string) => scope==="installed"?installedIds.has(id):sel.has(id) || serviceIds.has(engineService(id) ?? "");
  const totalSize = (items: SetupComponent[]) => items.some(c => !(c.size > 0))
    ? t("uxstart.unknown")
    : fmtBytes(items.reduce((a, c) => a + Math.max(0, c.size - c.bytesOnDisk), 0));
  const selectedSpace = selectedComps.reduce((a, c) => a + (c.spaceNeeded > 0 ? c.spaceNeeded : 0), 0);
  const deficit = status?.freeBytes != null ? Math.max(0, selectedSpace - status.freeBytes) : 0;

  const reqLabel = (r: string) => t(r === "required" ? "setup.required" : r === "recommended" ? "setup.recommended" : "setup.optional");
  const deliveryNote = (c: SetupComponent) =>
    c.delivery === "bundled" ? t("setup.reinstallHint") : c.delivery === "external" ? t("setup.external") : "";
  const GROUP_LABEL: Record<string, string> = {
    ruaccent2: "RUAccent 2", drama: "Fish Audio Drama 3", fishS2: "Fish Audio S2 Pro", cohere: "Cohere Transcribe 2.0",
    higgs: t("setup.grpHiggs"), gemma: t("setup.grpGemma"), parakeet: t("setup.grpParakeet"), roformer: t("setup.grpRoformer"),
    qwen3: t("setup.grpQwen"), qwen3design: t("setup.grpQwenDesign"),
  };
  const pickOne = (id: string | null, group: string) => setSel((prev) => {   // radio внутри семейства: выбрать этот квант, снять остальные того же семейства
    const n = new Set(prev);
    for(const c of allComponents) if(variantGroup(c)===group) n.delete(c.id);
    if (id) n.add(id);
    return n;
  });
  const comps = allComponents.filter((c) => !isService(c.id) && !/^weights-auk_(qwen|vae)_/.test(c.id) && !(c.delivery === "external" && c.installed));
  const variantGroup=(c:SetupComponent)=> {
    const unit=unitOf(c.id);
    if(releases.get(c.id)?.kind==="engine") return "build:"+family(c);
    const familyId=status?.inventory?.[unit]?.family;
    if(unit==="drama3" || familyId==="fish_drama3") return "drama";
    if(unit==="fish-audio" || familyId==="fish_audio") return "fishS2";
    if(familyId==="higgs_audio_tts") return "higgs";
    if(familyId==="cohere_asr2") return "cohere";
    if(familyId==="qwen3_tts") return unit.includes("voicedesign")?"qwen3design":unit.includes("customvoice")?"custom":"qwen3";
    if(variants.has(c.id)) return variants.get(c.id)!;
    if(unit.startsWith("qwen3-tts-customvoice")) return "custom";
    if(unit.startsWith("cohere-transcribe-2.0")) return "cohere";
    return QUANT_GROUP[unit];
  };
  const gseen = new Set<string>();
  type SetupRow = { kind: "one"; c: SetupComponent } | { kind: "group"; group: string; members: SetupComponent[] };
  const rows: SetupRow[] = comps.flatMap((c): SetupRow[] => {   // одиночные компоненты + по одной группе квантов (на первом её члене)
    const g = variantGroup(c);
    if (!g) return [{ kind: "one", c }];
    if (gseen.has(g)) return [];
    gseen.add(g);
    return [{ kind: "group", group: g, members: comps.filter((x) => variantGroup(x) === g) }];
  });

  const selectedModels = selectedComps.filter(c => !isService(c.id));
  const recommended = status ? preselect(status) : new Set<string>();
  const essential = new Set(status?.components.filter(c => recommended.has(c.id) && c.requirement === "required").map(c => c.id));
  const same = (ids: Set<string>) => ids.size === sel.size && [...ids].every(id => sel.has(id));
  const membersOf = (row: SetupRow) => row.kind === "one" ? [row.c] : row.members;
  const pack = packs.find(p=>p.codes.includes(i18n.language)) ?? packs.find(p=>p.installed) ?? packs[0];
  const [packOpen,openPacks]=useState(false);
  const packMenu=useRef<HTMLDivElement>(null);
  const trigger=useRef<HTMLButtonElement>(null);
  useEscapeLayer(()=>{openPacks(false);trigger.current?.focus()},packOpen,false);
  useEffect(()=>{
    if(!packOpen) return;
    const outside=(e:Event)=>{if(packMenu.current&&!packMenu.current.contains(e.target as Node)) openPacks(false)};
    document.addEventListener("pointerdown",outside);

    return ()=>{document.removeEventListener("pointerdown",outside);document.removeEventListener("focusin",outside)};
  },[packOpen]);
  const kinds = new Map([
    ["tts",t("startPlan.tts")],["asr",t("startPlan.asr")],["live",t("startPlan.live")],["text",t("startPlan.text")],
    ["diar",t("startPlan.diar")],["sep",t("startPlan.sep")],["mt",t("startPlan.assistant")],["engines",t("engineTable.engines")],["tools",t("startPlan.tools")],["generation",t("startPlan.generation")],
    ["analysis",t("startPlan.analysis")],["alignment",t("startPlan.alignment")],["music",t("startPlan.music")],["notes",t("startPlan.notes")],["video",t("startPlan.video")],["conversion",t("startPlan.conversion")],
  ]);
  const scenario = (types: string[], ...helpers: string[]) => {
    const ids = new Set(essential);
    for (const c of status?.components ?? []) {
      if (c.installed || c.delivery !== "download" || c.fitsVram === false) continue;
      if (helpers.includes(c.id) || (recommended.has(c.id) && types.includes(kind(c)))) ids.add(c.id);
    }
    return ids;
  };
  const plans = [
    ["recommended", recommended], ["book", scenario(["tts","text"])],
    ["essential", scenario([], "silero-vad")],
    ["interview", scenario([], "sortformer", "wespeaker", "silero-vad")],
    ["voice", scenario(["sep","tts"], "wespeaker")],
    ["live", scenario(["tts"], "silero-vad", "smart-turn")],
  ] as const;
  const selectedPlan = plans.find(([,ids])=>same(ids))?.[0];
  const showManual = manualOpen ?? !selectedPlan;
  const search = query.trim().toLocaleLowerCase();
  const englishNames=new Intl.DisplayNames("en",{type:"language"});
  const langLabel=(code:string,locale=names)=>{try{return locale.of(code)??code;}catch{return code;}};
  const matchesLanguage=(code:string)=>[code,langLabel(code),langLabel(code,englishNames)].some(v=>v.toLocaleLowerCase().includes(search));
  const picks=new Set(["higgs","supertonic3","qwen3-tts","drama3","parakeet","asr-gguf-gigaam-v4","sortformer","roformer","wespeaker","ruaccent2-dictionary","ruaccent2-large","gemma","smart-turn","voice-gate"]);
  function editorial(c:SetupComponent) {
    const unit=unitOf(c.id);
    const preference=status?.listing?.revision===catalogue?.revision?status?.listing?.items?.[unit]?.featured:undefined;
    const family=status?.inventory?.[unit]?.family;
    return preference ?? (picks.has(unit) || ["gigaedge_tts","libra_tts","zonos3"].includes(family ?? ""));
  }
  function featured(c:SetupComponent) {
    return scope!=="featured" || !status?.inventory || ["tools","engines"].includes(kind(c)) || c.requirement==="required" || editorial(c);
  }
  const matchesRow = (row:SetupRow)=>membersOf(row).some(c=>
    featured(c) && (!onlyPicked || inSet(c.id)) && (!search || spoken.get(c.id)?.some(matchesLanguage) || [c.name,c.purpose,description(c),engineOf(c.id),family(c),kinds.get(kind(c))].join(" ").toLocaleLowerCase().includes(search)));
  const packMatchBase = pack && (!onlyPicked || (scope==="installed"?packs.some(p=>p.installed):pendingPacks.length>0)) &&
    (!search || languages.some(p => (p.label+" "+p.row.unitId).toLocaleLowerCase().includes(search)));
  const baseCode=(code:string)=>code.toLowerCase().split("-")[0];
  const supports=(code:string)=>baseCode(code)===spokenFilter;
  const packMatches=packMatchBase && (!spokenFilter || languages.some(p=>p.codes.some(supports)));
  const showPack = packMatches && (category==="all" || category==="asr") && (!series || series==="TinyASR");
  function sections<T>(list:T[], first:(item:T)=>SetupComponent, includePack:boolean) {
    const sections=new Map<string,Map<string,T[]>>();
    for(const item of list) {
      const c=first(item), key=kind(c), group=family(c);
      if(!sections.has(key)) sections.set(key,new Map());
      const families=sections.get(key)!;
      if(!families.has(group)) families.set(group,[]);
      families.get(group)!.push(item);
    }
    if(includePack && !sections.has("asr")) sections.set("asr",new Map());
    const dateOf=(item:T)=>dates.get(first(item).id)?.value??"";
    const recent=(a:T,b:T)=>dateOf(b).localeCompare(dateOf(a));
    if(newest) for(const groups of sections.values()) for(const items of groups.values()) items.sort(recent);
    return [...kinds].filter(([key])=>sections.has(key)).map(([key,title])=>({
      key,title,groups:[...sections.get(key)!].sort(([a,left],[b,right])=>(newest?recent(left[0],right[0]):0)||a.localeCompare(b,i18n.language,{numeric:true}))
    }));
  }
  const badge = (level:string) => <span className={`text-[10px] px-1.5 py-0.5 rounded uppercase tracking-wide ${level === "required" ? "bg-[color-mix(in_oklab,var(--color-accent)_16%,transparent)] text-[var(--color-accent)]" : "bg-[var(--color-surface-2)] text-[var(--color-muted)]"}`}>{reqLabel(level)}</span>;
  const languagePicker = status && showPack && <div className="space-y-2 rounded-xl border border-border bg-surface px-3 py-2 text-sm">
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-semibold">{t("startPlan.pack")}</span>
              </div>
            <p className="text-xs leading-relaxed text-muted">{t("startPlan.packHint")}</p>
            <div className="flex flex-wrap items-center gap-2">
              <div ref={packMenu} className="contents">
                <button type="button" ref={trigger} aria-label={t("tinyAsrLanguages.title")} aria-expanded={packOpen}
                  onClick={()=>openPacks(!packOpen)} className="flex flex-1 basis-44 min-w-0 items-center gap-2 rounded-md border border-border bg-surface-2 px-3 py-2 text-left text-xs hover:border-accent">
                  <span className="min-w-0 grow truncate">{pendingPacks.length?pendingPacks.map(p=>p.label).join(", "):pack.label}</span>
                  <ChevronDown size={15} className="shrink-0"/>
                </button>
                {packOpen && <div className="order-last max-h-[min(16rem,38vh)] w-full overflow-y-auto overscroll-contain rounded-lg border border-border bg-surface p-1 shadow-lg" role="group" aria-label={t("tinyAsrLanguages.title")}>
                  {packs.map(p=><label key={p.id} className="flex cursor-pointer items-center gap-2 rounded-md px-2 py-2 text-xs hover:bg-surface-2">
                    <input type="checkbox" aria-label={p.label} checked={p.installed||sel.has(p.id)}
                      disabled={p.installed||p.row.busy||blocked||!p.row.actions.some(a=>a==="install"||a==="repair")}
                      onChange={()=>updating?toggleExtra(p.id):toggle(p.id)} className="size-4 shrink-0 accent-accent"/>
                    <span className="min-w-0 flex-1">{p.label}</span>
                    <span className="shrink-0 text-muted tabular-nums">{p.installed?t("setup.installed"):fmtBytes(p.row.downloadBytes)}</span>
                  </label>)}
                </div>}
              </div>
              {pendingPacks.length ? <button type="button" className="inline-flex items-center gap-1 rounded-md border border-border px-2 py-1.5 text-xs disabled:opacity-50"
                disabled={blocked||!!catalogueBusy||!!catalogueErr||pendingPacks.some(p=>p.row.busy)||(status.freeBytes!=null&&pendingPacks.reduce((a,p)=>a+p.row.downloadBytes,0)>status.freeBytes)}
                onClick={()=>download(pendingPacks.map(p=>p.id))}>
                <Download size={14}/>{addLabel} · {totalSize(pendingPacks.map(p=>p.component))}
              </button> : pack.installed && <span className="inline-flex min-h-8 items-center gap-1 text-xs"><Check size={14}/>{t("setup.installed")}</span>}
            </div>
          </div>;
  const updated = new Set(status?.updates?.map(u=>u.id));
  const added = mandatory.filter(c=>!updated.has(c.id));
  const newModels = comps.filter(c=>!releases.has(c.id) && !mandatory.some(m=>QUANT_GROUP[c.id] && QUANT_GROUP[m.id]===QUANT_GROUP[c.id]) && plan?.added.has(c.id) && c.delivery==="download" && c.requirement!=="required" && !c.installed && c.fitsVram!==false);
  function toggleExtra(id:string) {
    const component=allComponents.find(c=>c.id===id);
    const group=component && variantGroup(component);
    setExtras(prev=>prev.includes(id)?prev.filter(item=>item!==id):
      [...prev.filter(item=>!group || !allComponents.some(c=>c.id===item && variantGroup(c)===group)),id]);
  }
  const bundle=(c:SetupComponent)=>componentsFor(new Set([c.id]));
  function actionPlan(c:SetupComponent){
    const service=pairedService(c.id);
    const parts=service && serviceComps.some(p=>p.id===service.id)?[service]:bundle(c);
    const required=parts.reduce((sum,p)=>sum+p.spaceNeeded,0);
    const shortage=status?.freeBytes!=null?Math.max(0,required-status.freeBytes):0;
    return {parts,required,shortage};
  }
  function spaceDetails(c:SetupComponent) {
    const {parts,required,shortage}=actionPlan(c);
    if(!shortage || status?.freeBytes==null || c.installed || c.delivery!=="download") return null;
    return <details className="group/space mt-1 text-xs">
      <summary className="flex cursor-pointer list-none flex-wrap items-center gap-x-3 gap-y-1 py-1 tabular-nums">
        <span className="text-warn">{t("startPlan.missingSpace")} {fmtBytes(shortage)}</span>
        <span className="text-muted">{t("startPlan.need")} {fmtBytes(required)}</span>
        <span className="ml-auto inline-flex items-center gap-1 text-accent">{t("startPlan.spaceDetails")}<ChevronDown size={13} className="group-open/space:rotate-180"/></span>
      </summary>
      <div className="mt-1 rounded-lg border border-border bg-surface-2 px-3 py-2">
      <dl className="flex flex-wrap justify-between gap-x-4 gap-y-2">
        {[[t("setup.totalToDownload"),totalSize(parts)],[t("startPlan.installSpace"),fmtBytes(required)],
          [t("startPlan.availableSpace"),fmtBytes(status.freeBytes)],[t("startPlan.missingSpace"),fmtBytes(shortage)]].map(([label,value],i)=>
          <div key={label} className={i===3?"text-warn":""}><dt className={i===3?"":"text-muted"}>{label}</dt>
            <dd className="mt-0.5 font-semibold tabular-nums">{value}</dd></div>)}
      </dl>
      <div className="mt-2 flex items-center justify-between gap-3">
        <span className="text-muted leading-relaxed">{required>parts.reduce((n,p)=>n+p.size,0)?t("startPlan.staging"):t("uxcomponents.space",{size:fmtBytes(shortage)})}</span>
        <button type="button" className="shrink-0 text-accent underline" onClick={syncStatus}>{t("up08.retry")}</button>
      </div>
      </div>
    </details>;
  }
  function actionFor(c:SetupComponent,label=addLabel){
    const {parts,shortage}=actionPlan(c);
    return <button type="button" onClick={()=>download(parts.map(p=>p.id))}
      disabled={!parts.length || releases.get(c.id)?.busy || blocked || parts.some(p=>waiting(p.id)||p.fitsVram===false) || shortage>0}
      aria-label={label+": "+c.name}
      className="inline-flex shrink-0 items-center gap-1 rounded-md border border-border bg-surface-2 px-2 py-1.5 text-xs hover:border-accent disabled:opacity-40">
      <Download size={13}/>{label}</button>;
  }
  function modelDate(c:SetupComponent) {
    const date=dates.get(c.id);
    if(!date || releases.get(c.id)?.kind==="engine") return null;
    return <time dateTime={date.value} className="ml-auto text-right text-xs font-normal text-muted tabular-nums">
      {t(date.release?"startPlan.released":"startPlan.published")} {new Date(date.value).toLocaleDateString(i18n.language,{timeZone:"UTC",year:"numeric",month:"short",day:"numeric"})}
    </time>;
  }
  function sourceLink(c:SetupComponent) {
    const href=sources.get(c.id);
    if(!href) return null;
    const title=t("startPlan.sourceLink")+": "+href.split("/").slice(3,5).join("/")+" · "+c.name;
    return <a href={href} target="_blank" rel="noopener noreferrer" aria-label={title} title={title}
      className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted hover:text-accent hover:bg-surface-2 focus-visible:outline-accent">
      <ExternalLink size={14} aria-hidden/>
    </a>;
  }
  function languageLine(c:SetupComponent) {
    const labels=catalogueLanguages(spoken.get(c.id)??[],i18n.language,spokenFilter?supports:search?matchesLanguage:undefined);
    if(!labels.length) return null;
    return <div className="text-xs leading-5 text-accent break-words" aria-label={t("startPlan.languages")}>
      {labels.slice(0,5).join(" · ")}
      {labels.length>5 && <details className="inline"><summary className="inline cursor-pointer underline underline-offset-2"> +{labels.length-5}</summary> {labels.slice(5).join(" · ")}</details>}
    </div>;
  }
  function description(c:SetupComponent) {
    if(descriptions.has(c.id)) return descriptions.get(c.id);
    if(c.id==="drama3") return t("startPlan.drama");
    if(c.id==="fish-audio") return t("startPlan.fish");
    if(c.id==="weights-drama_fp8") return t("startPlan.original");
    if(c.id==="mat-tts-v3") return t("mat3.wav");
    if(c.id==="mat-tts-v3-campplus") return t("mat3.noCam");
    const entry=status?.inventory?.[c.id];
    if(entry) {
      const purpose=entry.family==="fish_drama3"?t("startPlan.drama"):entry.family==="fish_audio"?t("startPlan.fish"):
        entry.family==="cohere_asr2"?t("startPlan.cohere"):entry.description;
      return entry.family==="auk"?t("startPlan.auk"):purpose||kinds.get(kind(c));
    }
    return c.purpose;
  }
  function linkInfo(c:SetupComponent){
    const name=engineOf(c.id);
    if(!name || /^audio\.cpp\b/i.test(name) || releases.get(c.id)?.kind==="engine") return null;
    const parts=bundle(c).filter(item=>item.id!==c.id && !serviceComps.some(service=>service.id===item.id));
    return <div className="mt-1 text-xs text-muted">{t("startPlan.engineFor",{name})}{!!parts.length && " · +"+totalSize(parts)}</div>;
  }
  const gpuCard=status?.gpu?.cards?.find(g=>g.index===status?.gpu?.chosen)??status?.gpu?.cards?.[0];
  const gpuBytes=(gpuCard?.memoryMb??0)*1024**2;
  const hardwareFit=(c:SetupComponent)=>!!c.vram && c.vram>0 && c.vram<=gpuBytes && c.fitsVram!==false;
  function variantMark(c: SetupComponent, best: SetupComponent) {
    const included = sel.has(c.id);
    const recommended = best.id === c.id && c.fitsVram !== false;
    if (!included && !recommended) return null;
    return <span data-variant-mark={c.id} className="inline-flex items-center gap-1 rounded bg-accent/10 px-1.5 py-0.5 text-[11px] font-medium text-accent">
      {included && <Check size={12}/>}
      {recommended ? t(hardwareFit(c)?"startPlan.forGpu":"startPlan.defaultVariant") : t("startPlan.included")}
    </span>;
  }
  function modelSize(c:SetupComponent) {
    const files=c.id.startsWith("ruaccent2-") ? bundle(c).filter(item=>item.id.startsWith("ruaccent2-")) : [c];
    const size=c.delivery==="download" && !c.installed ? t("setup.totalToDownload")+": "+totalSize(files) : "";
    const memory=c.vram ? "VRAM: "+fmtBytes(c.vram) : "";
    return size || memory ? <span className="block text-xs tabular-nums text-muted">{[size,memory].filter(Boolean).join(" · ")}</span> : null;
  }
  function purposeLabel(key:string){
    return i18n.language.startsWith("ru") && ["tts","asr","diar","sep","generation","live"].includes(key)
      ? t(("startPlan.nav_"+key) as "startPlan.nav_tts") : kinds.get(key);
  }
  function modelTitle(c:SetupComponent,name:string) {
    const purpose=kind(c);
    return ["engines","tools"].includes(purpose)?name:[purposeLabel(purpose),name].filter(Boolean).join(" · ");
  }
  function cardHeading(c:SetupComponent,title:string,children?:React.ReactNode,picked=editorial(c)) {
    return <div data-model-heading="" className="col-start-2 col-end-[-1] flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-1">
      <span className="min-w-0 break-words text-[13px] font-semibold">{title} {children} {c.requirement==="required"?badge("required"):picked?badge("recommended"):null}</span>
      {modelDate(c)}
    </div>;
  }
  function accessNote(c:SetupComponent) {
    return status?.inventory?.[unitOf(c.id)]?.gated && <span className="block text-xs text-muted">{t("startPlan.gated")}</span>;
  }
  const modelCard = (c:SetupComponent,group?:string,best?:SetupComponent) => {
    const remote = releases.get(c.id);
    const label = remote?.actions.includes("update") ? t("up08.update") : remote?.actions.includes("select") ? t("up08.select") : addLabel;
    const pct = partPct(c.id);
    const canPick = c.delivery === "download" && !c.installed;
    return (
      <div key={c.id} data-setup-model="" className={group?"border-t border-border py-2":"rounded-xl border border-border bg-surface p-3"}>
        <div className={"grid grid-cols-[1rem_minmax(0,1fr)_auto] items-center gap-x-3"+(group?"":" [&>input]:row-span-2 [&>span:first-child]:row-span-2")}>
          {canPick ? (
            <input type={group?"radio":"checkbox"} name={group?"grp-"+group:undefined} checked={sel.has(c.id)} onChange={() => updating?toggleExtra(c.id):group?pickOne(c.id,group):toggle(c.id)} disabled={(updating && c.requirement==="required") || remote?.busy || blocked || waiting(c.id) || c.fitsVram === false} aria-label={c.name}
              className="m-0 size-4 self-center accent-[var(--color-accent)] shrink-0" />
          ) : (
            <span className={`w-4 h-4 shrink-0 grid place-items-center rounded ${c.installed ? "text-[var(--color-accent)]" : "text-[var(--color-muted)]"}`}>
              {c.installed ? <Check size={16} strokeWidth={3} /> : <X size={14} />}
            </span>
          )}
          {!group && cardHeading(c,modelTitle(c,c.name),ASR_VARIANT_I18N[c.id] && <Hint text={t(ASR_VARIANT_I18N[c.id].hint)} />)}
          <div className="min-w-0 col-start-2">
            {group && <div className="relative flex flex-wrap items-center gap-x-2 gap-y-0.5">
              <span className="font-semibold text-[13px] break-words">{c.name} {ASR_VARIANT_I18N[c.id] && <Hint text={t(ASR_VARIANT_I18N[c.id].hint)} />}</span>
              {best && variantMark(c,best)}
            </div>}
            {!best && c.requirement==="optional" && <span className="sr-only">{reqLabel(c.requirement)}</span>}
            {accessNote(c)}
            {(!group || /^weights-(gradium_phonon|pocket_tts)_/.test(unitOf(c.id))) && languageLine(c)}
            {!group && <div className="mt-1 text-xs leading-relaxed text-muted break-words">{descriptions.get(c.id) ?? (unitOf(c.id)==="voxcpm2-training-q8" ? t("startPlan.training"):c.id==="drama3"?t("startPlan.drama"):c.id==="fish-audio"?t("startPlan.fish"):description(c))}</div>}
            {c.id==="weights-drama_fp8" && <div className="text-xs text-muted">{t("startPlan.original")}</div>}
            {group==="cohere" && <div className="text-xs text-muted">{t(unitOf(c.id).includes("nano")?"startPlan.nanoAsr":"startPlan.fullAsr")}</div>}
            {modelSize(c)}
            {!group && linkInfo(c)}
            {canPick && c.fitsVram === false && <div className="text-[11px] text-[var(--color-warn)]">{t("setup.noVram")}</div>}
            {c.delivery === "external" && c.detail && <div className="mono text-[10.5px] text-[var(--color-muted)] break-words">{c.detail}</div>}
            {pct != null && (
              <div className="mt-1.5 h-1.5 rounded-full bg-[var(--color-surface-2)] overflow-hidden">
                <div className="h-full bg-[var(--color-accent)] transition-[width] duration-200" style={{ width: `${pct}%` }} />
              </div>
            )}
          </div>
          <div className="ml-auto flex items-center gap-2 text-right self-center">
            {sourceLink(c)}
            {c.delivery === "external" ? (
              c.installed ? <span className="text-[12px] text-[var(--color-accent)]">{t("setup.installed")}</span>
                : <button onClick={() => c.externalUrl && window.open(c.externalUrl, "_blank")}
                    className="inline-flex items-center gap-1 text-[12px] text-[var(--color-accent-2)] hover:underline"><ExternalLink size={13} />{t("setup.openDriver")}</button>
            ) : c.installed ? (
              <span className="text-[12px] text-[var(--color-accent)]">{c.takenFrom ? takenFromLabel(t, c.takenFrom) : t("setup.installed")}</span>
            ) : c.delivery === "bundled" ? (
              <span className="text-[11px] text-[var(--color-muted)] max-w-[120px] inline-block leading-tight">{deliveryNote(c)}</span>
            ) : (
              actionFor(c,label)
            )}
          </div>
        </div>
        {spaceDetails(c)}
      </div>
    );
  };
  function engineCard(name:string,items:SetupComponent[]){
    const build=(c:SetupComponent)=>releases.get(c.id)!.backend;
    const order=["cpu","cuda12","cuda13","vulkan","metal"];
    items=[...items].sort((a,b)=>order.indexOf(build(a))-order.indexOf(build(b)));
    const gpu=status?.gpu;
    const preferred=gpu?.cudaBuild ?? (gpu?.cuda13Ok?"cuda13":!gpu?.nvidia && gpu?.name && /AMD|Intel/i.test(gpu.name)?"vulkan":items.some(c=>build(c)==="metal")?"metal":"cpu");
    const device=(backend:string)=>backend.toUpperCase().replace(/^CUDA(\d+)/,"CUDA $1").replace("VULKAN","Vulkan");
    const choices=[...new Set(items.map(build))].map(key=>{
      const builds=items.filter(c=>build(c)===key);
      return builds.find(c=>releases.get(c.id)?.dependencies?.some(dep=>builds.some(base=>unitOf(base.id)===dep.unitId))) ?? builds[0];
    });
    const automatic=serviceComps.find(service=>items.some(item=>engineService(item.id)===service.id));
    const paired=automatic && items.find(c=>pairedService(c.id)?.id===automatic.id);
    const suggested=paired ?? choices.find(c=>build(c)===preferred) ?? choices.find(c=>build(c)==="cpu") ?? choices[0];
    const manual=choices.find(c=>c.id===devices[name]);
    const current=manual ?? suggested;
    const key=build(current);
    const row=releases.get(current.id)!;
    const target=automatic && (!manual || current===paired) ? automatic : current;
    const explanation=descriptions.get(current.id) || (name==="llama.cpp"?t("startPlan.local"):row.unitId.startsWith("bsroformer-")?t("startPlan.sepEngine"):name==="Qwen3-TTS"?t("startPlan.qwenEngine"):name==="audio.cpp"?t("startPlan.audio"):current.purpose);
    const platform=[row.os==="windows"?"Windows":row.os==="macos"?"macOS":row.os,row.arch==="x86_64"?"x64":row.arch].filter(Boolean).join(" ");
    const installed=choices.filter(c=>c.installed || pairedService(c.id)?.installed);
    const installedHere=installed.some(c=>build(c)===key);
    const pct=partPct(target.id);
    const label=row.actions.includes("update")?t("up08.update"):row.actions.includes("select")?t("up08.select"):addLabel;
    const buttonStyle="grow rounded-md border border-border px-2 py-1.5 text-xs setup-choice";
    return <div key={name} data-setup-model="" data-engine={name} className="space-y-2 rounded-xl border border-border bg-surface p-3">
      <div className="flex items-center gap-2 text-sm font-semibold">{name}{sourceLink(current)}</div>
      <p className="text-xs leading-relaxed text-muted">{explanation}</p>
      <div role="group" aria-label={name} className="flex flex-wrap gap-1">
        <button type="button" aria-pressed={!manual} disabled={blocked} className={buttonStyle}
          onClick={()=>setDevices(prev=>({...prev,[name]:""}))}>{t("startPlan.auto")}</button>
        {choices.map(item=><button key={item.id} type="button" aria-pressed={item===manual} disabled={blocked}
          className={buttonStyle} onClick={()=>setDevices(prev=>({...prev,[name]:item.id}))}>{device(build(item))}</button>)}
      </div>
      <div className="flex flex-wrap items-center justify-between gap-2 pt-2 text-xs">
        <div aria-live="polite" className="space-y-1">
          <div className="font-medium">{!manual && t("startPlan.auto")+" → "}{device(key)} · {platform}{!installedHere && " · "+totalSize([target])}</div>
          {automatic && <div className="text-accent">{t("startPlan.included")} · {device(build(suggested))}</div>}
          {!!installed.length && <div className="text-accent">{t("setup.installed")} · {installed.map(c=>device(build(c))).join(", ")}</div>}
        </div>
        {!installedHere && actionFor({...target,name:name+" · "+device(key)},label)}
      </div>
      {pct!=null && <progress className="w-full" value={pct} max={100}/>}
      {spaceDetails(target)}
    </div>;
  }
  function renderGroups(section:typeof byPurpose[number]) {
    return section.groups.map(([familyName,items])=><div key={familyName} className="space-y-2">
              {section.key!=="engines" && (items.length>1 || items[0].kind==="one" || GROUP_LABEL[items[0].group]) && <h4 className="text-sm font-semibold text-accent">{familyName}</h4>}
              {items.map(row=>{
            if (row.kind === "group") {
              const { group, members } = row;
              if(group.startsWith("build:")) return engineCard(familyName,members);
              const budget=gpuBytes;
              const viable=members.filter(c=>c.fitsVram!==false);
              const best=viable.find(c=>c.requirement!=="optional" && (!c.vram || !gpuBytes || hardwareFit(c)))??(group==="drama"?viable.find(c=>c.id==="drama3" && (!c.vram || !gpuBytes || hardwareFit(c))):undefined)??
                viable.filter(hardwareFit).sort((a,b)=>b.size-a.size)[0]??
                viable.filter(c=>c.vram?c.vram<=budget:bundle(c).reduce((n,x)=>n+x.size,0)<budget*0.75)
                  .sort((a,b)=>b.size-a.size)[0]??viable.sort((a,b)=>a.size-b.size)[0]??members[0];
              const active=members.find(c=>scope==="installed"?c.installed:sel.has(c.id));
              const first=active??(search?members.find(c=>c.name.toLocaleLowerCase().includes(search))??members.find(c=>spoken.get(c.id)?.some(matchesLanguage)):undefined)??members.find(c=>c.installed)??best;
              if(members.length===1 && status?.inventory?.[first.id]) return modelCard(first);
              const title=modelTitle(first,GROUP_LABEL[group]?.split(" · ").at(-1) || status?.inventory?.[unitOf(first.id)]?.title || familyName);
              return (
                <div key={group} data-setup-family="" className="grid grid-cols-[1rem_minmax(0,1fr)] gap-x-3 rounded-xl border border-border bg-surface p-3">
                    <input type="checkbox" className="m-0 size-4 shrink-0 self-center row-start-1 accent-[var(--color-accent)]" aria-label={title}
                      disabled={blocked||first.installed||first.fitsVram===false||first.requirement==="required"}
                      checked={!!active||first.installed} onChange={()=>updating?toggleExtra(first.id):pickOne(active?null:first.id,group)}/>
                  <div className="col-start-2 min-w-0">
                  {cardHeading(first,title,group!=="ruaccent2" && group!=="cohere" && group!=="parakeet" && <Hint text={t("setup.quantHint")} />,members.some(editorial))}
                  {group==="cohere"?<p className="text-xs leading-5 text-accent">{t("startPlan.cohereLanguages",{list:catalogueLanguages(spoken.get(first.id)??[],i18n.language,spokenFilter?supports:search?matchesLanguage:undefined).join(i18n.language.startsWith("zh")?"、":", ")})}</p>:languageLine(first)}
                  <div className="mb-2 text-xs leading-relaxed text-muted">{group==="cohere"?t("startPlan.cohere"):group==="drama"?t("startPlan.drama"):descriptions.get(first.id) ?? description(first)}{linkInfo(first)}</div>
                  <div className="flex items-center gap-2 pt-2">
                    <span className="min-w-0 flex-1 text-xs font-medium break-words"><span className="flex flex-wrap items-center gap-x-2 gap-y-1">{first.name}{variantMark(first,best)}</span>
                      {first.installed && <span className="block text-muted">{t("setup.installed")}</span>}{modelSize(first)}{accessNote(first)}
                    </span>
                    {sourceLink(first)}
                    {!first.installed && actionFor(first)}
                  </div>
                  {spaceDetails(first)}
                  </div>
                  <details className="col-start-2 min-w-0 mt-2"><summary className="cursor-pointer text-xs text-accent">{t("startPlan.variants")} · {members.length}</summary>
                  <div className="space-y-0.5">
                    {[...new Set(members.map(c=>engineOf(c.id)))].map(engine=><div key={engine}>
                      {engine && members.some(c=>engineOf(c.id)!==engine) && <h5 className="mt-2 mb-1 text-xs font-semibold text-accent">{engine}</h5>}
                      {members.filter(c=>engineOf(c.id)===engine).map(c=>modelCard(c,group,best))}
                    </div>)}</div></details>
                  {members.every((m) => m.fitsVram === false) && <div className="col-start-2 mt-1 text-[11px] leading-snug text-[var(--color-warn)]">{t("setup.noVramGroup")}</div>}
                </div>
              );
            }
            return modelCard(row.c);
          })}
            </div>);
  }
  const packageSubset = (updates:boolean) => {
    const offers=new Set([...(updates?[]:newModels),...remoteModels.filter(c=>releases.get(c.id)?.actions.includes("update")===updates)]);
    const subset:SetupRow[]=rows.flatMap((row):SetupRow[]=>{
      if(row.kind==="one") return offers.has(row.c)?[row]:[];
      const members=row.members.filter(c=>offers.has(c));
      return members.length?[{...row,members}]:[];
    });
    return updates?subset:subset.filter(matchesRow);
  };
  const candidates=updating ? packageSubset(false) : rows.filter(matchesRow);
  const languageCounts=new Map<string,number>();
  function countLanguages(codes:readonly string[]){
    for(const code of new Set(codes.map(baseCode))) if(code!=="auto")
      languageCounts.set(code,(languageCounts.get(code)??0)+1);
  }
  if(typesOpen){
    if(packMatchBase && (category==="all"||category==="asr") && (!series||series==="TinyASR"))
      countLanguages(languages.flatMap(p=>p.codes));
    for(const row of candidates){
      const members=membersOf(row);
      if((category==="all"||category===kind(members[0])) && (!series||series===family(members[0])))
        countLanguages(members.flatMap(c=>spoken.get(c.id)??[]));
    }
  }
  const features=spokenFilter?candidates.flatMap((row):SetupRow[]=>{
    const members=membersOf(row).filter(c=>spoken.get(c.id)?.some(supports));
    return members.length?[row.kind==="one"?row:{...row,members}]:[];
  }):candidates;
  const byPurpose=sections(features.filter(row=>!series || family(membersOf(row)[0])===series),row=>membersOf(row)[0],!!showPack).filter(s=>category==="all" ? (updating || (s.key!=="engines" && s.key!=="tools") || scope==="all" || onlyPicked || !!series || !!search) : category===s.key);
  const counts=new Map<string,number>(), familyCounts=new Map<string,number>();
  function countCard(task:string,group:string){
    counts.set(task,(counts.get(task)??0)+1);
    if(category==="all" || category===task) familyCounts.set(group,(familyCounts.get(group)??0)+1);
  }
  if(packMatches) countCard("asr","TinyASR");
  for(const row of features){
    const first=membersOf(row)[0];
    countCard(kind(first),family(first));
  }
  const filterStyle="inline-flex min-w-0 max-w-full cursor-pointer items-baseline gap-1 bg-transparent text-left text-xs leading-5 text-muted hover:text-fg hover:underline underline-offset-4 aria-pressed:text-accent aria-pressed:underline focus-visible:outline-accent [overflow-wrap:anywhere]";
  const catalogueFilters=<>
          <div className="@container space-y-2 mt-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex w-full items-center justify-between gap-2">
                <h2 className="text-sm font-semibold">{t("startPlan.models")}</h2>
                {dates.size>0 && <button type="button" aria-pressed={newest} onClick={()=>setNewest(!newest)}
                  className="inline-flex items-center gap-1.5 rounded-md px-2 py-1 text-xs text-muted hover:text-fg setup-choice">
                  <ArrowDownWideNarrow size={14}/>{t("startPlan.newest")}
                </button>}
              </div>
              <label className="flex min-w-0 flex-1 basis-40 items-center gap-2 rounded-lg border border-border bg-surface px-3 focus-within:border-accent">
                <Search size={15} className="shrink-0 text-muted"/>
                <input type="search" className="min-w-0 w-full bg-transparent py-1.5 text-sm outline-none" value={query}
                  placeholder={t("startPlan.search")} aria-label={t("startPlan.search")} onChange={e=>{setQuery(e.target.value);setSeries("");}}/>
              </label>
              <div className="inline-flex rounded-lg border border-border bg-surface p-1 text-xs" role="group" aria-label={t("startPlan.models")}>
                {(["featured","all","set","installed"] as const).filter(value=>embedded || value!=="installed").map(value=><button key={value} aria-pressed={scope===value}
                  onClick={()=>{setScope(value);setCategory("all");setSpokenFilter("");setQuery("");}}
                  className="rounded-md px-2 py-1.5 font-medium text-muted setup-choice">
                  {t(`startPlan.${value}`)}</button>)}
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-2 text-xs">
              <button type="button" aria-expanded={typesOpen} onClick={()=>setTypesOpen(!typesOpen)}
                className="inline-flex items-center gap-2 rounded-md py-1 font-medium text-muted hover:text-fg">
                <ChevronDown size={14} className={typesOpen?"rotate-180":""}/>
                {t("startPlan.types")}{category!=="all" && <span className="text-accent">· {kinds.get(category)}</span>}
              </button>
              {series && <span className="text-xs text-accent">· {series}</span>}
              {spokenFilter && <button type="button" onClick={()=>setSpokenFilter("")} className="inline-flex items-center gap-1 text-accent hover:underline">{langLabel(spokenFilter)} <X size={12}/></button>}
              {(category!=="all" || series) && <button type="button" aria-label={t("startPlan.purpose")} title={t("startPlan.purpose")} onClick={()=>{setCategory("all");setSpokenFilter("");}} className="rounded p-1 hover:bg-surface-2"><X size={14}/></button>}
            </div>
            {typesOpen && <>
              <div className="text-xs font-medium text-muted">{t("startPlan.taskLabel")}</div>
              <div role="group" aria-label={t("startPlan.taskLabel")} className="flex min-w-0 flex-wrap items-baseline gap-x-3.5 gap-y-1">
                {[...kinds].map(([key,label])=>counts.has(key) && (
                  <button key={key} type="button" aria-label={label} title={label} aria-pressed={category===key}
                    onClick={()=>setCategory(category===key?"all":key)} className={filterStyle}>
                    {purposeLabel(key)}
                    <span className="shrink-0 text-[11px] tabular-nums opacity-75">{counts.get(key)}</span>
                  </button>
                ))}
              </div>
              {languageCounts.size>0 && <>
                <div className="pt-1 text-xs font-medium text-muted">{t("startPlan.languages")}</div>
                <FamilyList key={"lang:"+category+series+scope+query} label={t("startPlan.languages")}>
                  {[...languageCounts].sort(([a,x],[b,y])=>Number(b===baseCode(i18n.language))-Number(a===baseCode(i18n.language))||y-x||a.localeCompare(b)).map(([code,count])=>
                    <button type="button" key={code} aria-pressed={spokenFilter===code} aria-label={langLabel(code)} title={langLabel(code)}
                      className={filterStyle} onClick={()=>setSpokenFilter(spokenFilter===code?"":code)}>
                      {code.toUpperCase()}<span className="text-[11px] tabular-nums opacity-75">{count}</span>
                    </button>)}
                </FamilyList>
              </>}
              <div className="pt-1 text-xs font-medium text-muted">{t("startPlan.families")}</div>
              <FamilyList key={category+scope+query+spokenFilter}>
                {[...familyCounts].sort(([a],[b])=>a.localeCompare(b,i18n.language,{numeric:true})).map(([name,count])=>(
                  <button type="button" key={name} aria-pressed={series===name} className={filterStyle}
                    onClick={()=>setSeries(series===name?"":name)}>{name}<span className="shrink-0 text-[11px] tabular-nums opacity-75">{count}</span></button>
                ))}
              </FamilyList>
            </>}
          </div>
          {!byPurpose.length && <p role="status" className="text-muted text-sm py-3">{t("startPlan.empty")}</p>}
  </>;
  const catalogueView=status && <ModelCatalogue sections={byPurpose} filters={catalogueFilters} languagePicker={languagePicker} renderGroups={renderGroups}/>;
  if(embedded) return <div className="space-y-3">
    {statusErr && <button onClick={retryInventory}>{t("url.retry")}</button>}
    {err && <p role="alert">{err}</p>}
    {catalogueView}
    {!!selectedComps.length && <button className="setup-primary rounded-lg px-4 py-2 text-sm" disabled={blocked || deficit>0} onClick={()=>download(selectedComps.map(c=>c.id))}>{t("setup.download")} · {totalSize(selectedComps)}</button>}
  </div>;
  if (!status && (!statusErr || retrying)) return <InventoryCheck />;

  return (
    <div className="relative flex min-w-0 min-h-0 flex-1 flex-col overflow-y-auto [scrollbar-gutter:stable] px-3 sm:px-6 py-5">
      <motion.div initial={false} animate={{ opacity: 1 }}
        className="mx-auto w-full max-w-[1100px] shrink-0 [overflow-wrap:anywhere]">
        <h1 className="text-2xl lg:text-[28px] leading-tight font-extrabold tracking-tight">{t(updating ? "setup.updateTitle" : "setup.title")}</h1>
        {updating && status && <div className="mt-4 max-w-2xl space-y-3 text-sm">
          {!!status.updates?.length && <><h2 className="font-semibold">{t("setup.updateList")}</h2>
          <ul aria-label={t("setup.updateList")} className="mt-3 space-y-1.5 rounded-lg border border-[var(--color-border)] px-3 py-2.5 text-[13px]">
            {status?.updates?.map((u) => (
              <li key={u.id}><span className="font-semibold">{u.name}</span> {badge("required")}<span className="text-[var(--color-muted)]"> — {u.reason}</span></li>
            ))}
          </ul></>}
          {offers.some(row=>row.actions.includes("update")) && <section className="space-y-2">
            {!status.updates?.length && <h2 className="font-semibold">{t("setup.updateList")}</h2>}
            <ModelCatalogue sections={sections(packageSubset(true),row=>membersOf(row)[0],false)} renderGroups={renderGroups}/>
          </section>}
          {!!added.length && <section><h2 className="font-semibold">{t("upgrade.required")}</h2>
            {added.map(c=><div key={c.id} className="flex justify-between gap-3 py-1"><span>{c.name} {badge(c.requirement)}</span><span>{totalSize([c])}</span></div>)}
          </section>}
          {(!!newModels.length || offers.some(row=>!row.actions.includes("update")) || !!packMatches) && <section className="space-y-2">
            <h2 className="font-semibold">{t("upgrade.features")}</h2>
            {catalogueView}
          </section>}
          {!!retired.length && <section className="rounded-xl border border-border p-3">
            <label className="flex items-center gap-2 font-semibold">
              <input type="checkbox" checked={!keepOld} disabled={blocked || busy || !!live.length} onChange={e=>setKeepOld(!e.target.checked)}/>
              {t("upgrade.clean")} {badge("optional")}
            </label>
            <p className="my-2 text-xs">{t("upgrade.retired")} · {fmtBytes(keepOld ? 0 : retired.reduce((n,r)=>n+r.size,0))}</p>
            {[...new Set(retired.map(r=>r.path.includes("/")?r.path.slice(0,r.path.lastIndexOf("/")):r.path))].map(path=>
              <div key={path} className="flex justify-between gap-2 text-xs text-muted"><span>{path}</span>
              {fmtBytes(retired.filter(r=>r.path===path || r.path.startsWith(path+"/")).reduce((n,r)=>n+r.size,0))}</div>)}
          </section>}
        </div>}

        {err && (
          <div className="mt-4 rounded-lg border border-[var(--color-warn)]/40 bg-[color-mix(in_oklab,var(--color-warn)_10%,transparent)] px-3 py-2 text-[13px] text-[var(--color-warn)]">
            <span className="font-semibold">{t("setup.error")}</span> · <span className="mono text-[11px] break-words">{err}</span>
          </div>
        )}

        {statusErr && (
          <div role="alert" className="mt-4 rounded-lg border border-[var(--color-warn)]/40 px-3 py-2 text-[13px] text-[var(--color-warn)] break-words">
            <p>{unconfirmedDownload ? t("uxstart.stale")
              : /timed out|timeout/i.test(statusErr) ? t("setup.inventoryTimeout") : statusErr}</p>
            <button type="button" disabled={retrying} onClick={retryInventory}
              className="mt-1 text-[var(--color-accent)] underline underline-offset-2 disabled:opacity-60">
              {t(retrying ? "setup.checkingInventory" : unconfirmedDownload ? "uxdownloads.refresh" : "setup.retryInventory")}
            </button>
          </div>
        )}

        {status && (
          <div className="mt-4 space-y-2">
            {!updating && status.gpu?.reason && <GpuNotice gpu={status.gpu} driverUrl={status.components.find((c) => c.delivery === "external")?.externalUrl} />}
            <fieldset disabled={!!statusErr} className="min-w-0">
              <DownloadQueuePanel status={status} refresh={refresh} onResume={download} />
            </fieldset>
          </div>
        )}
        <div className={status && !updating ? "grid items-start gap-5 min-[900px]:grid-cols-[minmax(0,1fr)_340px]" : "max-w-2xl"}>
        {status && !updating && <section className="min-w-0">
          <PresetsSection onApplied={resetSelection} />
          <h2 className="text-sm font-semibold">{t("startPlan.scenarios")}</h2>
          <p className="mb-3 mt-1 text-xs leading-5 text-muted">{t("startPlan.presetGuide")}</p>
          <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,205px),1fr))] gap-1.5 mb-2">
            {plans.filter(([,ids],i)=>plans.findIndex(([,other])=>ids.size===other.size && [...ids].every(id=>other.has(id)))===i).map(([key,ids]) =>
              <button type="button" key={key} disabled={blocked || !ids.size}
                aria-pressed={key === selectedPlan}
                onClick={() => {setManualOpen(false);setDevices({});setPicked(new Set(ids));setCategory("all");setSpokenFilter("");setScope("set");setTypesOpen(false);setQuery("");}}
                title={t(`startPlan.${key}Hint`)} className="flex items-center justify-between gap-2 rounded-lg border border-border bg-surface px-2.5 py-2 text-left text-xs font-semibold aria-pressed:border-accent aria-pressed:bg-[color-mix(in_oklab,var(--color-accent)_12%,var(--color-surface))] disabled:opacity-50">
                <span className="inline-flex items-center gap-2">
                  <span aria-hidden className={`grid size-4 shrink-0 place-items-center rounded-full border ${key===selectedPlan?"border-accent bg-accent text-[var(--color-on-accent)]":"border-muted"}`}>{key===selectedPlan && <Check size={12} strokeWidth={3}/>}</span>
                  {t(`startPlan.${key}`)}
                </span>
                <span className="shrink-0 text-xs tabular-nums font-normal text-muted">{totalSize(componentsFor(ids))}</span>
              </button>)}
          </div>
          <div role="status" className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs leading-5">
            <span className="font-semibold text-accent">{selectedPlan ? t(`startPlan.${selectedPlan}`) : t("startPlan.customSet")}</span>
            <span>{t("startPlan.summary")}: {selectedModels.length}</span>
            <span className="tabular-nums">{t("setup.totalToDownload")}: {totalSize(selectedComps)}</span>
          </div>
          <SetupDisclosure id="setup-manual-options" label={t("startPlan.manual")} open={showManual} onToggle={()=>setManualOpen(!showManual)}/>
          <div id="setup-manual-options" hidden={!showManual}>
          {catalogueView}
          <section className="mt-5">
            <h2 className="mb-2 text-sm font-semibold">{t("startPlan.keys")} · {t("setup.optional")}</h2>
            <CloudKeyTabs keysOnly onSaved={() => void syncStatus()} />
          </section>
          </div>
          <SetupDisclosure id="setup-network-options" label={t("prefs.sections.network")+" · "+t("startPlan.networkDownloads")}
            open={!!networkOpen} onToggle={()=>setNetworkOpen(!networkOpen)}/>
          <div id="setup-network-options" hidden={!networkOpen} className="mt-2">
            {networkOpen!==null && <ProxySection/>}
          </div>
        </section>}
        <aside className="min-w-0 rounded-xl border border-border bg-surface p-4 min-[900px]:sticky min-[900px]:top-0">
        {status && !updating && <>
          <h2 className="font-semibold">{t("startPlan.summary")} · {selectedModels.length}</h2>
          <ul className="my-3 space-y-1.5 text-xs">
            {selectedModels.map(c=><li key={c.id} className="flex justify-between gap-2"><span>{c.name}</span><span className="shrink-0 tabular-nums text-muted">{totalSize([c])}</span></li>)}
          </ul>
        </>}
        {!updating && serviceComps.length > 0 && (
          <details className="mt-3 text-[12px] text-[var(--color-muted)]">
            <summary className="cursor-pointer">{t("startPlan.dependencies", { size: totalSize(serviceComps) })}</summary>
            <div className="mt-1 pl-4 leading-relaxed">{serviceComps.map((c) => c.name).join(", ")}</div>
          </details>
        )}

        {selectedComps.length > 0 && <div role="status" className="mt-3 text-base font-semibold">
          {t("setup.totalToDownload")}: {totalSize(selectedComps)}
          {selectedComps.some(c => c.fitsVram === false) && <p className="text-warn">{t("setup.noVram")}</p>}
          {deficit > 0 && <p className="text-warn">
            {t("startPlan.availableSpace")}: {fmtBytes(status?.freeBytes??0)}. {t("uxcomponents.space",{size:fmtBytes(deficit)})}{" "}
            <button className="underline" onClick={syncStatus}>{t("up08.retry")}</button>
          </p>}
        </div>}
        {status?.ready && !updating && !statusErr && !busy && !live.length && <p role="status" className="mt-3">{t("setup.ready")}</p>}
        {status && <div className="mt-3 text-xs"><p className="mb-2 text-muted">{t("startPlan.space", {size:fmtBytes(selectedSpace)})}</p><ModelsFolder status={status} /></div>}
        <div className="mt-3 flex flex-wrap items-center gap-3">
          {status && (!status.ready || selectedComps.length > 0) && (
            <button onClick={() => download(selectedComps.map((c) => c.id), true)} disabled={blocked || selectedComps.length === 0 || deficit > 0 || selectedComps.some(c => c.fitsVram === false)}
              className="w-full inline-flex justify-center items-center gap-2 px-4 py-2.5 rounded-lg setup-primary text-sm font-semibold disabled:opacity-40 hover:brightness-105">
              {pending ? <Loader2 size={16} className="animate-spin" /> : <Download size={16} />}
              {live.length ? addLabel : updating && plan ? t("upgrade.apply") : t("setup.download")}
            </button>
          )}
          {!busy && !pending && !statusErr && (!updating || deficit > 0) && (
            <button onClick={async () => {
                try {
                  const r = await api.setupBrowse();
                  if (r.picked) { adopt(r.status); setPicked(null); }
                  if (r.errors.length > 0) setErr(`${t("downloads.importErrors")} · ${r.errors.join("; ")}`);
                } catch (e) { setErr(e instanceof SetupError ? `${errText(e.code)} · ${e.detail}` : String(e)); }
              }}
              className="inline-flex w-full justify-center items-center gap-1.5 px-3 py-2.5 rounded-lg border border-dashed border-[var(--color-border)] text-sm text-[var(--color-muted)] hover:border-[var(--color-accent)] hover:text-[var(--color-text)] transition-colors">
              <FolderDown size={14} />{t("settings.browseFolder")}</button>
          )}
          {!!retired.length && !keepOld && status?.ready && !selectedComps.length && !busy && !live.length &&
            <button disabled={blocked} className="rounded-lg setup-primary px-4 py-2" onClick={finishUpgrade}>{t("upgrade.clean")}</button>}
          {(status?.ready || onFinished) && !blocked && !busy && !live.length && (
            <button onClick={enter}
              className="inline-flex items-center gap-2 px-4 py-2.5 rounded-lg setup-primary text-sm font-semibold hover:brightness-105">
              <Check size={16} />{updating && (selectedComps.length || retired.length || offers.length) ? t("upgrade.later") : t("setup.continue")}</button>
          )}
        </div>
        {status && !updating && <div className="mt-4 w-fit text-[13px] leading-5 text-[var(--color-muted)]">
          <HubPrivacyChoices onPreview={() => setTelemetryPreview(true)} />
        </div>}
        {!updating && !pack && audio?.notice && <div className="mt-2 text-xs text-muted">{t("startPlan.asr")} <Hint text={audio.notice} /><span className="sr-only">{audio.notice}</span></div>}
        </aside></div>
        {!updating && telemetryPreview && <HubTelemetryPreview onClose={() => setTelemetryPreview(false)} />}
      </motion.div>
    </div>
  );
}
