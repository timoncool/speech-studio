import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import HiggsMerge from "../src/components/setup/HiggsMerge";
import { higgsMerge } from "../src/lib/higgsMerge";
import { api, ApiError } from "../src/lib/api";

vi.mock("react-i18next", async (importOriginal) => {
  const t = (key: string, args?: { value?: string }) => args?.value ?? key;
  return { ...await importOriginal<typeof import("react-i18next")>(), useTranslation: () => ({ t, i18n: { language: "en" } }) };
});

const key = "speech-studio.higgs-merge.job";
afterEach(() => { vi.restoreAllMocks(); localStorage.removeItem(key); });

const props = {
  installed: { q8_0: true, q6_k: true, q4_k_m: false },
  activeQuant: "q6_k",
  selectedPath: "none", saving: false, onApply: vi.fn(),
};
const host = document.createElement("div");
const button = (id: string) => [...host.querySelectorAll("button")].find(b => b.textContent === "settings.higgsMerge" + id);
const edit = async (index: number, value: string) => {
  const input = host.querySelectorAll("input")[index];
  await act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
};

it("ignores job IDs left by an earlier desktop process", async () => {
  localStorage.setItem(key, "123456789abc");
  const job = vi.spyOn(api, "job");
  const root = createRoot(host);
  try {
    await act(() => root.render(createElement(HiggsMerge, props)));
    expect(job).not.toHaveBeenCalled();
    expect(button("Start")).toBeDefined();
    expect(host.querySelector("[role=alert]")).toBeNull();
  } finally { await act(() => root.unmount()); }
});

it("uses the active installed quant and explains invalid fields before submission", async () => {
  const root = createRoot(host);
  try {
    await act(() => root.render(createElement(HiggsMerge, props)));
    const base = host.querySelector("select")!;
    expect(base.value).toBe("q6_k");
    expect(base.options[2].disabled).toBe(true);
    await act(() => root.render(createElement(HiggsMerge, { ...props, activeQuant: "q4_k_m" })));
    expect(base.value).toBe("q8_0");
    await edit(0, "relative");
    await edit(1, "Demo");
    expect(host.textContent).toContain("settings.higgsMergePath");
    expect(button("Start")?.disabled).toBe(true);
    await edit(0, "D:/Adapter");
    await edit(2, "2.1");
    expect(host.textContent).toContain("settings.higgsMergeScaleError");
    expect(button("Start")?.disabled).toBe(true);
    await edit(2, "-2");
    expect(button("Start")?.disabled).toBe(false);
  } finally { await act(() => root.unmount()); }
});

it("keeps the input and clears a localized duplicate-name error on correction", async () => {
  const root = createRoot(host);
  const detail = "Choose another name.";
  vi.spyOn(higgsMerge, "start").mockRejectedValueOnce(new ApiError("http_400", detail));
  try {
    await act(() => root.render(createElement(HiggsMerge, props)));
    await edit(0, "D:/Adapter");
    await edit(1, "Demo");
    await act(() => button("Start")!.click());
    expect(host.querySelector("[role=alert]")?.textContent).toBe(detail);
    expect(host.querySelectorAll("input")[1].value).toBe("Demo");
    await edit(1, "NewName");
    expect(host.querySelector("[role=alert]")).toBeNull();
    expect(button("Start")?.disabled).toBe(false);
  } finally { await act(() => root.unmount()); }
});

it("keeps one pending request across Settings remounts and restores its actual inputs on cancellation", async () => {
  const id = "123456789abc";
  let accept!: (result: { job_id: string }) => void;
  const start = vi.spyOn(higgsMerge, "start").mockImplementation(() => new Promise(resolve => { accept = resolve; }));
  vi.spyOn(api, "job").mockResolvedValue({
    kind: "higgs_merge", id, status: "cancelled", stage: null, msg: null, pct: null, pid: null,
  });
  const root = createRoot(host);
  try {
    await act(() => root.render(createElement(HiggsMerge, props)));
    await edit(0, "D:/Adapter");
    await edit(1, "Demo");
    await edit(2, "0.75");
    await act(() => button("Start")!.click());
    await act(() => root.render(null));
    await act(() => root.render(createElement(HiggsMerge, { ...props, activeQuant: "q8_0" })));
    expect(button("Start")).toBeUndefined();
    expect(host.textContent).toContain("Demo · Q6_K");
    expect(host.textContent).toContain("D:/Adapter");
    await act(async () => { accept({ job_id: id }); });
    expect(start).toHaveBeenCalledTimes(1);
    expect(host.textContent).toContain("settings.higgsMergeCancelled");
    expect(sessionStorage.getItem(key)).toBe(id);
    expect(localStorage.getItem(key)).toBeNull();
    await act(() => root.render(null));
    await act(() => root.render(createElement(HiggsMerge, props)));
    expect(host.textContent).toContain("0.75");
    await act(() => button("Dismiss")!.click());
    expect(sessionStorage.getItem(key)).toBeNull();
    expect(host.querySelector("details")?.open).toBe(true);
    expect([...host.querySelectorAll("input")].map(i => i.value)).toEqual(["D:/Adapter", "Demo", "0.75"]);
    expect(host.querySelector("select")?.value).toBe("q6_k");
    expect(props.onApply).not.toHaveBeenCalled();
  } finally { await act(() => root.unmount()); }
});
