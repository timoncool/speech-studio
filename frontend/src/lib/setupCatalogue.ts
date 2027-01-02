import type { SetupComponent, SetupStatus } from "./api";
import type { Release } from "./componentUpdates";
import { sectionFor } from "./modelSections";
import { modelRoutes } from "./modelRoutes";

type Listing = NonNullable<SetupStatus["listing"]>["items"][string];
const purposes = ["tts","asr","live","text","diar","sep","mt","engines"];
const tasks:Record<string,string> = {asr:"asr",vad:"live",live:"live",turn:"live",vc:"tts",diar:"diar",sep:"sep",llm:"mt",clon:"tts",tts:"tts",s2s:"live"};
const familyOf = (name:string) => name.match(/^(?:Fish Audio|Qwen3[- ]TTS|VoxCPM2|Cohere Transcribe|RUAccent 2|RUAccent|GigaAM|Parakeet|Gemma|Higgs Audio|Mel-Band Roformer|Nemotron|IndexTTS2|Supertonic|Drama|Mat-TTS|Haru|TinyASR)/i)?.[0] ?? name.split(/[ (]/)[0];

export function setupCatalogue(status: SetupStatus | null, groups: Map<string,Release[]>|null|undefined, language:string,revision?:number){
  const info = status?.listing?.revision === revision ? status?.listing?.items : undefined;
  const engines=new Map<string,string>();
  const byTask = new Map<string,string>();
  for(const route of status && modelRoutes(status) || []) {
    engines.set(route.model,route.engine);
    for(const p of route.packages) if(tasks[route.task]) {byTask.set(p.unitId,tasks[route.task]);engines.set(p.unitId,route.engine);}
  }
  const meta = (id:string):Listing=>info && Object.hasOwn(info,id)?info[id]:{};
  const translated=(text?:Record<string,string>)=>text?.[language] || text?.[language.split("-")[0]] || text?.en;
  const descriptions=new Map<string,string>();
  const categories=new Map<string,string>(),families=new Map<string,string>();
  const items = new Map<string,SetupComponent>();
  const releases = new Map<string,Release>();
  function register(c:SetupComponent,unit:string,release?:Release) {
    const detail=meta(unit);
    if(detail.hidden && c.requirement!=="required" && !c.installed) return;
    const name=translated(detail.title)||c.name;
    const purpose=translated(detail.purpose)||c.purpose;
    const category = release?.kind==="engine" ? "engines" :
      detail.section && purposes.includes(detail.section) ? detail.section :
      /^(wespeaker|nemotron_3_diar|mat-tts-v3-campplus)/.test(unit) ? "diar" :
      /^(cohere-transcribe|nemotron-labs-unified-asr)/.test(unit) ? "asr":
      /^(haru|voice-gate|wake-word|smart-turn|tcpp_sava)/.test(unit) ? "live" :
      unit==="ytdlp" ? "asr" : unit==="nvidia-driver" ? "engines" : unit==="voxcpm2-training-q8" ? "tts" : byTask.get(unit) || sectionFor(unit);
    if(translated(detail.purpose)) descriptions.set(c.id,purpose);
    categories.set(c.id,category);
    families.set(c.id, detail.family || (unit.startsWith("qwen3-tts")?"Qwen3-TTS":unit.startsWith("voxcpm")?"VoxCPM2":unit.startsWith("ruaccent2")?"RUAccent 2":familyOf(name)));
    items.set(c.id,{...c,name,purpose});
    if(release) releases.set(c.id,release);
  }
  const known = new Set(status?.components.map(c=>c.id));
  for(const c of status?.components ?? []) register(c,c.id);
  const newest = new Map<string,Release>();
  for (const rows of groups?.values() ?? []) for (const row of rows) {
    if(!["engine","model"].includes(row.kind) || row.held && !row.installedReleaseId) continue;
    if(row.kind==="model" && (known.has(row.unitId) && !row.actions.includes("update") ||
      /^tinyasr-/.test(row.unitId) && !row.actions.includes("update") ||
      /(-mmproj$|-codec$|^ruaccent2-(small|medium|large|stress-big|stress-small)-)/.test(row.unitId))) continue;
    if(row.installedReleaseId!==row.releaseId && !row.actions.some(a=>["install","update","repair","select"].includes(a))) continue;
    const key=JSON.stringify([row.unitId,row.backend,row.variant]);
    const prev=newest.get(key);
    if(!prev || (row.order??0)>(prev.order??0)) newest.set(key,row);
  }
  for (const row of newest.values()){
    // A separate acceleration add-on and a newer self-contained build are one device choice.
    if (row.kind==="engine" && !row.installedReleaseId && !row.actions.includes("update") &&
        row.dependencies?.some(dep=>[...newest.values()].some(base=>base.kind==="engine" &&
          dep.unitId===base.unitId && base.backend===row.backend && (base.order??0)>(row.order??0)))) continue;
    const id=JSON.stringify([row.unitId,row.releaseId,row.variant]);
    const [label,...description]=(translated(row.label) || row.label.en).split(/\s+·\s+/);
    const engine=row.kind==="engine";
    const installed=row.installedReleaseId===row.releaseId && !row.actions.includes("select");
    const platform=[row.os==="windows"?"Windows":row.os==="macos"?"macOS":row.os==="linux"?"Linux":row.os,row.arch==="x86_64"?"x64":row.arch].filter(Boolean).join(" ");
    const device=row.backend.toUpperCase().replace(/^CUDA(\d+)/,"CUDA $1").replace("VULKAN","Vulkan");
    const purpose=engine ? [platform,device.startsWith("CUDA")?"NVIDIA":device==="METAL"?"Apple":device==="Vulkan"?"AMD · Intel · NVIDIA":""].filter(Boolean).join(" · ") : description.join(" · ");
    register({id,name:engine?label+" · "+device:label,purpose,requirement:"optional",delivery:"download",size:row.downloadBytes,spaceNeeded:row.downloadBytes,bytesOnDisk:0,missing:[],installed},row.unitId,row);
  }
  return {engines,descriptions,components:[...items.values()],releases,category:(c:SetupComponent)=>categories.get(c.id)??sectionFor(c.id),family:(c:SetupComponent)=>families.get(c.id)??c.name};
}
