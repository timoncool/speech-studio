import type { SetupComponent } from "./api";

type Inventory = { ready: boolean; components?: SetupComponent[]; units?: string[]; changed?:string[]; revision?:number; updating?: boolean;
  retired?: { path:string; size:number }[] };
const key = "speech.componentInventory.v1";
export function detectUpgrade(s: Inventory, saved: string | null) {
  const components = s.components ?? [];
  const current = [...components.map(c=>c.id), ...(s.units ?? []).map(id=>"pkg:"+id)];
  if (s.revision) current.push("rev:"+s.revision);
  let old: unknown;
  try { old = JSON.parse(saved || "null"); } catch { old = null; }
  const previous = new Set<string>(Array.isArray(old) ? old : []);
  const retired = s.retired ?? [];
  const added = new Set(previous.size ? current.filter(id=>!previous.has(id)) : []);
  const newRevision = !!s.revision && previous.size>0 && !previous.has("rev:"+s.revision);
  if(newRevision || s.updating) for(const id of s.changed ?? []) added.add(id);
  const offer = components.some(c=>added.has(c.id) && !c.installed && c.delivery==="download" && c.fitsVram !== false)
    || [...added].some(id=>id.startsWith("pkg:"));
  return { current, added, retired, show:!!s.updating || newRevision || !!retired.length || (previous.size>0 && (!s.ready || offer)) };
}
export type Upgrade = ReturnType<typeof detectUpgrade>;
export function inventoryPlan(s: Inventory) {
  let saved = null;
  try { saved = localStorage.getItem(key); } catch { /* storage disabled */ }
  return detectUpgrade(s,saved);
}
export function rememberPlan(plan?: Upgrade) {
  if (plan?.current.length) {
    try { localStorage.setItem(key,JSON.stringify(plan.current)); } catch { /* storage disabled */ }
  }
}
