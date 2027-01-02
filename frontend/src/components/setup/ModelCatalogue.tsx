import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

// Setup, upgrades and settings share the same sections. Only the offered rows differ.
export function ModelCatalogue<T extends {key:string;title:string}>({
  sections, filters, languagePicker, renderGroups,
}: {
  sections:readonly T[];
  filters?:ReactNode;
  languagePicker?:ReactNode;
  renderGroups:(section:T)=>ReactNode;
}) {
  const {t}=useTranslation();
  return <>
          {filters}
          {sections.map(section=><section key={section.key} aria-label={section.title} className="mt-5 space-y-2">
            <h3 className="flex items-center gap-3 text-base font-bold text-accent">{section.title}</h3>
            {section.key==="asr" && languagePicker}
            {section.key==="mt" && <p className="text-sm text-muted">{t("startPlan.local")}</p>}
            {section.key==="engines" && <p className="text-sm text-muted">{t("startPlan.builds")}</p>}
            {renderGroups(section)}
          </section>)}
  </>;
}

export function FamilyList({children,label}:{children:ReactNode;label?:string}){
  const {t}=useTranslation();
  const ref=useRef<HTMLDivElement>(null);
  const [expanded,setExpanded]=useState(false);
  const [overflow,setOverflow]=useState(false);
  useLayoutEffect(()=>{
    const el=ref.current!;
    const measure=()=>{
      const tags=Array.from(el.children) as HTMLElement[];
      const rows=new Set<number>();
      let limit=0;
      for(const tag of tags){
        rows.add(tag.offsetTop);
        if(rows.size<=3)limit=Math.max(limit,tag.offsetTop+tag.offsetHeight);
        tag.style.visibility=!expanded && rows.size>3?"hidden":"";
      }
      el.style.maxHeight=!expanded && rows.size>3 ? limit+"px":"";
      setOverflow(rows.size>3);
    };
    measure();
    if(typeof ResizeObserver==="undefined")return;
    const observer=new ResizeObserver(measure);
    observer.observe(el);
    return ()=>observer.disconnect();
  },[children,expanded]);
  return <>
    <div ref={ref} role="group" aria-label={label??t("startPlan.families")}
      className="relative flex min-w-0 flex-wrap items-baseline gap-x-3.5 gap-y-1"
      style={expanded?undefined:{overflow:"hidden"}}>
      {children}
    </div>
    {overflow && <button type="button" className="text-xs font-medium text-accent hover:underline" aria-expanded={expanded}
      onClick={()=>setExpanded(!expanded)}>{t(expanded?"startPlan.lessFamilies":"startPlan.moreFamilies")}</button>}
  </>;
}
