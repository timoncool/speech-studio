import { expect, it, vi } from "vitest";
import { switchTab } from "../src/lib/sourceTabs";

it("skips disabled sources, wraps, and leaves Tab alone",()=>{
  const row=document.createElement("div");
  document.body.append(row);
  try {
    for (const key of ["first","busy","last"]) {
      const button=document.createElement("button");
      button.dataset.source=key;
      button.disabled=key==="busy";
      row.append(button);
    }
    const select=vi.fn();
    const key=(key:string)=>switchTab({key,currentTarget:document.activeElement as HTMLButtonElement,preventDefault:vi.fn()},select);
    (row.firstChild as HTMLButtonElement).focus();
    key("ArrowRight");expect(document.activeElement).toBe(row.lastChild);
    key("Home");expect(document.activeElement).toBe(row.firstChild);
    key("ArrowLeft");expect(document.activeElement).toBe(row.lastChild);
    key("Tab");expect(select.mock.calls.flat()).toEqual(["last","first","last"]);
  } finally {row.remove();}
});
