import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import FragmentRevoice from "../src/components/speech/FragmentRevoice";
import { askCloud } from "../src/lib/cloudConsent";
import { type Block, type Take } from "../src/lib/speech";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("../src/lib/cloudConsent", () => ({ askCloud: vi.fn(), CLOUD_ENGINE_NAMES: { google: "Gemini" } }));

const source = "\u{10400}\r\nстарый текст";
const request = vi.fn<(url: string, init: RequestInit) => Promise<Response>>(async () => Response.json({ job_id: "job" }));
const accepted = { adopted: true, passed: true, kept_timing: true, range_seconds: [2, 3] };
const follow = vi.fn<() => Promise<unknown>>();
const onDone = vi.fn();
const onWarn = vi.fn();
let container: HTMLDivElement;
let root: Root;
let block: Block;
let take: Take;

function render(engine = "higgs", pid = "project") {
  act(() => root.render(createElement(FragmentRevoice, {
    pid, block, engine, follow, onDone, onWarn, onClose: vi.fn(),
  })));
}

function select(end = 9) {
  const area = container.querySelector("textarea")!;
  act(() => {
    area.value = area.value.replaceAll("\r\n", "\n");
    area.setSelectionRange(3, end);
    area.dispatchEvent(new MouseEvent("mouseup", { bubbles: true }));
  });
}

const option = () => container.querySelector<HTMLInputElement>('input[type="checkbox"]');
const run = () => Array.from(container.querySelectorAll("button"))
  .find(button => button.textContent.trim() === "speech.fragmentRevoiceRun")!;
const phrase = () => container.querySelectorAll("textarea")[1];

function prepare() {
  render();
  select();
  expect(option()!.checked).toBe(false);
  act(() => option()!.click());
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(phrase(), "новый");
    phrase().dispatchEvent(new Event("input", { bubbles: true }));
  });
}

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", request);
  follow.mockResolvedValue(accepted);
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  take = { source: "own", text: source, n: 7, file: "record.wav", key: "key", created: 1, cut: [1.25, 4] } as Take;
  block = { id: "line", text: source, active: 7, takes: [take],
    own_ref: { file: "ref.wav", text: source, whole: false } } as Block;
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

it("posts exact trimmed recording coordinates once and can reopen on an accepted repair", async () => {
  prepare();
  await act(async () => { run().click(); run().click(); });
  expect(request).toHaveBeenCalledOnce();
  const [url, init] = request.mock.calls[0];
  expect(url.endsWith("/projects/project/blocks/line/fragment")).toBe(true);
  expect(init.method).toBe("POST");
  expect(JSON.parse(String(init.body))).toEqual({
    from: 3, to: 9, text: "новый", expect_text: source, expect_take: 7,
    keep_timing: true, expect_file: "record.wav", expect_ref_file: "ref.wav", expect_key: "key", expect_cut: [1.25, 4],
  });
  expect(follow).toHaveBeenCalledWith("job");
  expect(onDone).toHaveBeenCalledOnce();
  act(() => root.render(null));
  block.text = source.replace("старый", "новый");
  block.active = 8;
  block.takes.push({ ...take, text: block.text, source: "own-fragment", n: 8, file: "fixed.wav", key: "new", cut: null });
  render();
  select(8);
  act(() => option()!.click());
  await act(async () => run().click());
  expect(JSON.parse(String(request.mock.calls[1][1].body))).toEqual({
    from: 3, to: 8, text: "новый", expect_text: block.text, expect_take: 8,
    keep_timing: true, expect_file: "fixed.wav", expect_ref_file: "ref.wav", expect_key: "new", expect_cut: null,
  });
  expect(askCloud).not.toHaveBeenCalled();
});

it.each(["tts", "fragment", "own-fragment", "ref", "file", "key", "cut"])("requires recording evidence: %s", missing => {
  if (missing === "ref") block.own_ref = null;
  else if (missing === "file") block.own_ref!.file = "";
  else if (missing === "key") take.key = " ";
  else if (missing === "cut") take.cut = [3, 2];
  else take.source = missing;
  render();
  select();
  expect(option()).toBeNull();
});

it.each(["higgs", "google:model"])("keeps ordinary requests unchanged: %s", async engine => {
  vi.mocked(askCloud).mockResolvedValue(true);
  render(engine);
  select();
  if (engine === "google:model") expect(option()).toBeNull();
  await act(async () => run().click());
  expect(askCloud).toHaveBeenCalledTimes(engine === "google:model" ? 1 : 0);
  expect(JSON.parse(String(request.mock.calls[0][1].body))).toEqual({
    from: 3, to: 9, text: "старый", expect_text: source, expect_take: 7,
  });
});

it("cannot submit a cleared selection or downgrade to cloud", async () => {
  prepare();
  select(3);
  expect(run().disabled).toBe(true);
  render("google:model");
  select();
  await act(async () => run().click());
  expect(request).not.toHaveBeenCalled();
  expect(askCloud).not.toHaveBeenCalled();
});

it.each(["cut", "file", "key", "source", "ref", "text", "whole", "engine", "project", "close"])(
  "ignores completion after changing %s", async change => {
    let finish!: (value: unknown) => void;
    follow.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    prepare();
    await act(async () => run().click());
    expect(run().disabled).toBe(true);
    if (change === "cut") take.cut![0] = 1;
    if (change === "file") take.file = "other.wav";
    if (change === "key") take.key = "other";
    if (change === "source") take.source = "fragment";
    if (change === "ref") block.own_ref!.file = "other.wav";
    if (change === "text") block.own_ref!.text = "other";
    if (change === "whole") block.own_ref!.whole = true;
    if (change === "close") act(() => root.render(null));
    else render(change === "engine" ? "other" : "higgs", change === "project" ? "other" : "project");
    await act(async () => finish({ ...accepted, passed: false }));
    expect(onDone).not.toHaveBeenCalled();
    expect(onWarn).not.toHaveBeenCalled();
  });

it("preserves edits through rejection, fit failure and missing confirmation without downgrade", async () => {
  follow.mockResolvedValueOnce({ ...accepted, adopted: false })
    .mockRejectedValueOnce(new Error("fit failed"))
    .mockResolvedValueOnce({ adopted: true })
    .mockResolvedValueOnce({ ...accepted, range_seconds: [3, 2] })
    .mockResolvedValueOnce({ ...accepted, passed: false });
  prepare();
  for (const message of ["speech.fragmentRevoiceKept", "fit failed", "speech.repairUnconfirmed", "speech.repairUnconfirmed"]) {
    await act(async () => run().click());
    expect(container.textContent).toContain(message);
    expect(phrase().value).toBe("новый");
    expect(onDone).not.toHaveBeenCalled();
  }
  await act(async () => run().click());
  expect(onWarn).toHaveBeenCalledWith("speech.fragmentRevoiceFailed");
  expect(onDone).toHaveBeenCalledOnce();
  for (const [, init] of request.mock.calls) expect(JSON.parse(String(init.body)).keep_timing).toBe(true);
});
