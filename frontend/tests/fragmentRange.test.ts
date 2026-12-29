import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import FragmentRevoice from "../src/components/speech/FragmentRevoice";
import { askCloud } from "../src/lib/cloudConsent";
import { charOffset, sourceOffsets, type Block, type Take } from "../src/lib/speech";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("../src/lib/cloudConsent", () => ({ askCloud: vi.fn(), CLOUD_ENGINE_NAMES: { google: "Gemini" } }));

const symbol = "\u{1f600}";
const source = symbol + "\r\nма\u0301ма\r中文\n" + symbol + "!";
const value = source.replace(/\r\n?/g, "\n");

describe("fragment offsets", () => {
  it.each([
    [0, 1, 0, 2, symbol, 0, 1],
    [1, 3, 0, 4, symbol + "\r\n", 0, 3],
    [1, 1, 2, 2, "", 1, 1],
    [4, 11, 5, 12, "а\u0301ма\r中文", 4, 11],
    [12, 13, 13, 15, symbol, 12, 13],
    [13, 15, 13, 16, symbol + "!", 12, 14],
  ] as const)("maps %i..%i to whole scalars", (start, end, left, right, selected, from, to) => {
    const offsets = sourceOffsets(source, value, start, end);
    expect(offsets).toEqual([left, right]);
    expect(source.slice(...offsets)).toBe(selected);
    expect(offsets.map(at => charOffset(source, at))).toEqual([from, to]);
  });
});

const request = vi.fn<(url: string, init: RequestInit) => Promise<Response>>(async () => Response.json({ job_id: "job" }));
const follow = vi.fn(async () => ({ adopted: true, passed: true }));
const onDone = vi.fn();
const onWarn = vi.fn();
let container: HTMLDivElement;
let root: Root;
let block: Block;

function render(pid = "project") {
  act(() => root.render(createElement(FragmentRevoice, {
    pid, block, engine: "google:model", follow, onDone, onWarn, onClose: vi.fn(),
  })));
}

function select(start: number, end: number) {
  const area = container.querySelector("textarea")!;
  act(() => {
    // happy-dom retains CR in textarea values, unlike the WebView.
    area.value = area.value.replace(/\r\n?/g, "\n");
    area.setSelectionRange(start, end);
    area.dispatchEvent(new MouseEvent("mouseup", { bubbles: true }));
  });
}

const run = () => container.querySelectorAll("button")[1];
const field = () => container.querySelectorAll("textarea")[1];

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", request);
  vi.mocked(askCloud).mockResolvedValue(true);
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  const take = { n: 7, file: "a.wav", key: "a", created: 1, cut: [1, 4] } as Take;
  block = { id: "line", text: source, active: 7, takes: [take] } as Block;
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

it("posts the edited middle of a word against the original multiline text once", async () => {
  render();
  select(4, 11);
  expect(field().value).toBe("а\u0301ма\r中文");
  const phrase = "  а\u0301ня 中  ";
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field(), phrase);
    field().dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => { run().click(); run().click(); });
  expect(askCloud).toHaveBeenCalledExactlyOnceWith("speech", "Gemini");
  expect(request).toHaveBeenCalledTimes(1);
  const [url, init] = request.mock.calls[0];
  expect(url.endsWith("/projects/project/blocks/line/fragment")).toBe(true);
  expect(init.method).toBe("POST");
  expect(JSON.parse(String(init.body))).toEqual({ from: 4, to: 11, expect_text: source, expect_take: 7, text: phrase });
  expect(follow).toHaveBeenCalledWith("job");
  expect(onDone).toHaveBeenCalledOnce();
});

it("keeps an empty cursor empty and expands a split selection with a null take", async () => {
  block.active = null;
  render();
  select(1, 1);
  expect(run().disabled).toBe(true);
  select(1, 2);
  expect(field().value).toBe(symbol);
  await act(async () => { run().click(); });
  expect(JSON.parse(String(request.mock.calls[0][1].body))).toEqual({
    from: 0, to: 1, expect_text: source, expect_take: null, text: symbol,
  });
});

it.each(["active", "start", "end", "recording", "text", "block", "project", "selection", "unmount", "denied"])(
  "does not post after pending consent: %s", async change => {
    let answer!: (yes: boolean) => void;
    vi.mocked(askCloud).mockReturnValueOnce(new Promise(resolve => { answer = resolve; }));
    render();
    select(0, 2);
    act(() => run().click());
    expect(askCloud).toHaveBeenCalledOnce();
    if (change === "active") block = { ...block, active: null };
    if (change === "start") block.takes[0].cut![0] = 2;
    if (change === "end") block.takes[0].cut![1] = 3;
    if (change === "recording") block.takes[0].file = "other.wav";
    if (change === "text") block = { ...block, text: source + "?" };
    if (change === "block") block = { ...block, id: "another" };
    if (change === "selection") select(3, 5);
    if (change === "unmount") act(() => root.render(null));
    else render(change === "project" ? "other" : "project");
    await act(async () => { answer(change !== "denied"); });
    expect(request).not.toHaveBeenCalled();
    expect(follow).not.toHaveBeenCalled();
    expect(onDone).not.toHaveBeenCalled();
  });

it("allows retry after a kept take or error and warns on an adopted failed check", async () => {
  follow.mockResolvedValueOnce({ adopted: false, passed: false }).mockRejectedValueOnce(new Error("failed"));
  render();
  select(0, 2);
  block.takes[0].cut = [1, 4];
  render();
  await act(async () => { run().click(); });
  expect(container.textContent).toContain("speech.fragmentRevoiceKept");
  await act(async () => { run().click(); });
  expect(container.textContent).toContain("failed");
  expect(field().value).toBe(symbol);
  expect(onDone).not.toHaveBeenCalled();
  expect(onWarn).not.toHaveBeenCalled();
  follow.mockResolvedValueOnce({ adopted: true, passed: false });
  await act(async () => { run().click(); });
  expect(onWarn).toHaveBeenCalledWith("speech.fragmentRevoiceFailed");
  expect(onDone).toHaveBeenCalledOnce();
});
