import { formatHex, parse, interpolate } from "culori";
import presets from "./tweakcn.json";
import { modern, roleKeys, type RoleColors, contrast, ink, MAX_BYTES, parseSkin, validateSkin, type Palette, type Skin } from "./skins";

function color(value: unknown) {
  if (typeof value !== "string" || value.length > 128) throw Error("invalid");
  const s=value.trim();
  const parsed=parse(/^[\d.]+\s+[\d.]+%\s+[\d.]+%$/.test(s) ? "hsl("+s+")" : s);
  if (!parsed || Object.values(parsed).some(v=>typeof v==="number"&&!Number.isFinite(v))) throw Error("invalid");
  return formatHex(parsed);
}

function readable(fg: string, base: string[], min = 4.5) {
  const blend = interpolate([fg, ink(base[0])],"rgb");
  for (let i=0;i<=100;i++) {
    const value = formatHex(blend(i/100));
    if (base.every(bg=>contrast(value,bg)>=min)) return value;
  }
  throw Error("contrast");
}
function adapt(p: Record<string,unknown>): Palette {
  const background=color(p.background), card=color(p.card??background), overlay=color(p.popover??card);
  const secondary=color(p.muted??p.secondary??card);
  const roles: RoleColors = {};
  for (const key of roleKeys) if (p[key]!=null) roles[key]=color(p[key]);
  const base=[background,card,overlay,secondary];
  const text=readable(color(p.foreground??ink(background)),base);
  const accent=readable(color(p.primary),base);
  const sidebar=color(p.sidebar??card);
  for (const [key,bg] of [
    ["card-foreground",card],["popover-foreground",overlay],["secondary-foreground",roles.secondary??secondary],
    ["accent-foreground",roles.accent??secondary],["sidebar-foreground",sidebar],
    ["sidebar-primary-foreground",roles["sidebar-primary"]??accent],
    ["sidebar-accent-foreground",roles["sidebar-accent"]??secondary],
  ] as const) roles[key]=readable(roles[key]??text,[bg]);
  const dim=(v:unknown,def:number,min:number,max:number,unit=1)=>{
    if(typeof v!=="string"||! /^-?[\d.]+(rem|px|em)?$/.test(v))return def;
    const num=parseFloat(v)*(v.endsWith("rem")?16:v.endsWith("px")?1:unit);
    return Number.isFinite(num)?Math.max(min,Math.min(max,num)):def;
  };
  const font=(key:string)=>{
    const v=p[key];
    return typeof v==="string"&&/^[\p{L}\p{N} '"_,.-]{1,250}$/u.test(v)?v:undefined;
  };
  return {
      font:font("font-sans"),mono:font("font-mono"),serif:font("font-serif"),
      radius:dim(p.radius,8,0,32),spacing:dim(p.spacing,4,3,5),
      tracking:dim(p["letter-spacing"]??p["tracking-normal"],0,-.05,.15),
      x:dim(p["shadow-offset-x"],0,-40,40),y:dim(p["shadow-offset-y"],4,-40,40),
      shadow:dim(p["shadow-opacity"],.15,0,1),blur:dim(p["shadow-blur"],14,0,80),
      spread:dim(p["shadow-spread"],0,-40,40),shade:color(p["shadow-color"]??"#000000"),
      ring:readable(color(p.ring??accent),base,3),danger:readable(color(p.destructive??"#df3434"),base),
      roles,sidebar,input:color(p.input??p.border??card),
    background, card, secondary, overlay, text, accent,
    border:color(p.border??p.secondary??text), muted:readable(color(p["muted-foreground"]??text),base),
    onAccent:readable(color(p["primary-foreground"]??ink(accent)),[accent]) };
}
export const paletteNames = ["Default",...Object.keys(presets).sort()];
export function presetSkin(name: string, base: Skin) {
  if(name==="Default") return {...base,name,author:"",light:{accent:"#171717",background:"#ffffff",text:"#0a0a0a",radius:10},dark:{accent:"#fafafa",background:"#0a0a0a",text:"#fafafa",radius:10}};
  const p = presets[name as keyof typeof presets];
  return validateSkin({...base, name, author:"", light:adapt(p.light), dark:adapt(p.dark)});
}
export const choices = paletteNames.map(name => presetSkin(name, modern));
export function themeUrl(input: string) {
  const token = input.trim().split(/\s+/).find(v=>v.startsWith("https://tweakcn.com/"));
  if (!token) throw Error("invalid");
  const url=new URL(token);
  const match=/^\/(?:r\/)?themes\/([\w-]{1,128})(?:\.json)?\/?$/.exec(url.pathname);
  if (!match || url.origin!=="https://tweakcn.com") throw Error("invalid");
  return "https://tweakcn.com/r/themes/"+match[1];
}
function cssTheme(css: string) {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(css.replace(/@(?:import|custom-variant)\s+[^;{}]*;/gi, ""));
  const light: Record<string,string> = {}, dark: Record<string,string> = {};
  for (const rule of Array.from(sheet.cssRules)) {
    if (!(rule instanceof CSSStyleRule)) continue;
    const dest = rule.selectorText === ":root" ? light : rule.selectorText === ".dark" ? dark : null;
    if (!dest) continue;
    for (let i=0; i<rule.style.length; i++) {
      const name=rule.style.item(i);
      if (/^--[a-z][a-z0-9-]*$/.test(name)) dest[name.slice(2)]=rule.style.getPropertyValue(name).trim();
    }
  }
  if (!dark.background || !light.background) throw Error("invalid");
  return {cssVars:{light,dark:{...light,...dark}}};
}
export function importText(input:string,base:Skin, fallbackName:string) {
  const text=input.trim();
  if (new TextEncoder().encode(text).length>MAX_BYTES) throw Error("invalid");
  const data=text.startsWith("{") ? JSON.parse(text) : cssTheme(text);
  if (!data?.cssVars || data.appId) return parseSkin(text);
  const {light,dark,theme}=data.cssVars;
  if (!light || !dark) throw Error("invalid");
  return validateSkin({...base, name:data.name || fallbackName, author:data.author||"",
    light:adapt({...theme,...light}),dark:adapt({...theme,...dark})});
}
export async function fetchTheme(input:string,signal:AbortSignal) {
  const response=await fetch(themeUrl(input),{signal,credentials:"omit",redirect:"error",referrerPolicy:"no-referrer"});
  if (!response.ok || !response.body || Number(response.headers.get("content-length"))>MAX_BYTES) throw Error("network");
  const reader=response.body.getReader(), decoder=new TextDecoder();
  let text="", size=0;
  for (;;) {
    const {done,value}=await reader.read();
    if (done) return text+decoder.decode();
    size+=value.length;
    if (size>MAX_BYTES) { await reader.cancel(); throw Error("invalid"); }
    text+=decoder.decode(value,{stream:true});
  }
}
function registryPalette(p:Palette) {
  return {
    background:p.background, foreground:p.text??ink(p.background), primary:p.accent,
    "primary-foreground":p.onAccent??ink(p.accent), card:p.card??p.background,
    popover:p.overlay??p.card??p.background, secondary:p.secondary??p.background,
    ...p.roles, muted:p.secondary??p.background,"muted-foreground":p.muted,border:p.border,
    ring:p.ring,destructive:p.danger,sidebar:p.sidebar,input:p.input,
    "font-sans":p.font??"Onest, system-ui, sans-serif","font-mono":p.mono??"JetBrains Mono, monospace",
    "font-serif":p.serif??"Georgia, serif",radius:(p.radius??12)/16+"rem",
    spacing:(p.spacing??4)/16+"rem","letter-spacing":(p.tracking??0)+"em",
    "shadow-offset-x":(p.x??0)+"px","shadow-offset-y":(p.y??8)+"px",
    "shadow-color":p.shade??"#000000","shadow-opacity":String(p.shadow??.2),
    "shadow-blur":(p.blur??24)+"px","shadow-spread":(p.spread??0)+"px",
  };
}
export function exportSkin(skin:Skin) {
  const {name,author,light,dark}=validateSkin(skin);
  return JSON.stringify({$schema:"https://ui.shadcn.com/schema/registry-item.json",name,
    type:"registry:theme",author:author||undefined,cssVars:{theme:{},light:registryPalette(light),dark:registryPalette(dark)}},null,2);
}
