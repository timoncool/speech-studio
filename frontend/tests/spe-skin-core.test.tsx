import { expect, it } from "vitest";
import { startupSkin, roleKeys, contrast, applySkin, classic, modern, readLibrary, saveLibrary, validateSkin } from "../src/lib/skins";
import { paletteNames, presetSkin, importText, exportSkin, themeUrl } from "../src/lib/skinImport";

it.each(paletteNames)("imports and exchanges both modes: %s", name=>{
  const skin=presetSkin(name,modern);
  const other=importText(exportSkin(skin),classic,"test");
  for (const mode of ["light","dark"] as const) {
    for(const key of roleKeys) if(skin[mode].roles?.[key]) expect(other[mode].roles?.[key]).toBe(skin[mode].roles?.[key]);
  }
  expect(other.light.accent).toBe(skin.light.accent);
  expect(other.dark.background).toBe(skin.dark.background);
});
it("keeps the theme preference and does not replace the app",()=>{
  const textarea=document.createElement("textarea");
  document.body.append(textarea);
  textarea.value="draft";
  document.documentElement.dataset.theme="system";
  localStorage.clear();
  expect(readLibrary().active).toBe("Modern");
  saveLibrary({active:"Classic",skins:[]});
  expect(document.documentElement.dataset.skin).toBe("classic");
  applySkin(modern);
  expect(document.documentElement.dataset.theme).toBe("system");
  expect(textarea.isConnected && textarea.value).toBe("draft");
  textarea.remove();
});
it("reads CSS data but never executes commands or imports URLs",()=>{
  const skin=importText('@import "tailwindcss"; @custom-variant dark (&:is(.dark *)); :root {--background:#fff; --primary:oklch(0.3 0 0); --font-sans: Inter, sans-serif; --radius:0.5rem;} .dark {--background:#000;--primary:#fff;}',modern,"Theme");
  expect(skin.light.font).toBe("Inter, sans-serif");
  expect(skin.light.radius).toBe(8);
  expect(themeUrl("pnpm dlx shadcn@latest add https://tweakcn.com/r/themes/abc")).toBe(themeUrl("https://tweakcn.com/themes/abc"));
  expect(()=>themeUrl("https://tweakcn.com.evil.test/themes/abc")).toThrow();
  expect(()=>importText(":root {--background:url(x)} .dark {}",modern,"bad")).toThrow();
  expect(()=>validateSkin({...modern,dark:{...modern.dark,font:"url(x)"}})).toThrow();
  expect(()=>validateSkin({...modern,formatVersion:2})).toThrow();
  expect(()=>validateSkin({...modern,appId:"other"})).toThrow();
  expect(()=>importText("x".repeat(65537),modern,"bad")).toThrow();
});

it.each([modern,classic,...paletteNames.map(name=>presetSkin(name,modern))])("paints readable action labels in both modes: $name",skin=>{
  applySkin(skin);
  const css=document.documentElement.style;
  for (const mode of ["light","dark"] as const) {
    const get=(key:string)=>css.getPropertyValue("--skin-"+mode+"-"+key);
    expect(contrast(get("onAccent"),get("accent"))).toBeGreaterThanOrEqual(4.5);
    expect(contrast(get("onDanger"),get("danger")||(mode==="light"?"#c8344a":"#ff6b6b"))).toBeGreaterThanOrEqual(4.5);
    if(get("sidebar"))expect(contrast(get("role-sidebar-foreground")||get("text"),get("sidebar"))).toBeGreaterThanOrEqual(4.5);
  }
});

it("randomizes only on main startup, never on widget launch, and keeps personal skins",()=>{
  const personal={...modern,name:"Custom"};
  const saved={active:"Modern",skins:[personal]};
  expect(startupSkin(saved,[],false)).toBe(saved);
  const enabled={...saved,random:true};
  expect(startupSkin(enabled,[],true)).toBe(enabled);
  const next=startupSkin(enabled,[presetSkin("Caffeine",modern)],false);
  expect(next.active).not.toBe(saved.active);
  expect(next.skins).toContain(personal);
  expect(next.random).toBe(true);
});
