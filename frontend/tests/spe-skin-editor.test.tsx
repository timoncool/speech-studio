import {act} from "react";
import {beforeEach, expect, it, vi} from "vitest";
import {mount} from "./support/mounted";
import SkinEditor from "../src/components/settings/SkinEditor";
import {readLibrary, currentSkin} from "../src/lib/skins";
import {exportSkin, importText} from "../src/lib/skinImport";
vi.mock("react-i18next",()=>({useTranslation:()=>({t:(key:string)=>key})}));
beforeEach(()=>{
  Object.assign(globalThis,{IS_REACT_ACT_ENVIRONMENT:true});
  localStorage.clear();
  document.documentElement.dataset.theme="system";
});
async function editor(){
  const {container,unmount}=await mount(<SkinEditor/>);
  const click=async (text:string)=> {
    const button=Array.from(container.querySelectorAll("button")).find(b=>b.textContent?.includes(text))!;
    expect(button?.disabled).toBe(false);
    await act(async()=>button.click());
  };
  return {container,unmount,click};
}
it("changes a skin, previews, cancels, saves a new variant and removes it",async()=>{
  const {click,unmount}=await editor();
  await click("Modern");
  await click("Starry Night");
  expect(readLibrary().active).toBe("Starry Night");
  await click("skin.edit");
  await click("prefs.theme_dark");
  expect(document.documentElement.dataset.theme).toBe("dark");
  await click("skin.cancel");
  expect(document.documentElement.dataset.theme).toBe("system");
  await click("skin.edit");
  await click("skin.save");
  const saved=currentSkin(readLibrary());
  expect(saved.name).toBe("Starry Night 2");
  expect(importText(exportSkin(saved),saved,"test").dark.accent).toBe(saved.dark.accent);
  await act(async()=>document.querySelector<HTMLButtonElement>('button[aria-label="skin.remove"]')!.click());
  await click("skin.remove");
  expect(readLibrary().active).toBe("Modern");
  await click("skin.edit");
  await unmount();
  expect(document.documentElement.dataset.skin).toBe("modern");
});
it("pastes a community theme and applies it only after confirmation",async()=>{
  const {container,click}=await editor();
  await click("skin.import");
  const box=container.querySelector("textarea")!;
  const set=Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,"value")!.set!;
  await act(async()=>{
    set.call(box,":root {--background:#fff; --primary:#111;} .dark {--background:#111; --primary:#eee;}");
    box.dispatchEvent(new Event("input",{bubbles:true}));
  });
  await click("skin.preview");
  expect(readLibrary().active).toBe("Modern");
  await click("skin.save");
  expect(currentSkin(readLibrary()).dark.accent).toBe("#eeeeee");
});

it("saves each pick without closing, clearing, scrolling or reordering the gallery",async()=>{
  const {container,click,unmount}=await editor();
  await click("Modern");
  const list=container.querySelector<HTMLElement>(".sk-list")!;
  const box=container.querySelector<HTMLInputElement>("input[type=search]")!;
  await act(async()=>{
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value")!.set!.call(box,"a");
    box.dispatchEvent(new Event("input",{bubbles:true}));
  });
  const order=Array.from(list.children);
  list.scrollTop=72;
  for (const name of ["Caffeine","Starry Night","Caffeine"]) {
    const button=order.find(el=>el.textContent===name) as HTMLButtonElement;
    button.focus();
    await act(async()=>button.click());
    expect(readLibrary().active).toBe(name);
    expect(document.activeElement).toBe(button);
    expect(button.getAttribute("aria-pressed")).toBe("true");
    expect(Array.from(list.children)).toEqual(order);
    expect(box.value).toBe("a");
    expect(list.scrollTop).toBe(72);
  }
  await click("skin.done");
  expect(container.querySelector(".sk-list")).toBeNull();
  expect(readLibrary().active).toBe("Caffeine");
  await unmount();
});
