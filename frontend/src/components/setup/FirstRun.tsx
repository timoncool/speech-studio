import { inventoryPlan, rememberPlan, type Upgrade } from "../../lib/upgrade";
import { modelRoutes } from "../../lib/modelRoutes";
import { sectionFor } from "../../lib/modelSections";
import { validCandidate, packagesFor, submitPackage, updateCode } from "../../lib/componentUpdates";
import packLanguages from "../../lib/tinyAsrPackLanguages.json";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { motion } from "motion/react";
import { Check, Download, ExternalLink, FolderDown, Loader2, X } from "lucide-react";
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
  new Set(s.components.filter((c) => c.delivery === "download" && !c.installed && c.fitsVram !== false && c.requirement !== "optional").map((c) => c.id));

function owedNames(s: SetupStatus): string {
  return s.components.filter((c) => !retiredEngine(c.id) && c.requirement === "required" && !c.installed && c.delivery !== "external").map((c) => c.name).join(", ");
}

export default function FirstRun({plan,onFinished}: {plan?: Upgrade; onFinished?:()=>void} = {}) {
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
  const [category, setCategory] = useState("all");
  const [query, setQuery] = useState("");
  const hasChanges = !!status?.updates?.length || !!plan?.show;
  const [wasUpdating, setWasUpdating] = useState(false);
  if (hasChanges && !wasUpdating) setWasUpdating(true);
  const updating = hasChanges || (wasUpdating && (status?.ready || busy));
  const checked = useRef(false);
  useEffect(()=>{
    if (!catalogue?.digest || !status || onFinished || busy || checked.current) return;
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
  const sel = updating ? new Set([...mandatory.map(c=>c.id), ...extras, ...(status?.updates?.map(u=>u.id) ?? [])]) : picked ?? (status ? preselect(status) : new Set<string>());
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

  function resetSelection() {
    setCategory("all"); setQuery("");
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
    const label = codes.filter(code => !code.includes("-")).map(code => names.of(code)).join(" · ");
    return [{ row, label, codes }];
  }).sort((a,b) => a.label.localeCompare(b.label, i18n.language));
  const tasks = new Map<string,string>();
  for (const route of inventory && modelRoutes(inventory) || []) {
    for (const p of route.packages) tasks.set(p.unitId,route.task);
  }
  const packageCategory = (id:string) => {
    const task=tasks.get(id);
    if(task==="asr" || /^(cohere-transcribe|nemotron-labs-unified-asr)/.test(id)) return "asr";
    if(task==="diar" || task==="vad" || /^(nemotron_3_diar|tcpp_sava)/.test(id)) return "diar";
    if(task==="sep") return "sep";
    return sectionFor(id);
  };
  const units = new Set(inventory?.components.map(c=>c.id));
  const isPart = (id:string) => /(-mmproj$|-codec$|^ruaccent2-(small|medium|large|stress-big|stress-small)-)/.test(id);
  const additional = [...(groups?.values() ?? [])].flat().filter(row=>
    row.kind==="model" && !units.has(row.unitId) && !languages.some(p=>p.row.unitId===row.unitId)
    && !isPart(row.unitId)
    && (row.installedReleaseId===row.releaseId || row.actions.some(a=>["install","update","repair","select"].includes(a))));
  const candidates = [...(groups?.values() ?? [])].flatMap(rows=>rows.filter(row=>
    !row.held && (!row.unitId.startsWith("tinyasr-") || row.actions.includes("update")) && (
      (row.actions.includes("update") && (!row.selected || row.selected.unitId===row.unitId)) ||
      (plan?.added.has("pkg:"+row.unitId) && (row.actions.includes("install") || row.actions.includes("select")))
    )));
  const offers = candidates.filter(r=>r.actions.includes("update") || (!units.has(r.unitId) && !isPart(r.unitId)));
  const packages = updating ? offers : additional;
  const releases = new Map(packages.map(r=>[JSON.stringify([r.unitId,r.releaseId,r.variant]),r]));
  const remoteModels:SetupComponent[] = Array.from(releases,([id,row])=>{
    const [name,...description]=(row.label[i18n.language] || row.label.en).split(/\s+·\s+/);
    const installed=row.installedReleaseId===row.releaseId && !row.actions.includes("select");
    return {id,name,purpose:description.join(" · "),requirement:"optional",delivery:"download",
      size:row.downloadBytes,spaceNeeded:row.downloadBytes,bytesOnDisk:0,missing:[],installed};
  });
  const allComponents=[...(status?.components ?? []),...remoteModels];
  const toggle = (id: string) => setSel((prev) => { const n = new Set(prev); if (n.has(id)) n.delete(id); else n.add(id); return n; });
  // what Download fetches: the models chosen, what they run on and the service parts this computer needs anyway
  const componentsFor = (sel: Set<string>) => {
    const fetchIds = new Set<string>(sel);
    if (status) for (const id of sel) {
      if (!waiting(id)) needs(id, status).forEach((x) => fetchIds.add(x));
    }
    return status ? allComponents.filter((c) => fetchIds.has(c.id) && c.delivery === "download" && !c.installed && !waiting(c.id)) : [];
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
  const totalSize = (items: SetupComponent[]) => items.some(c => !(c.size > 0))
    ? t("uxstart.unknown")
    : fmtBytes(items.reduce((a, c) => a + Math.max(0, c.size - c.bytesOnDisk), 0));
  const selectedSpace = selectedComps.reduce((a, c) => a + (c.spaceNeeded > 0 ? c.spaceNeeded : 0), 0);
  const deficit = status?.freeBytes != null ? Math.max(0, selectedSpace - status.freeBytes) : 0;

  const reqLabel = (r: string) => t(r === "required" ? "setup.required" : r === "recommended" ? "setup.recommended" : "setup.optional");
  const deliveryNote = (c: SetupComponent) =>
    c.delivery === "bundled" ? t("setup.reinstallHint") : c.delivery === "external" ? t("setup.external") : "";
  const GROUP_LABEL: Record<string, string> = {
    higgs: t("setup.grpHiggs"), gemma: t("setup.grpGemma"), parakeet: t("setup.grpParakeet"), roformer: t("setup.grpRoformer"),
    qwen3: t("setup.grpQwen"), qwen3design: t("setup.grpQwenDesign"),
  };
  const pickOne = (id: string | null, group: string) => setSel((prev) => {   // radio внутри семейства: выбрать этот квант, снять остальные того же семейства
    const n = new Set(prev);
    Object.entries(QUANT_GROUP).forEach(([cid, g]) => { if (g === group) n.delete(cid); });
    if (id) n.add(id);
    return n;
  });
  const comps = allComponents.filter((c) => !isService(c.id) && !(c.delivery === "external" && c.installed));
  const gseen = new Set<string>();
  type SetupRow = { kind: "one"; c: SetupComponent } | { kind: "group"; group: string; members: SetupComponent[] };
  const rows: SetupRow[] = comps.flatMap((c): SetupRow[] => {   // одиночные компоненты + по одной группе квантов (на первом её члене)
    const g = QUANT_GROUP[c.id];
    if (!g) return [{ kind: "one", c }];
    if (gseen.has(g)) return [];
    gseen.add(g);
    return [{ kind: "group", group: g, members: comps.filter((x) => QUANT_GROUP[x.id] === g) }];
  });

  const selectedModels = selectedComps.filter(c => !isService(c.id));
  const recommended = status ? preselect(status) : new Set<string>();
  const essential = new Set(status?.components.filter(c => recommended.has(c.id) && c.requirement === "required").map(c => c.id));
  const same = (ids: Set<string>) => ids.size === sel.size && [...ids].every(id => sel.has(id));
  const membersOf = (row: SetupRow) => row.kind === "one" ? [row.c] : row.members;
  const baseRow = (row: SetupRow) => membersOf(row).some(c => c.requirement !== "optional" || sel.has(c.id) || c.delivery === "external");
  const [chosenPack, choosePack] = useState("");
  const starter = languages.find(p => p.row.unitId === "tinyasr-en-ru-uk");
  const pack = languages.find(p => p.row.unitId === chosenPack)
    ?? (starter?.codes.includes(i18n.language) ? starter : languages.find(p => p.codes.includes(i18n.language)))
    ?? starter ?? languages[0];
  const action = pack?.row.actions.find(a => a === "repair" || a === "install" || a === "select");
  async function installPack() {
    if (!inventory || !pack || !action || blocked || starting.current || catalogueErr || catalogueBusy) return;
    starting.current = true;
    setPending(true);
    setErr(null);
    try {
      const result = await submitPackage({ row:pack.row, action, local:false }, false, () => true);
      if (result) await settlePackage(inventory, result);
    } catch (error) {
      setErr(errText(updateCode(error)));
    } finally {
      starting.current = false;
      setPending(false);
    }
  }
  const kinds = new Map([
    ["tts",t("startPlan.tts")],["asr",t("startPlan.asr")],["text",t("startPlan.text")],
    ["diar",t("startPlan.diar")],["sep",t("startPlan.sep")],["mt",t("settings.roleMt")],["engines",t("engineTable.engines")],
  ]);
  const kind = (c: SetupComponent) => releases.has(c.id) ? packageCategory(releases.get(c.id)!.unitId) : /^(wespeaker|voice-gate|wake-word|smart-turn)/.test(c.id) ? "diar" : sectionFor(c.id);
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
  const categories = new Map([["set",t("startPlan.set")],["all",t("startPlan.all")],
    ...[...kinds].filter(([id])=>comps.some(c=>kind(c)===id) || (id==="asr" && pack))]);
  const current = category === "set" && !comps.some(c=>c.requirement !== "optional") ? "all" : category;
  const showAll = current !== "set";
  const search = query.trim().toLocaleLowerCase();
  const visibleRows = rows.filter(row => !showAll ? baseRow(row) : membersOf(row).some(c =>
    (current === "all" || current === kind(c)) && (!search || (c.name+" "+c.purpose).toLocaleLowerCase().includes(search))));
  const showPack = pack && ["set","all","asr"].includes(current) && (!search || languages.some(p => (p.label+" "+p.row.unitId).toLocaleLowerCase().includes(search)));


  const badge = (level:string) => <span className={`text-[10px] px-1.5 py-0.5 rounded uppercase tracking-wide ${level === "required" ? "bg-[color-mix(in_oklab,var(--color-accent)_16%,transparent)] text-[var(--color-accent)]" : "bg-[var(--color-surface-2)] text-[var(--color-muted)]"}`}>{reqLabel(level)}</span>;
  const languagePicker = status && showPack && <div className="space-y-2 rounded-xl border border-border bg-surface px-3 py-2 text-sm">
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-semibold">{t("startPlan.pack")}</span>
              {badge("optional")} <Hint text={t("startPlan.packHint")} />
              {starter && pack !== starter && !starter.row.damaged && starter.row.selectedReleaseId === starter.row.releaseId &&
                <span className="ml-auto inline-flex items-center gap-1 text-xs"><Check size={14}/> {starter.codes.join(" / ").toUpperCase()} · {t("setup.installed")}</span>}
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <select aria-label={t("tinyAsrLanguages.title")} className="min-w-0 basis-44 flex-1 rounded-md border border-border bg-surface px-2 py-1.5"
                value={pack.row.unitId} onChange={e => choosePack(e.target.value)}>
                {languages.map(p => <option key={p.row.unitId} value={p.row.unitId}>{p.label}</option>)}
              </select>
              {pack.row.busy || waiting(pack.row.unitId) ? <Loader2 size={16} className="motion-safe:animate-spin" /> :
                pack.row.selectedReleaseId === pack.row.releaseId && !pack.row.damaged ?
                <span className="inline-flex items-center gap-1 text-xs"><Check size={14}/>{t("setup.installed")}</span> :
                action && <button type="button" className="inline-flex items-center gap-1 rounded-md border border-border px-2 py-1.5 text-xs disabled:opacity-50"
                  disabled={blocked || !!catalogueErr || !!catalogueBusy || (status.freeBytes != null && pack.row.downloadBytes > status.freeBytes)}
                  onClick={installPack}>
                  {action === "select" ? t("up08.select") : <><Download size={14}/>{addLabel} · {fmtBytes(pack.row.downloadBytes)}</>}
                </button>}
            </div>
          </div>;
  const updated = new Set(status?.updates?.map(u=>u.id));
  const added = mandatory.filter(c=>!updated.has(c.id));
  const newModels = comps.filter(c=>!mandatory.some(m=>QUANT_GROUP[c.id] && QUANT_GROUP[m.id]===QUANT_GROUP[c.id]) && plan?.added.has(c.id) && c.delivery==="download" && c.requirement!=="required" && !c.installed && c.fitsVram!==false);
  function toggleExtra(id:string) {
    setExtras(prev=>prev.includes(id)?prev.filter(item=>item!==id):
      [...prev.filter(item=>!QUANT_GROUP[id] || QUANT_GROUP[item]!==QUANT_GROUP[id]),id]);
  }
  const modelCard = (c:SetupComponent) => {
    const remote = releases.get(c.id);
    const label = remote?.actions.includes("update") ? t("up08.update") : remote?.actions.includes("select") ? t("up08.select") : addLabel;
    const pct = partPct(c.id);
    const canPick = c.delivery === "download" && !c.installed;
    return (
      <div key={c.id} data-setup-model="" className="rounded-xl border border-[var(--color-border)] bg-[var(--color-surface)] px-3 py-2">
        <div className="flex flex-wrap items-center gap-3">
          {canPick ? (
            <input type="checkbox" checked={sel.has(c.id)} onChange={() => updating ? toggleExtra(c.id) : toggle(c.id)} disabled={(updating && c.requirement==="required") || remote?.busy || blocked || waiting(c.id) || c.fitsVram === false} aria-label={c.name}
              className="w-4 h-4 accent-[var(--color-accent)] shrink-0" />
          ) : (
            <span className={`w-4 h-4 shrink-0 grid place-items-center rounded ${c.installed ? "text-[var(--color-accent)]" : "text-[var(--color-muted)]"}`}>
              {c.installed ? <Check size={16} strokeWidth={3} /> : <X size={14} />}
            </span>
          )}
          <div className="min-w-0 grow basis-44">
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-semibold text-[14px]">{c.name}</span>
              {badge(c.requirement)}
            </div>
            <div className="text-[12px] text-[var(--color-muted)] break-words">{c.purpose}</div>
            {canPick && c.fitsVram === false && <div className="text-[11px] text-[var(--color-warn)]">{t("setup.noVram")}</div>}
            {c.delivery === "external" && c.detail && <div className="mono text-[10.5px] text-[var(--color-muted)] break-words">{c.detail}</div>}
            {pct != null && (
              <div className="mt-1.5 h-1.5 rounded-full bg-[var(--color-surface-2)] overflow-hidden">
                <div className="h-full bg-[var(--color-accent)] transition-[width] duration-200" style={{ width: `${pct}%` }} />
              </div>
            )}
          </div>
          <div className="ml-auto max-w-full text-right">
            {c.delivery === "external" ? (
              c.installed ? <span className="text-[12px] text-[var(--color-accent)]">{t("setup.installed")}</span>
                : <button onClick={() => c.externalUrl && window.open(c.externalUrl, "_blank")}
                    className="inline-flex items-center gap-1 text-[12px] text-[var(--color-accent-2)] hover:underline"><ExternalLink size={13} />{t("setup.openDriver")}</button>
            ) : c.installed ? (
              <span className="text-[12px] text-[var(--color-accent)]">{c.takenFrom ? takenFromLabel(t, c.takenFrom) : t("setup.installed")}</span>
            ) : c.delivery === "bundled" ? (
              <span className="text-[11px] text-[var(--color-muted)] max-w-[120px] inline-block leading-tight">{deliveryNote(c)}</span>
            ) : (
              <div className="flex flex-col items-end gap-1">
                <span className="mono text-[11px] text-[var(--color-muted)]">{totalSize([c])}</span>
                <button onClick={() => download([c.id])} disabled={remote?.busy || blocked || waiting(c.id) || c.fitsVram === false || (status?.freeBytes != null && c.spaceNeeded > status.freeBytes)} aria-label={`${label}: ${c.name}`}
                  className="inline-flex items-center gap-1 px-2 py-1 rounded-md bg-[var(--color-surface-2)] border border-[var(--color-border)] text-[11px] hover:border-[var(--color-accent)] disabled:opacity-40">
                  <Download size={12} />{label}</button>
              </div>
            )}
          </div>
        </div>
      </div>
    );
  };
  const packageRows = (updates:boolean) => remoteModels.filter(c=>releases.get(c.id)?.actions.includes("update")===updates).map(modelCard);
  if (!status && (!statusErr || retrying)) return <InventoryCheck />;

  return (
    <div className="flex min-w-0 min-h-0 flex-1 flex-col overflow-y-auto px-3 sm:px-6 py-5">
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
            {packageRows(true)}
          </section>}
          {!!added.length && <section><h2 className="font-semibold">{t("upgrade.required")}</h2>
            {added.map(c=><div key={c.id} className="flex justify-between gap-3 py-1"><span>{c.name} {badge(c.requirement)}</span><span>{totalSize([c])}</span></div>)}
          </section>}
          {(!!newModels.length || offers.some(row=>!row.actions.includes("update")) || !!languagePicker) && <section className="space-y-2">
            <h2 className="font-semibold">{t("upgrade.features")}</h2>
            {newModels.map(modelCard)}
            {packageRows(false)}
            {languagePicker}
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
          <div className="grid grid-cols-2 sm:grid-cols-3 gap-2 mb-4">
            {plans.filter(([,ids],i)=>plans.findIndex(([,other])=>ids.size===other.size && [...ids].every(id=>other.has(id)))===i).map(([key,ids]) =>
              <button type="button" key={key} disabled={blocked || !ids.size}
                aria-pressed={key === selectedPlan}
                onClick={() => {setPicked(new Set(ids));setCategory("all");setQuery("");}}
                className="rounded-lg border border-border bg-surface p-2.5 text-left text-sm font-semibold aria-pressed:border-accent aria-pressed:bg-[color-mix(in_oklab,var(--color-accent)_12%,var(--color-surface))] disabled:opacity-50">
                {t(`startPlan.${key}`)}
                <span className="block text-xs font-normal text-muted mt-1">{t(`startPlan.${key}Hint`)}</span>
                <span className="block mt-1 text-xs tabular-nums">{totalSize(componentsFor(ids))}</span>
              </button>)}
          </div>
          <div className="flex items-center justify-between gap-2 flex-wrap text-sm">
            <h2 className="font-semibold">{t("startPlan.models")}</h2>
            <div className="flex flex-wrap gap-1" role="group" aria-label={t("startPlan.models")}>
              {[...categories].map(([id,label])=><button type="button" key={id} aria-pressed={current===id}
                onClick={()=>{setCategory(id);setQuery("");}}
                className="rounded-md border border-border px-2 py-1.5 text-xs text-muted hover:text-text aria-pressed:border-accent aria-pressed:bg-accent/10 aria-pressed:text-text">{label}</button>)}
            </div>
          </div>
          {showAll && <input type="search" className="w-full mt-2 rounded-lg border border-border bg-surface px-3 py-2 text-sm" value={query}
            placeholder={t("startPlan.search")} aria-label={t("startPlan.search")} onChange={e=>setQuery(e.target.value)}/>}
          {!visibleRows.length && !showPack && <p role="status" className="text-muted text-sm py-3">{t("startPlan.empty")}</p>}
          <div className="mt-2 space-y-2">
          {languagePicker}
          {visibleRows.map((row) => {
            if (row.kind === "group") {
              const { group, members } = row;
              return (
                <div key={group} className="rounded-xl border border-[var(--color-border)] bg-[var(--color-surface)] px-3 py-2">
                  <div className="flex flex-wrap items-center justify-between gap-1 mb-2">
                    <span className="text-[13px] font-semibold">{GROUP_LABEL[group]} <Hint text={t("setup.quantHint")} /></span>
                  </div>
                  <div className="space-y-0.5">
                    {members.every((m) => m.requirement !== "required" && !m.installed) && (
                      <label className="flex items-center gap-2.5 rounded-lg px-2 py-1.5 cursor-pointer hover:bg-[var(--color-surface-2)]">
                        <input type="radio" name={`grp-${group}`} checked={members.every((m) => !sel.has(m.id))} onChange={() => pickOne(null, group)} disabled={blocked}
                          className="w-4 h-4 accent-[var(--color-accent)] shrink-0" />
                        <span className="text-[13px] text-[var(--color-muted)]">{t("setup.notNeeded")}</span>
                      </label>
                    )}
                    {members.map((c) => {
                      const isDefault = c.requirement !== "optional";
                      const checked = sel.has(c.id);
                      const pct = partPct(c.id);
                      return (
                        <label key={c.id} className={`flex flex-wrap items-center gap-2.5 rounded-lg px-2 py-1.5 ${c.installed ? "" : "cursor-pointer hover:bg-[var(--color-surface-2)]"} ${checked && !c.installed ? "bg-[color-mix(in_oklab,var(--color-accent)_8%,transparent)]" : ""}`}>
                          {c.installed
                            ? <span className="w-4 h-4 shrink-0 grid place-items-center text-[var(--color-accent)]"><Check size={15} strokeWidth={3} /></span>
                            : <input type="radio" name={`grp-${group}`} checked={checked} onChange={() => pickOne(c.id, group)} disabled={blocked || waiting(c.id) || c.delivery !== "download" || c.fitsVram === false} className="w-4 h-4 accent-[var(--color-accent)] shrink-0" />}
                          <div className="min-w-0 grow basis-44">
                            <div className="flex flex-wrap items-center gap-2">
                              <span className="text-[13px]">{c.name}</span>
                              {badge(c.requirement)}
                              {isDefault && <span className="text-xs text-muted">{t("setup.default")}</span>}
                              {c.installed && <span className="min-w-0 max-w-full text-[10px] text-[var(--color-accent)]">{c.takenFrom ? takenFromLabel(t, c.takenFrom) : t("setup.installed")}</span>}
                            </div>
                            {ASR_VARIANT_I18N[c.id] && <Hint text={t(ASR_VARIANT_I18N[c.id].hint)} />}
                            {c.fitsVram === false && !c.installed && <div className="text-[11px] leading-snug text-[var(--color-warn)]">{t("setup.noVram")}</div>}
                            {pct != null && <div className="mt-1 h-1 rounded-full bg-[var(--color-surface-2)] overflow-hidden"><div className="h-full bg-[var(--color-accent)]" style={{ width: `${pct}%` }} /></div>}
                          </div>
                          <span className="ml-auto mono text-[11px] text-[var(--color-muted)]">{totalSize([c])}{c.vram ? ` · ${fmtBytes(c.vram)} VRAM` : ""}</span>
                        </label>
                      );
                    })}
                  </div>
                  {members.every((m) => m.fitsVram === false) && <div className="mt-1 text-[11px] leading-snug text-[var(--color-warn)]">{t("setup.noVramGroup")}</div>}
                </div>
              );
            }
            return modelCard(row.c);
          })}
        </div>
          <section className="mt-5">
            <h2 className="mb-2 text-sm font-semibold">{t("startPlan.keys")} · {t("setup.optional")}</h2>
            <CloudKeyTabs keysOnly onSaved={() => void syncStatus()} />
          </section>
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
            {t("uxcomponents.space", { size: fmtBytes(deficit) })}{" "}
            <button className="underline" onClick={syncStatus}>{t("up08.retry")}</button>
          </p>}
        </div>}
        {status?.ready && !updating && !statusErr && !busy && !live.length && <p role="status" className="mt-3">{t("setup.ready")}</p>}
        {status && <div className="mt-3 text-xs"><p className="mb-2 text-muted">{t("startPlan.space", {size:fmtBytes(selectedSpace)})}</p><ModelsFolder status={status} /></div>}
        <div className="mt-3 flex flex-wrap items-center gap-3">
          {status && (!status.ready || selectedComps.length > 0) && (
            <button onClick={() => download(selectedComps.map((c) => c.id), true)} disabled={blocked || selectedComps.length === 0 || deficit > 0 || selectedComps.some(c => c.fitsVram === false)}
              className="w-full inline-flex justify-center items-center gap-2 px-4 py-2.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-sm font-semibold disabled:opacity-40 hover:brightness-105">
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
            <button disabled={blocked} className="rounded-lg bg-accent px-4 py-2 text-[var(--color-on-accent)]" onClick={finishUpgrade}>{t("upgrade.clean")}</button>}
          {(status?.ready || onFinished) && !blocked && !busy && !live.length && (
            <button onClick={enter}
              className="inline-flex items-center gap-2 px-4 py-2.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-sm font-semibold hover:brightness-105">
              <Check size={16} />{updating && (selectedComps.length || retired.length || offers.length) ? t("upgrade.later") : t("setup.continue")}</button>
          )}
        </div>
        {status && !updating && <div className="mt-4 w-fit text-[13px] leading-5 text-[var(--color-muted)]">
          <HubPrivacyChoices />
          <button type="button" onClick={() => setTelemetryPreview(true)}
            className="mt-1.5 ml-[26px] block text-xs text-[var(--color-accent)] underline decoration-current/40 underline-offset-3 hover:decoration-current">
            {t("hub.what")}
          </button>
        </div>}
        {!updating && !pack && audio?.notice && <div className="mt-2 text-xs text-muted">{t("startPlan.asr")} <Hint text={audio.notice} /><span className="sr-only">{audio.notice}</span></div>}
        </aside></div>
        {!updating && telemetryPreview && <HubTelemetryPreview onClose={() => setTelemetryPreview(false)} />}
      </motion.div>
    </div>
  );
}
