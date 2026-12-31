import { act, createElement, type ComponentType } from "react";
import { createRoot } from "react-dom/client";
import type { Options } from "modern-screenshot";
import { afterAll, beforeAll, expect, it, vi } from "vitest";
import { PRONUNCIATION, readPage, startBridge } from "../src/lib/mcpBridge";
import PinyinReceipt from "../src/components/speech/PinyinReceipt";
import { stressClient } from "../src/lib/stressAudition";
import type { SpeechProject, Take } from "../src/lib/speech";
import { mount } from "./support/mounted";

const token = "synthetic-once-427";
const api = vi.hoisted(() => ({
  BASE: "http://localhost:1234",
  WINDOW_ID: "test",
  getCoded: vi.fn(),
  getCodedPolled: vi.fn(),
  postCoded: vi.fn(),
}));
vi.mock("../src/lib/api", () => api);
vi.mock("../src/lib/voices", () => ({ errorText: String }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
const domToJpeg = vi.hoisted(() => vi.fn<(source: Node, options: Options) => Promise<string>>());
vi.mock("modern-screenshot", () => ({ domToJpeg }));

let send: (event: { data: string }) => Promise<void>;
const post = vi.fn<(url: string, init: RequestInit) => Promise<Response>>(async () => new Response(null, { status: 204 }));
const originalError = console.error;
const originalWarn = console.warn;

beforeAll(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", post);
  vi.stubGlobal("EventSource", class {
    set onmessage(handler: typeof send) { send = handler; }
  });
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 10, 10));
  startBridge();
  await send({ data: JSON.stringify({ window: 1 }) });
});

