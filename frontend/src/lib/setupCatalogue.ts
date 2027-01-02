import classification from "./catalogueFamilies.json";
import audit from "../../../distribution/model-card-audit.json";
import cards from "./modelLanguages.json";
import type { SetupComponent, SetupStatus } from "./api";
import type { Release } from "./componentUpdates";
import { sectionFor } from "./modelSections";
import { modelRoutes } from "./modelRoutes";

type Listing = NonNullable<SetupStatus["listing"]>["items"][string];
const purposes = ["tts","asr","live","text","diar","sep","mt","engines","tools","generation","analysis","alignment","music","notes","video","conversion"];
// Upstream buckets such as "community" describe distribution, not user tasks.
function indexFamilies(groups:Record<string,string[]>) {
  return new Map(Object.entries(groups).flatMap(([name,ids])=>ids.map(id=>[id,name] as const)));
}
const taskByFamily=indexFamilies(classification.taskFamilies);
const seriesByFamily=indexFamilies(classification.series);
const builtInSeries=new Map(Object.entries(classification.services));
const tasks:Record<string,string> = {asr:"asr",vad:"live",live:"live",turn:"live",vc:"conversion",diar:"diar",sep:"sep",llm:"mt",clon:"tts",tts:"tts",s2s:"live",classify:"analysis",align:"alignment",music:"music",sfx:"generation",midi:"notes",wake_word:"live",svc:"conversion",design:"tts"};
const familyOf = (name:string) => name.match(/^(?:Fish Audio|Qwen3[- ]TTS|VoxCPM2|Cohere Transcribe|RUAccent 2|RUAccent|GigaAM|Parakeet|Gemma|Higgs Audio|Mel-Band Roformer|Nemotron|IndexTTS2|Supertonic|Drama|Mat-TTS|Haru|TinyASR)/i)?.[0] ?? name.split(/[ (]/)[0];

export function setupCatalogue(status: SetupStatus | null, groups: Map<string,Release[]>|null|undefined, language:string,revision?:number){
  const info = status?.listing?.revision === revision ? status?.listing?.items : undefined;
  const engines=new Map<string,string>();
  const languages=new Map<string,string[]>(),sources=new Map<string,string>(),variants=new Map<string,string>();
  const byTask = new Map<string,string>();
  for(const route of status && modelRoutes(status) || []) {
    if(route.languages?.length) {
      languages.set(route.model,route.languages);
      for(const p of route.packages) languages.set(p.unitId,route.languages);
    }
    engines.set(route.model,route.engine);
    for(const p of route.packages) if(tasks[route.task]) {byTask.set(p.unitId,tasks[route.task]);engines.set(p.unitId,route.engine);}
  }
  const meta = (id:string):Listing=>info && Object.hasOwn(info,id)?info[id]:{};
  const translated=(text?:Record<string,string>)=>text?.[language] || text?.[language.split("-")[0]] || text?.en;
  const dates=new Map<string,{value:string;release:boolean}>();
  const descriptions=new Map<string,string>();
  const categories=new Map<string,string>(),families=new Map<string,string>();
  const items = new Map<string,SetupComponent>();
  const releases = new Map<string,Release>();
  function register(c:SetupComponent,unit:string,release?:Release) {
    const detail=meta(unit);
    if(detail.hidden && c.requirement!=="required" && !c.installed) return;
    const extra=status?.inventory?.[unit];
    if(extra) engines.set(unit,extra.engine);
    const alias=unit.replace(/^asr-gguf-/,"").replace(/^parakeet.*/,"parakeet-v3").replace(/^index_tts2_.*/,"index_tts2").replace(/^supertonic3/,"supertonic").replace(/^higgs-.*/,"higgs").replace(/^qwen3-tts-ru-stress/,"qwen3-tts-ru").replace(/^qwen3-tts-(?!ru$).*/,"qwen3-tts");
    const card=extra?.family==="fish_drama3"||unit==="drama3"?"fishaudio/drama-3":
      extra?.family==="fish_audio"||unit==="fish-audio"?"fishaudio/s2-pro":
      extra?.family==="higgs_audio_tts"||alias==="higgs"?"bosonai/higgs-tts-3-4b":
      unit.startsWith("weights-auk_flash_")?"tencent/AuK-Flash":undefined;
    const auditKey=extra?.family ?? (unit==="drama3"?"fish_drama3":unit==="fish-audio"?"fish_audio":alias==="higgs"?"higgs_audio_tts":
      unit.startsWith("cohere-transcribe-2.0")?"cohere_asr2":unit==="parakeet"?"parakeet_tdt":unit==="audio8"?"audio8_tts":unit==="qwen3-tts"||unit==="qwen3-tts-q8_0"?"qwen3_tts":alias);
    const differentEdition=/^weights-(?:orukeet_|gigaam_multilingual|auk_flash_|fish_drama3_small_|qwen3_tts_(?!1_7b_base))/.test(unit);
    const record=!differentEdition && Object.hasOwn(audit,auditKey)?audit[auditKey as keyof typeof audit]:undefined;
    const dated: {releaseDate?:string;publishedAt?:string;source?:string|null}|undefined=record;
    const releaseDate=detail.release_date || (!detail.published_at && dated?.releaseDate);
    const value=releaseDate || detail.published_at || dated?.publishedAt;
    if(value && /^\d{4}-\d{2}-\d{2}$/.test(value) && Number.isFinite(Date.parse(value)) && new Date(value).toISOString().slice(0,10)===value) {
      dates.set(c.id,{value,release:!!releaseDate});
    }
    const familyKey="family:"+extra?.family;
    const familyCodes=Object.hasOwn(cards,familyKey)?cards[familyKey as keyof typeof cards]:undefined;
    const available=detail.languages?.length?detail.languages:card?cards[card]:
      (extra?.family==="cohere_asr2"||unit.startsWith("cohere-transcribe"))?["ar","zh","nl","en","fr","de","el","it","ja","ko","pl","pt","es","vi"]:
      familyCodes??(record?.languages.length?record.languages:undefined)??
      languages.get(unit)??languages.get(alias)??extra?.languages??(unit==="mat-tts-v3"?["ru"]:[]);
    const repo=extra?.source.split("huggingface.co/")[1];
    const listed=repo && Object.hasOwn(cards,repo)?cards[repo as keyof typeof cards]:[];
    const codes=available.filter(code=>/^[a-z]{2,3}(-[a-zA-Z]{2,4})?$/.test(code));
    if(codes.length||listed.length) languages.set(c.id,codes.length?codes:listed);
    else languages.delete(c.id);
    const dramaFile=unit.startsWith("weights-fish_drama3_")?extra?.source:unit==="drama3"?"https://huggingface.co/apiplant/drama-q4":undefined;
    const source=dramaFile?dramaFile:card?"https://huggingface.co/"+card:record?.source||c.source||release?.source||extra?.source||groups?.get(unit)?.find(r=>r.source)?.source;
    if(source && /^https:\/\/huggingface\.co\/[\w.-]+\/[\w.-]+$/.test(source)) sources.set(c.id,source);
    if(detail.variant_group) variants.set(c.id,"listed:"+detail.variant_group);
    else if(extra && extra.engine==="audio.cpp") variants.set(c.id,"audio.cpp:"+extra.family);
    const name=translated(detail.title)||c.name;
    const purpose=translated(detail.purpose)||c.purpose;
    const category = release?.kind==="engine" ? "engines" :
      detail.section && purposes.includes(detail.section) ? detail.section :
      extra ? taskByFamily.get(extra.family) ?? ({tts:"tts",asr:"asr",speech_analysis:"diar",voice_conversion:"conversion",audio_generation:"generation",audio_tools:"sep"} as Record<string,string>)[extra.category]??byTask.get(unit)??"tools" :
      /^(wespeaker|nemotron_3_diar)/.test(unit) ? "diar" :
      /^(cohere-transcribe|nemotron-labs-unified-asr)/.test(unit) ? "asr":
      /^(haru|voice-gate|wake-word|smart-turn|tcpp_sava)/.test(unit) ? "live" :
      unit==="ytdlp" || unit==="nvidia-driver" ? "tools" : unit==="voxcpm2-training-q8" ? "tts" : byTask.get(unit) || sectionFor(unit);
    if(translated(detail.purpose)) descriptions.set(c.id,purpose);
    else if(record && language.startsWith("ru") && extra && !["fish_drama3","fish_audio","auk","cohere_asr2"].includes(extra.family) && record.purpose.ru) descriptions.set(c.id,record.purpose.ru);
    categories.set(c.id,category);
    families.set(c.id, detail.family || builtInSeries.get(unit) || (extra && seriesByFamily.get(extra.family)) || (extra && (/^(fish_|higgs_|cohere_|qwen3_tts|voxcpm)/.test(extra.family)?familyOf(extra.title):extra.title)) || (unit.startsWith("roformer")?seriesByFamily.get("mel_band_roformer")!:unit.startsWith("qwen3-tts")?"Qwen3-TTS":unit.startsWith("voxcpm")?"VoxCPM2":unit.startsWith("ruaccent2")?"RUAccent 2":familyOf(name)));
    items.set(c.id,{...c,name,purpose});
    if(release) releases.set(c.id,release);
  }
  const known = new Set(status?.components.map(c=>c.id));
  for(const c of status?.components ?? []) register(c,c.id);
  const newest = new Map<string,Release>();
  for (const rows of groups?.values() ?? []) for (const row of rows) {
    if(!["engine","model"].includes(row.kind) || row.held && !row.installedReleaseId) continue;
    if(row.kind==="model" && (known.has(row.unitId) && !meta(row.unitId).variant_group && !row.actions.includes("update") ||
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
          dep.unitId===base.unitId && dep.releaseId!==base.releaseId && base.backend===row.backend && (base.order??0)>(row.order??0)))) continue;
    const id=JSON.stringify([row.unitId,row.releaseId,row.variant]);
    const [label,...description]=(translated(row.label) || row.label.en).split(/\s+·\s+/);
    const engine=row.kind==="engine";
    const installed=row.installedReleaseId===row.releaseId && !row.actions.includes("select");
    const platform=[row.os==="windows"?"Windows":row.os==="macos"?"macOS":row.os==="linux"?"Linux":row.os,row.arch==="x86_64"?"x64":row.arch].filter(Boolean).join(" ");
    const device=row.backend.toUpperCase().replace(/^CUDA(\d+)/,"CUDA $1").replace("VULKAN","Vulkan");
    const purpose=engine ? [platform,device.startsWith("CUDA")?"NVIDIA":device==="METAL"?"Apple":device==="Vulkan"?"AMD · Intel · NVIDIA":""].filter(Boolean).join(" · ") : description.join(" · ");
    register({id,name:engine?label+" · "+device:label,purpose,requirement:"optional",delivery:"download",size:row.downloadBytes,spaceNeeded:row.downloadBytes,bytesOnDisk:0,missing:[],installed},row.unitId,row);
  }
  return {dates,languages,sources,variants,engines,descriptions,components:[...items.values()],releases,category:(c:SetupComponent)=>categories.get(c.id)??sectionFor(c.id),family:(c:SetupComponent)=>families.get(c.id)??c.name};
}
