import { useEscapeLayer } from "../../lib/escape";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import SettingSwitch from "./SettingSwitch";
import { Shuffle, Check, ChevronDown, Download, ExternalLink, Palette as Paint, Trash2, Upload } from "lucide-react";
import { applySkin, selectSkin, builtins, currentSkin, ink, MAX_BYTES, modern, readLibrary, saveLibrary, SKIN_KEY, validateSkin, type Library, type Palette, type Skin } from "../../lib/skins";
import { exportSkin, fetchTheme, importText, paletteNames, choices } from "../../lib/skinImport";
import { savedTheme } from "../../lib/theme";
import "./SkinEditor.css";


const modes = ["light","dark"] as const;
const colors = ["accent","background","text","card","border","muted"] as const;
const metrics = { radius:[0,32,1],spacing:[3,5,.1],tracking:[-.05,.15,.005],shadow:[0,1,.05],blur:[0,80,1] };
const ranges = Object.keys(metrics) as (keyof typeof metrics)[];
const defaults = {radius:12,spacing:4,tracking:0,shadow:.2,blur:24};
function swatches(p: Palette) {
  return <span className="skin-dots" aria-hidden>{[p.accent,p.background,p.text??ink(p.background),p.secondary??p.card??p.background].map((color,i)=><i key={i} style={{background:color}} />)}</span>;
}