afterAll(() => {
  console.error = originalError;
  console.warn = originalWarn;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function screenshot(root: Element) {
  const copy = root.cloneNode(false) as Element;
  domToJpeg.mockImplementationOnce(async (source, options) => {
    expect(source).toBe(document.documentElement);
    function cloneChildren(original: Node, target: Node) {
      options.onCloneEachNode!(target);
      for (const child of Array.from(original.childNodes)) {
        cloneChildren(child, target.appendChild(child.cloneNode(false)));
      }
    }
    cloneChildren(root, copy);
    await options.onCloneNode!(copy);
    return "data:image/jpeg;base64,test";
  });
  await send({ data: JSON.stringify({ window: 1, command: "screenshot", args: {}, id: "shot" }) });
  expect(JSON.parse(String(post.mock.calls.at(-1)![1].body))).toMatchObject({ id: "shot", result: { image: "test" } });
  return copy;
}

it("redacts hidden SVG contents without expanding the icon into a default 300px viewport", async () => {
  const nav = document.createElement("nav");
  nav.innerHTML = `<svg aria-hidden="true" width="24" height="24" style="width:16px;height:16px" title="${token}"><text>${token}</text></svg>Cloud`;
  const clone = await screenshot(nav);
  expect(clone.innerHTML).not.toContain(token);
  expect(clone.querySelector("svg")?.getAttribute("width")).toBe("16");
  expect(clone.querySelector("svg")?.getAttribute("height")).toBe("16");
  expect(clone.textContent).toBe("Cloud");
});

it("keeps all four fresh values for the person but none in either MCP view", async () => {
  const { default: ApiSection } = await vi.importActual<{ default: ComponentType }>("../src/components/settings/ApiSection");
  api.getCoded.mockResolvedValue({ key: { configured: false, source: null }, speech_models: [], transcribe_models: [] });
  api.getCodedPolled.mockResolvedValue({ requests: [] });
  api.postCoded.mockResolvedValue({ key: token, state: { configured: true, source: "local_store" } });
  const write = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
  const container = document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  try {
    await act(async () => { root.render(createElement(ApiSection)); });
    const blocks = (parent: Element) => Array.from(parent.querySelectorAll("pre"), (block) => block.textContent);
    const initial = blocks(container);
    expect(initial).toHaveLength(4);
    expect(initial[0]).toBe(api.BASE + "/v1");
    expect(blocks(await screenshot(document.documentElement))).toEqual(initial);

    await act(async () => { container.querySelector<HTMLButtonElement>('[data-settings-part="key"] button')!.click(); });
    expect(api.postCoded).toHaveBeenCalledWith("/openai/key", {});
    const values = blocks(container);
    expect(values).toEqual([initial[0], token, expect.stringContaining("Bearer " + token),
      expect.stringContaining("Bearer " + token), expect.stringContaining('api_key="' + token + '"')]);
    const page = readPage();
    expect(page).toContain('button "agent.copy"');
    expect(page).not.toContain(token);
    const copy = await screenshot(document.documentElement);
    expect(copy.outerHTML).not.toContain(token);
    expect(copy.querySelector("pre")!.textContent).toBe(initial[0]);
    expect(blocks(container)).toEqual(values);
    for (const block of Array.from(container.querySelectorAll("pre"))) {
      await act(async () => { block.parentElement!.querySelector("button")!.click(); });
    }
    expect(write.mock.calls.map(([value]) => value)).toEqual(values);
  } finally {
    await act(async () => { root.unmount(); });
    container.remove();
  }
});

it("keeps the listener's pinyin out of copy, page and screenshot", async () => {
  const marker = "hang4";
  const client = stressClient({ pid: "p", bid: "b", installed: { revision: 8, current: () => true, project: {} as SpeechProject },
    request: async () => ({ rev: 8, pinyin_receipt: { pid: "p", bid: "b", take: 2, start: 0, end: 1,
      literal: "行", requested_pinyin: "xing2", lexical_hint: null, assessment: { kind: "reading", pinyin: marker } } }),
  }, { n: 2 } as Take, "行", () => true);
  const { container } = await mount(createElement(PinyinReceipt, { client, reload: vi.fn() }));
  const personal = container.querySelector("fieldset")!;
  expect(personal.textContent).toContain(marker);
  document.getSelection()!.selectAllChildren(personal);
  const copy = new ClipboardEvent("copy", { bubbles: true, cancelable: true, clipboardData: new DataTransfer() });
  personal.dispatchEvent(copy);
  expect(copy.defaultPrevented).toBe(true);
  expect(copy.clipboardData!.getData("text/plain")).not.toContain(marker);
  document.getSelection()!.removeAllRanges();
  expect(readPage()).not.toContain(marker);
  expect((await screenshot(document.documentElement)).outerHTML).not.toContain(marker);
});

it("scrubs a marked clone root including its attributes and nested text", async () => {
  const root = document.createElement("pre");
  root.setAttribute("data-mcp-secret", "");
  root.title = token;
  root.innerHTML = `<span aria-label="${token}">${token}</span>`;
  expect((await screenshot(root)).outerHTML).not.toContain(token);
  expect(root.title).toBe(token);
  expect(root.textContent).toBe(token);
});

it("projects nested ruby and marked hints only on the finished clone, including a private root", async () => {
  const root = document.createElement("button");
  root.title = token;
  root.innerHTML = `a<ruby data-ipa="${token}" aria-label="${token}">b<rt>${token}</rt><rp>${token}</rp>
    <rtc><span>${token}</span></rtc><ruby title="${token}">c<rt>${token}</rt></ruby></ruby>d` +
    `<span ${PRONUNCIATION}>漢<span aria-hidden="true">${token}</span><span ${PRONUNCIATION}="hint">${token}</span>字</span>`;
  const before = root.outerHTML;
  const copy = await screenshot(root);
  expect(copy.outerHTML).not.toContain(token);
  expect(copy.textContent!.replace(/\s/g, "")).toBe("abcd漢字");
  expect((await screenshot(root.querySelector("rt")!)).outerHTML).not.toContain(token);
  expect((await screenshot(root.querySelector("ruby")!)).outerHTML).not.toContain(token);
  expect(root.outerHTML).toBe(before);
});

it("keeps password masking, plain code and the selected option in the final clone", async () => {
  const root = document.createElement("div");
  root.innerHTML = `<input type="text" data-mcp-secret value="${token}"><pre>public</pre>
    <select value="ru"><option value="en" selected>EN</option><option value="ru">RU</option></select>`;
  const copy = await screenshot(root);
  expect(copy.querySelector("input")!.type).toBe("password");
  expect(copy.outerHTML).not.toContain(token);
  expect(copy.querySelector("pre")!.textContent).toBe("public");
  expect(copy.querySelector("option[selected]")!.getAttribute("value")).toBe("ru");
});
