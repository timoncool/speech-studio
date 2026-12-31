import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import MusicDialog from "../src/components/speech/MusicDialog";
import { speechApi, type MusicStudio } from "../src/lib/speech";
import { followJob } from "../src/lib/followJob";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en", t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));

const closed: MusicStudio = {
  id: "yue2-studio", name: "Ultimate Music Studio", running: false, fields: [], page: "https://example.invalid/ums",
};
const live: MusicStudio = { ...closed, running: true, fields: [
  { key: "style", label: "Style", type: "text", required: false, advanced: false },
] };
const invoke = vi.fn();
const flush = vi.fn(async () => {});
const onDone = vi.fn();
const onClose = vi.fn();
const dialog = () => mount(<MusicDialog pid="book" tracks={[{ id: "a", name: "Room" }]}
  flush={flush} onDone={onDone} onClose={onClose} />);
const button = (key: string) => Array.from(document.querySelectorAll("button"))
  .find(item => item.textContent === key || item.getAttribute("aria-label") === key)!;
const click = (key: string) => act(async () => { button(key).click(); });
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

beforeEach(() => {
  vi.clearAllMocks();
  invoke.mockReset().mockResolvedValue({ state: "found" });
  vi.stubGlobal("__TAURI_INTERNALS__", { invoke });
  vi.spyOn(speechApi, "musicStudios").mockResolvedValue({ studios: [{ ...live, id: "other" }, closed] });
  vi.spyOn(speechApi, "trackMusic").mockResolvedValue({ job_id: "song" });
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("shows the live form without waiting for discovery and keeps the draft through a failed refresh", async () => {
  invoke.mockReturnValueOnce(new Promise(() => {}));
  vi.mocked(speechApi.musicStudios).mockResolvedValue({ studios: [{ ...live, id: "other" }, live] });
  const { container } = await dialog();
  expect(invoke).toHaveBeenCalledExactlyOnceWith("ums_status");
  expect(container.querySelector('[role="radio"],a')).toBeNull();
  const [style, at] = container.querySelectorAll("input");
  const track = container.querySelector("select")!;
  await act(async () => {
    for (const [input, value] of [[style, "ambient"], [at, "2.5"]] as const) {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }
    track.value = "a";
    track.dispatchEvent(new Event("change", { bubbles: true }));
  });
  vi.mocked(speechApi.musicStudios).mockRejectedValueOnce(new Error("offline"));
  await click("tracks.refresh");
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("offline");
  expect(container.querySelector("input")?.value).toBe("ambient");
  expect(button("tracks.make").disabled).toBe(true);
  await click("tracks.refresh");
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(flush).not.toHaveBeenCalled();
  expect(speechApi.trackMusic).not.toHaveBeenCalled();
  await click("tracks.make");
  expect(flush).toHaveBeenCalledBefore(vi.mocked(speechApi.trackMusic));
  expect(speechApi.trackMusic).toHaveBeenCalledExactlyOnceWith("book", {
    studio: closed.id, values: { style: "ambient" }, track: "a", at: 2.5,
  });
  expect(followJob).toHaveBeenCalledExactlyOnceWith("song", "music");
  expect(onDone).toHaveBeenCalledOnce();
});

it("offers the install link only when missing and lets the user cancel or choose again", async () => {
  invoke.mockResolvedValueOnce({ state: "missing" }).mockResolvedValueOnce({ state: "cancelled" });
  const { container } = await dialog();
  expect(container.querySelector("a")?.href).toBe(closed.page);
  await click("uxumsui.pick");
  expect(container.querySelector('[role="alert"]')).toBeNull();
  await click("uxumsui.pick");
  expect(invoke.mock.calls).toEqual([["ums_status"], ["ums_pick"], ["ums_pick"]]);
  expect(button("uxumsui.open")).toBeDefined();
  expect(container.querySelector("a")).toBeNull();
  expect(speechApi.trackMusic).not.toHaveBeenCalled();
});

it("opens once and polls until only UMS is ready", async () => {
  vi.useFakeTimers();
  const { container } = await dialog();
  invoke.mockResolvedValueOnce({ state: "starting" });
  await click("uxumsui.open");
  await advance(1000);
  expect(container.textContent).toContain("uxumsui.starting");
  expect(button("uxumsui.open")).toBeUndefined();
  vi.mocked(speechApi.musicStudios).mockResolvedValue({ studios: [live] });
  await advance(5000);
  expect(button("tracks.make").disabled).toBe(false);
  expect(invoke.mock.calls).toEqual([["ums_status"], ["ums_open"]]);
  expect(speechApi.musicStudios).toHaveBeenCalledTimes(3);
  expect(speechApi.trackMusic).not.toHaveBeenCalled();
});

it("bounds a pending startup probe and ignores its late success", async () => {
  vi.useFakeTimers();
  invoke.mockResolvedValueOnce({ state: "starting" });
  const { container } = await dialog();
  let finish!: (value: { studios: MusicStudio[] }) => void;
  vi.mocked(speechApi.musicStudios).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await advance(31000);
  await act(async () => finish({ studios: [live] }));
  expect(container.textContent).toContain("uxumsui.timeout");
  expect(invoke.mock.calls).toEqual([["ums_status"]]);
  expect(button("tracks.make")).toBeUndefined();
  expect(container.querySelector("a")).toBeNull();
});

it.each(["browser", "unavailable", "running", "rejected"])("allows retry without installation advice: %s", async state => {
  if (state === "browser") vi.stubGlobal("__TAURI_INTERNALS__", undefined);
  else if (state === "rejected") invoke.mockRejectedValueOnce(new Error("bridge error"));
  else invoke.mockResolvedValueOnce({ state });
  const { container } = await dialog();
  expect(container.textContent).toContain("uxumsui.unavailable");
  expect(container.querySelector("a,input")).toBeNull();
  vi.mocked(speechApi.musicStudios).mockResolvedValue({ studios: [live] });
  await click("tracks.refresh");
  expect(button("tracks.make")).toBeDefined();
});

it("ignores obsolete desktop discovery after refresh", async () => {
  let finish!: (value: { state: string }) => void;
  invoke.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const { container } = await dialog();
  await click("tracks.refresh");
  await act(async () => finish({ state: "missing" }));
  expect(container.querySelector("a")).toBeNull();
  expect(button("uxumsui.open")).toBeDefined();
});

it("allows closing during startup and stops polling on unmount", async () => {
  vi.useFakeTimers();
  const { unmount } = await dialog();
  invoke.mockResolvedValueOnce({ state: "starting" });
  await click("uxumsui.open");
  await click("a11y.close");
  expect(onClose).toHaveBeenCalledOnce();
  await unmount();
  await advance(35000);
  expect(speechApi.musicStudios).toHaveBeenCalledOnce();
  expect(speechApi.trackMusic).not.toHaveBeenCalled();
});
