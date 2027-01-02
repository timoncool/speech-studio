import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, postCoded } from "../../lib/api";
import { validCandidate, type Candidate } from "../../lib/componentUpdates";
import type { SetupCatalogue } from "../../lib/useSetupStatus";
import { inventoryPlan, type Upgrade } from "../../lib/upgrade";
import FirstRun from "./FirstRun";

let checking: Promise<SetupCatalogue> | undefined;
async function check() {
  return checking ??= postCoded<SetupCatalogue>("/setup/catalogue/check", {offline:false})
    .finally(()=>{checking=undefined;});
}

// A check only stages signed metadata. Never interrupt an editor or replace its active project.
export default function CatalogueNotice() {
  const {t} = useTranslation();
  const [offer,setOffer] = useState<Candidate>();
  const [preview,setPreview] = useState<Upgrade>();
  const [pending,setPending] = useState(false);
  const [failed,setFailed] = useState(false);
  const accepted = useRef("");
  const modal = useRef<HTMLDialogElement>(null);
  useEffect(()=>{
    let alive=true;
    const run=()=>void check().then(result=>{
      const c=result.candidate;
      if (!alive) return;
      if (c && validCandidate(c) && c.revision>result.revision && c.digest!==accepted.current) setOffer(c);
      else if (!c) setOffer(undefined);
    }).catch(()=>{ /* offline: do not block a working installation */ });
    const timer=setTimeout(run,2500);
    const poll=setInterval(run,6*60*60*1000);
    return ()=>{alive=false;clearTimeout(timer);clearInterval(poll);};
  },[]);
  useEffect(()=>{if(preview) modal.current?.showModal?.();},[preview]);
  if (!offer && !preview) return null;
  const review=async()=>{
    if (!offer || pending) return;
    setPending(true);setFailed(false);
    try {
      const {revision,digest}=offer;
      if (accepted.current!==digest) {
        const result=await postCoded<SetupCatalogue>("/setup/catalogue/accept",{revision,digest});
        if(result.digest!==digest || result.revision!==revision) throw Error("catalogue_changed");
        accepted.current=digest;
      }
      const inventory=await api.setupReadiness(true);
      if (inventory.revision!==revision) throw Error("catalogue_changed");
      const next=inventoryPlan(inventory);
      setPreview({...next,show:true});
    } catch {setFailed(true);}
    finally {setPending(false);}
  };
  if (preview) return <dialog ref={modal} className="m-auto h-[88vh] w-[94vw] max-w-[1160px] rounded-xl border border-border bg-background text-text backdrop:bg-black/50"
    onClose={()=>{setPreview(undefined);setOffer(undefined);}}>
    <div className="flex h-full flex-col bg-[var(--color-bg)]">
      <FirstRun plan={preview} onFinished={()=>modal.current?.close()} />
    </div>
  </dialog>;
  return <div role="status" className="flex flex-wrap items-center justify-center gap-3 border-b border-border bg-surface p-2 text-sm">
    {failed?t("upgrade.failed"):t("upgrade.notice")}
    <button disabled={pending} className="font-semibold text-accent underline" onClick={review}>{t("upgrade.review")}</button>
    <button disabled={pending} className="text-muted" onClick={()=>setOffer(undefined)}>{t("upgrade.later")}</button>
  </div>;
}
