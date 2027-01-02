import { wcagContrast, wcagLuminance } from "culori";

export const SKIN_KEY = "speech-studio:skin";
export const MAX_BYTES = 65536;
export const roleKeys = ["card-foreground","popover-foreground","secondary","secondary-foreground","accent","accent-foreground","destructive-foreground","sidebar-foreground","sidebar-primary","sidebar-primary-foreground","sidebar-accent","sidebar-accent-foreground","sidebar-border","sidebar-ring","chart-1","chart-2","chart-3","chart-4","chart-5"] as const;
export type RoleColors = Partial<Record<typeof roleKeys[number], string>>;
export type Palette = { roles?: RoleColors; font?: string; mono?: string; serif?: string; radius?: number; tracking?: number; spacing?: number; shadow?: number; blur?: number; x?: number; y?: number; spread?: number; shade?: string; ring?: string; danger?: string; input?: string; sidebar?: string; accent: string; background: string; text?: string; muted?: string; card?: string; overlay?: string; secondary?: string; border?: string; onAccent?: string };
export type Skin = {
  appId: "speech-studio"; formatVersion: 1; name: string; author: string;
  light: Palette; dark: Palette;
};
export const modern: Skin = {
  appId: "speech-studio", formatVersion: 1, name: "Modern", author: "",
  light: { accent: "#1849df", background: "#f6f8fe" },
  dark: { accent: "#85a7ff", background: "#0d1019" },
};
export const classic: Skin = {
  ...modern, name: "Classic",
  light: { accent: "#0273b0", background: "#f3f5f8", text:"#151b23", card:"#ffffff", secondary:"#edf0f4", overlay:"#ffffff", muted:"#586272", border:"#d5dbe3", onAccent:"#ffffff", ring:"#3d55c4",danger:"#c8344a",radius:8,shadow:.18,y:24,blur:60,shade:"#0f172a" },
  dark: { accent: "#4cc2ff", background: "#090c11", text:"#e6ebf2", card:"#0f131a", secondary:"#161b24", overlay:"#1e2430", muted:"#8892a3", border:"#222a36", onAccent:"#041019", ring:"#a5b8ff", danger:"#ff6b6b", radius:8,shadow:.55,y:24,blur:70,shade:"#000000" },
};
export const builtins = [modern, classic];
export type Library = { random?: boolean; active: string; skins: Skin[] };
export function currentSkin(lib: Library) {
  return [...builtins, ...lib.skins].find(s => s.name === lib.active) ?? modern;
}
function check(valid: unknown, reason = "invalid"): asserts valid {
  if (!valid) throw new Error(reason);
}
function fields(value: unknown, keys: string[]): asserts value is Record<string, unknown> {
  check(value && typeof value === "object" && !Array.isArray(value) && Object.keys(value).every(k => keys.includes(k)));
}
function label(v: unknown) {
  check(typeof v === "string" && v.length <= 64 && !/[\p{Cc}\p{Cf}<>]/u.test(v));
  return v.trim();
}
export const lightness = wcagLuminance;
export const contrast = wcagContrast;
export function ink(bg: string) {
  return lightness(bg) > .179 ? "#000000" : "#ffffff";
}
function palette(raw: unknown, mode: "light" | "dark"): Palette {
  const extras = ["text","muted","card","overlay","secondary","border","onAccent","shade","ring","danger","input","sidebar"];
  const ranges = { radius:[0,32], tracking:[-.05,.15], spacing:[3,5], shadow:[0,1], blur:[0,80], x:[-40,40], y:[-40,40], spread:[-40,40] };
  fields(raw, ["accent","background","roles",...extras,"font","mono","serif",...Object.keys(ranges)]);
  const { accent, background = modern[mode].background } = raw;
  const color = (v: unknown): v is string => typeof v === "string" && /^#[\da-f]{6}$/i.test(v);
  check(color(accent) && color(background));
  const result: Palette = { accent, background };
  if (raw.roles !== undefined) {
    fields(raw.roles, [...roleKeys]);
    check(Object.values(raw.roles).every(color));
    result.roles = { ...raw.roles };
  }
  for (const key of extras) if (key in raw) {
    check(color(raw[key]));
    Object.assign(result, { [key]: raw[key] });
  }
  for (const k of ["font","mono","serif"] as const) {
    const v=raw[k];
    if (v !== undefined) {
      check(typeof v==="string" && /^[\p{L}\p{N} '"_,.-]{1,250}$/u.test(v));
      result[k]=v;
    }
  }
  for (const [k,[min,max]] of Object.entries(ranges)) {
    if (!(k in raw)) continue;
    const v=raw[k];
    check(typeof v==="number" && v>=min && v<=max);
    Object.assign(result,{[k]:v});
  }
  const text = result.text ?? (mode === "light" ? "#151b23" : "#e6ebf2");
  for (const surface of [background,result.card,result.secondary,result.overlay]) {
    if (surface) check(contrast(text,surface) >= 4.5, "contrast");
  }
  check(contrast(accent,background) >= 3 && contrast(accent, result.onAccent ?? ink(accent)) >= 4.5, "contrast");
  return result;
}
export function validateSkin(raw: unknown): Skin {
  fields(raw, Object.keys(modern));
  check(raw.appId === modern.appId, "foreign");
  check(raw.formatVersion === 1, "version");
  const name = label(raw.name);
  check(name, "name");
  return { appId: modern.appId, formatVersion: 1, name, author: label(raw.author ?? ""),
    light: palette(raw.light, "light"), dark: palette(raw.dark, "dark"),
      };
}
export function parseSkin(text: string) {
  check(new TextEncoder().encode(text).length <= MAX_BYTES);
  return validateSkin(JSON.parse(text));
}
export function readLibrary(): Library {
  try {
    const value = localStorage.getItem(SKIN_KEY);
    if (!value) return { active: modern.name, skins: [] };
    const lib = JSON.parse(value);
    check(Array.isArray(lib.skins));
    const skins = lib.skins.map(validateSkin);
    check(new Set([...builtins,...skins].map(s => s.name)).size === skins.length+2);
    check([...builtins,...skins].some(s => s.name === lib.active));
    return { active: lib.active, skins, random: lib.random === true };
  } catch (error) {
    console.error("Could not read skins", error);
    return { active: classic.name, skins: [] };
  }
}
export function applySkin(skin: Skin) {
  const root = document.documentElement;
  root.dataset.skin = skin === classic ? "classic" : skin === modern ? "modern" : "custom";
  for (const mode of ["light","dark"] as const) {
    const p = skin[mode], prefix = "--skin-"+mode+"-";
    const danger = p.danger ?? (mode==="light"?"#c8344a":"#ff6b6b");
    const dangerText = p.roles?.["destructive-foreground"];
    for (const key of roleKeys) {
      const value=p.roles?.[key];
      if(value) root.style.setProperty(prefix+"role-"+key,value);
      else root.style.removeProperty(prefix+"role-"+key);
    }
    const tokens = {
      ...p, onAccent:p.onAccent??ink(p.accent),
      onDanger:dangerText && contrast(dangerText,danger)>=4.5 ? dangerText : ink(danger), radius:(p.radius??12)+"px",
      tracking:(p.tracking??0)+"em", spacing:(p.spacing??4)+"px",
      shadow:[p.x??0,p.y??8,p.blur??24,p.spread??0].map(v=>v+"px").join(" ")+
        " color-mix(in srgb, "+(p.shade??"#000000")+" "+Math.round(100*(p.shadow??.2))+"%, transparent)",
    };
    for (const k of ["accent","background","onAccent","text","muted","card","overlay","secondary","border","ring","danger","onDanger","input","sidebar","font","mono","serif","radius","spacing","tracking","shadow"] as const) {
      const value=tokens[k];
      if(value) root.style.setProperty(prefix+k,value);
      else root.style.removeProperty(prefix+k);
    }
  }
}
export function saveLibrary(lib: Library) {
  localStorage.setItem(SKIN_KEY, JSON.stringify(lib));
  applySkin(currentSkin(lib));
}
export function selectSkin(lib: Library, skin: Skin, presets: readonly Skin[]): Library {
  const personal = lib.skins.filter(item=>!presets.some(p=>p.name===item.name));
  const skins = builtins.includes(skin) || personal.includes(skin) ? personal : [...personal,skin];
  return { ...lib, active:skin.name, skins };
}

export function startupSkin(lib: Library, presets: readonly Skin[], widget: boolean) {
  if (!lib.random || widget) return lib;
  const pool = [...builtins,...presets,...lib.skins.filter(s=>!presets.some(p=>s.name===p.name))]
    .filter(s=>s.name!==lib.active);
  return selectSkin(lib,pool[Math.floor(Math.random()*pool.length)],presets);
}

export function installSkins(presets: readonly Skin[] = [], widget=false) {
  const sync = () => applySkin(currentSkin(readLibrary()));
  const library=readLibrary();
  const initial=startupSkin(library,presets,widget);
  if (initial===library) applySkin(currentSkin(library));
  else {
    try { saveLibrary(initial); }
    catch(error) { console.error("Could not save startup skin",error);applySkin(currentSkin(library)); }
  }
  window.addEventListener("storage", event => {
    if (event.key === SKIN_KEY || event.key === null) sync();
  });
}