export default function SkinEditor() {
  const {t}=useTranslation();
  const [library,setLibrary]=useState(readLibrary);
  const [panel,setPanel]=useState<"list"|"edit"|"import"|null>(null);
  const [mode,setMode]=useState<"light"|"dark">("light");
  const [search,setSearch]=useState("");
  const [input,setInput]=useState("");
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState("");
  const [deleting,setDeleting]=useState(false);
  const [draft,setDraft]=useState<Skin|null>(null);
  const file=useRef<HTMLInputElement>(null);
  const request=useRef<AbortController|null>(null);
  const active=currentSkin(library);
  const shown=draft??active;
  const items=[...builtins,...library.skins];
  const all=[...items.filter(s=>!paletteNames.includes(s.name)),...choices];
  const selected=shown[mode];
  const filtered=all.filter(s=>s.name.toLowerCase().includes(search.trim().toLowerCase()));

  useEffect(()=>{
    const sync=(event:StorageEvent)=>{
      if(event.key===SKIN_KEY||event.key===null){
        setLibrary(readLibrary());setDraft(null);setPanel(null);
      }
    };
    window.addEventListener("storage",sync);
    return ()=>{
      request.current?.abort();
      window.removeEventListener("storage",sync);
      applySkin(currentSkin(readLibrary()));
    };
  },[]);

  const editing=!!draft;
  useEffect(()=>{
    if(!editing)return;
    const root=document.documentElement;
    const before=root.dataset.theme;
    const preference=savedTheme();
    root.dataset.theme=mode;
    return ()=>{ if(savedTheme()!==preference) root.dataset.theme=savedTheme(); else if(before) root.dataset.theme=before; else delete root.dataset.theme; };
  },[mode,editing]);

  function close(){
    request.current?.abort(); setBusy(false);setInput("");setSearch("");setDraft(null);
    setDeleting(false); setPanel(null);setError(""); applySkin(active);
  }
  function commit(next:Library, keepList=false){
    try {
      saveLibrary(next);
      setLibrary(next);setError("");setDeleting(false);
      if (keepList) return;
      setPanel(null);setDraft(null);setSearch("");setInput("");
    } catch { setError(t("skin.storage")); }
  }
  function select(s:Skin){
    commit(selectSkin(library,s,choices), panel==="list");
  }
  function unique(name:string){
    let candidate=name;
    for(let i=2;all.some(s=>s.name===candidate);i++)candidate=name.slice(0,54)+" "+i;
    return candidate;
  }
  function preview(s:Skin){
    setDraft(s);
    try { validateSkin({...s,name:s.name.trim()||"Preview"});applySkin(s);setError(""); }
    catch (e) { setError(t(e instanceof Error&&e.message==="contrast"?"skin.contrast":"skin.invalid")); }
  }
  function edit(s:Skin){
    setMode(document.documentElement.dataset.theme==="dark"||document.documentElement.dataset.theme==="system"&&window.matchMedia?.("(prefers-color-scheme: dark)").matches?"dark":"light");
    setDeleting(false);setPanel("edit");setInput("");
    preview({...s,name:unique(s.name)});
  }
  function change(p:Partial<Palette>){
    const next={...selected,...p};
    if(p.accent)next.onAccent=ink(p.accent);
    preview({...shown,[mode]:next});
  }
  function save(){
    try {
      const s=validateSkin(shown);
      if(all.some(item=>item.name===s.name))return setError(t("skin.exists"));
      select(s);
    } catch { setError(t("skin.invalid")); }
  }
  async function load(source:string|File){
    request.current?.abort();
    const controller=new AbortController();
    request.current=controller;setError("");setBusy(true);
    const timeout=setTimeout(()=>controller.abort("timeout"),15000);
    try{
      let code:string;
      if(typeof source!=="string"){
        if(source.size>MAX_BYTES)throw Error("invalid");
        code=await source.text();
      } else if(!source.trim().startsWith("{")&&!source.includes(":root")&&source.includes("https://")){
        code=await fetchTheme(source,controller.signal);
      } else code=source;
      if(!controller.signal.aborted)edit(importText(code,active,t("skin.custom")));
    }catch(e){
      if(!controller.signal.aborted||controller.signal.reason==="timeout")
        setError(t(e instanceof TypeError||controller.signal.aborted||e instanceof Error&&e.message==="network"?"skin.network":"skin.invalid"));
    }finally{
      clearTimeout(timeout);
      if(controller===request.current)setBusy(false);
    }
  }
  function download(){
    const url=URL.createObjectURL(new Blob([exportSkin(active)],{type:"application/json"}));
    const a=document.createElement("a");
    a.href=url;a.download=active.name.replace(/[^\p{L}\p{N}_ -]/gu,"_")+".json";
    a.click();setTimeout(()=>URL.revokeObjectURL(url),30000);
  }
  const trigger=useRef<HTMLButtonElement>(null);
  useEscapeLayer(()=>{close();trigger.current?.focus();},!!panel||deleting,false);
  const section = useRef<HTMLDivElement>(null);
  useEffect(() => { if (panel) section.current?.scrollIntoView?.({block:"start"}); }, [panel]);
  return <><div ref={section} className="studio-skins" data-settings-part="skin">
    <div className="sk-line">
      <span className="sk-label"><Paint size={16}/>{t("skin.title")}</span>
      <button type="button" ref={trigger} className="sk-current" disabled={!!draft||busy} aria-expanded={panel==="list"} onClick={()=>{close();if(panel!=="list")setPanel("list");}}>
        {swatches(shown[mode])}<b>{shown.name}</b><ChevronDown size={14}/>
      </button>
    </div>
    {(!panel||panel==="list")&&<div className="sk-line">
      <button type="button" onClick={()=>edit(active)}>{t("skin.edit")}</button>
      <button type="button" onClick={()=>{setPanel("import");setDeleting(false);}}><Upload size={14}/>{t("skin.import")}</button>
      <button type="button" onClick={download}><Download size={14}/>{t("skin.export")}</button>
      {library.skins.includes(active)&&!paletteNames.includes(active.name)&&<button type="button" aria-label={t("skin.remove")} onClick={()=>setDeleting(true)}><Trash2 size={14}/></button>}
    </div>}
    {deleting&&<div className="sk-line">
      <strong>{active.name}</strong>
      <button type="button" onClick={()=>commit({...library,active:modern.name,skins:library.skins.filter(s=>s!==active)})}>{t("skin.remove")}</button>
      <button type="button" onClick={close}>{t("skin.cancel")}</button>
    </div>}
    {panel==="list"&&<>
      <input type="search" value={search} placeholder={t("skin.search")} aria-label={t("skin.search")} onChange={e=>setSearch(e.target.value)}/>
      <div className="sk-list">{filtered.map(s=>
        <button type="button" key={s.name} aria-pressed={s.name===active.name} onClick={()=>select(s)}>
          {swatches(s.light)}{swatches(s.dark)}<b>{s.name}</b>{s.name===active.name&&<Check size={15}/>}
        </button>)}{!filtered.length&&<span role="status">{t("skin.empty")}</span>}</div>
      <div className="sk-line"><button type="button" onClick={()=>{close();trigger.current?.focus();}}>{t("skin.done")}</button></div>
    </>}
    {panel==="import"&&<>
      <div className="sk-line">
        <a href="https://tweakcn.com/community" target="_blank" rel="noopener noreferrer">{t("skin.gallery")} <ExternalLink size={12}/></a>
        <a href="https://tweakcn.com/editor/theme" target="_blank" rel="noopener noreferrer">{t("skin.creator")} <ExternalLink size={12}/></a>
      </div>
      <textarea rows={3} maxLength={MAX_BYTES} value={input} aria-label={t("skin.paste")} placeholder={t("skin.paste")} onChange={e=>setInput(e.target.value)}/>
      <input hidden ref={file} type="file" accept=".json,.css" onChange={e=>{const f=e.target.files?.[0];e.target.value="";if(f)void load(f);}}/>
      <div className="sk-line"><button type="button" disabled={busy} onClick={()=>file.current?.click()}>{t("skin.file")}</button>
        <button type="button" onClick={close}>{t("skin.cancel")}</button>
        <button type="button" className="sk-primary" disabled={busy||!input.trim()} onClick={()=>void load(input)}>{t(busy?"skin.loading":"skin.preview")}</button>
      </div>
    </>}
    {panel==="edit"&&draft&&<>
      <div className="sk-grid">{modes.map(m=>{
        const p=draft[m];
        return <button key={m} className="sk-preview" type="button" aria-pressed={mode===m} onClick={()=>setMode(m)}
          style={{background:p.background,color:p.text??ink(p.background),fontFamily:p.font,borderRadius:p.radius}}>
          <b>{t(m==="light"?"prefs.theme_light":"prefs.theme_dark")}</b>
          <span style={{background:p.accent,color:p.onAccent??ink(p.accent),borderRadius:p.radius}}>{t("quick.speak")}</span></button>;
      })}</div>
      <div className="sk-grid">{(["name","author"] as const).map(key=><label key={key}>{t(key==="name"?"skin.name":"skin.author")}
        <input maxLength={64} value={draft[key]} onChange={e=>preview({...draft,[key]:e.target.value})}/></label>)}</div>
      <div className="sk-grid">{colors.map(k=><label key={k} className="sk-color">
        <input type="color" value={selected[k]??(k==="card"?selected.background:ink(selected.background))} onChange={e=>change({[k]:e.target.value})}/>{t(`skin.${k}`)}
      </label>)}</div>
      <label>{t("skin.font")}<input value={selected.font??"Onest, system-ui, sans-serif"} onChange={e=>change({font:e.target.value})}/></label>
      <small>{t("skin.info")}</small>
      <div className="sk-grid">{ranges.map(k=><label key={k}>{t(`skin.${k}`)} · {selected[k]??defaults[k]}
        <input type="range" min={metrics[k][0]} max={metrics[k][1]} step={metrics[k][2]} value={selected[k]??defaults[k]} onChange={e=>change({[k]:Number(e.target.value)})}/>
      </label>)}</div>
      <div className="sk-line sk-actions"><button type="button" onClick={close}>{t("skin.cancel")}</button>
        <button type="button" className="sk-primary" disabled={!draft.name.trim()||!!error} onClick={save}>{t("skin.save")}</button>
      </div>
    </>}
    {error&&<div role="alert">{error}</div>}
  </div>
    {(!panel||panel==="list")&&<SettingSwitch icon={Shuffle} label={t("skin.random")} hint={t("skin.randomHint")} on={!!library.random} onToggle={()=>commit({...library,random:!library.random},panel==="list")} />}
  </>;
}
