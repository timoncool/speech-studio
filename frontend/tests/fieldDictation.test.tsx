import { act, createRef, useState, type TextareaHTMLAttributes } from "react";
import { afterEach, expect, it, onTestFinished, vi } from "vitest";
import FieldDictation from "../src/components/FieldDictation";
import * as person from "../src/lib/person";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const reply = (body: unknown, status = 200) => new Response(JSON.stringify(body), {
  status, headers: { "Content-Type": "application/json" },
});

async function field(attrs: TextareaHTMLAttributes<HTMLTextAreaElement> = {}, options: { privateProse?: boolean; mcpRedactedSample?: boolean } = {}) {
  vi.useFakeTimers();
  const area = createRef<HTMLTextAreaElement>();
  const change = vi.fn();
  const submit = vi.fn();
  const calls: string[] = [];
  const network = vi.fn(async (url: string, init: RequestInit) => {
    if (!url.endsWith("/record/dictation") || init.method !== "POST") throw new Error(url);
    const body = JSON.parse(String(init.body));
    calls.push(body.op);
    switch (body.op) {
      case "start": return reply({ session: "token" });
      case "draft": return reply({ text: "partial", final: false });
      case "finish": return reply({ text: "новое", final: true });
      case "cancel": return reply({ ok: true });
      default: throw new Error(body.op);
    }
  });
  vi.stubGlobal("fetch", network);
  function Form({ id, disabled }: { id: string; disabled?: boolean }) {
    const [value, setValue] = useState("A\r\n\u{1f600}cat\r\nB!");
    const onChange = (next: string) => { change(next); setValue(next); };
    return <form onSubmit={event => { event.preventDefault(); submit(); }}
      onKeyDown={event => { if (event.key === "Enter") submit(); }}>
      <textarea {...attrs} ref={area} value={value.replace(/\r\n/g, "\n")} onChange={event => onChange(event.target.value)} />
      <FieldDictation area={area} value={value} onChange={onChange} targetKey={id} lang="ru" disabled={disabled} {...options} />
      <input />
    </form>;
  }
  const view = await mount(<Form id="a" />);
  const input = area.current!;
  input.value = "A\n\u{1f600}cat\nB!";
  input.focus();
  input.setSelectionRange(4, 9);
  const mic = view.container.querySelector("button")!;
  const click = () => act(async () => mic.click());
  const trust = () => vi.spyOn(person, "byPerson").mockReturnValue(true);
  const switchTo = (id: string, disabled = false) => view.rerender(<Form id={id} disabled={disabled} />);
  return { ...view, input, mic, change, submit, calls, network, trust, click, switchTo };
}

it("drives only the active stop rim from the private stream, falls quiet and aborts on finish", async () => {
  const ui = await field();
  ui.trust();
  vi.spyOn(document, "queryCommandSupported").mockReturnValue(false);
  let frames!: ReadableStreamDefaultController<Uint8Array>;
  const bytes = new ReadableStream<Uint8Array>({ start(controller) { frames = controller; } });
  ui.network.mockResolvedValueOnce(reply({ session: "owner", stream: true, meter: true }))
    .mockResolvedValueOnce(new Response(bytes, { headers: { "Content-Type": "application/octet-stream" } }));
  await ui.click();
  const [url, request] = ui.network.mock.calls[1];
  expect(url.endsWith("/record/dictation")).toBe(true);
  expect(JSON.parse(String(request.body))).toEqual({ op: "meter", session: "owner" });
  expect(new Headers(request.headers).get("x-speech-window")).toBeTruthy();
  expect(ui.mic.querySelector(".dictation-signal")?.getAttribute("aria-hidden")).toBe("true");
  const level = () => ui.mic.style.getPropertyValue("--mic-level");
  const frame = async (...data: number[]) => {
    frames.enqueue(Uint8Array.from(data));
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
  };
  await frame(0, 255, 102);
  expect(level()).toBe("0.4");
  await frame(0);
  expect(level()).toBe("0");
  await frame(255);
  expect(level()).toBe("1");
  await act(async () => { await vi.advanceTimersByTimeAsync(245); });
  expect(level()).toBe("0");
  expect(ui.change).not.toHaveBeenCalled();
  await ui.click();
  expect(request.signal?.aborted).toBe(true);
  expect(ui.mic.querySelector(".dictation-signal")).toBeNull();
  frames.close();
  expect(ui.change.mock.calls).toEqual([["A\r\n\u{1f600}новое!"]]);
});

it("keeps voice input working when the optional meter is unavailable", async () => {
  const ui = await field();
  ui.trust();
  vi.spyOn(document, "queryCommandSupported").mockReturnValue(false);
  ui.network.mockResolvedValueOnce(reply({ session: "owner", meter: true }))
    .mockRejectedValueOnce(new Error("visual feedback offline"));
  await ui.click();
  expect(ui.mic.getAttribute("aria-label")).toBe("fieldDictation.finish");
  await ui.click();
  expect(ui.change).toHaveBeenCalledOnce();
  expect(ui.container.querySelector('[role="alert"]')).toBeNull();
});

it("replaces a multiline range once, keeps CRLF and caret, and supports another recording", async () => {
  const ui = await field();
  const insert = vi.fn((_command: string, _show?: boolean, phrase?: string) => {
    ui.input.setRangeText(phrase!, ui.input.selectionStart, ui.input.selectionEnd, "end");
    ui.input.dispatchEvent(new Event("input", { bubbles: true }));
    return true;
  });
  const supported = Object.getOwnPropertyDescriptor(document, "queryCommandSupported");
  const command = Object.getOwnPropertyDescriptor(document, "execCommand");
  Object.defineProperty(document, "queryCommandSupported", { configurable: true, value: () => true });
  Object.defineProperty(document, "execCommand", { configurable: true, value: insert });
  onTestFinished(() => {
    if (supported) Object.defineProperty(document, "queryCommandSupported", supported);
    else Reflect.deleteProperty(document, "queryCommandSupported");
    if (command) Object.defineProperty(document, "execCommand", command);
    else Reflect.deleteProperty(document, "execCommand");
  });
  expect(ui.mic.type).toBe("button");
  expect(ui.mic.hasAttribute("data-person-only")).toBe(true);
  expect(ui.mic.getAttribute("aria-label")).toBeTruthy();
  ui.mic.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  await ui.click();
  expect(ui.network).not.toHaveBeenCalled();
  ui.trust();
  await ui.click();
  expect(JSON.parse(String(ui.network.mock.calls[0][1].body))).toEqual({ op: "start", lang: "ru", names: [] });
  await act(async () => { await vi.advanceTimersByTimeAsync(1500); });
  expect(ui.change).not.toHaveBeenCalled();
  await ui.click();
  expect(ui.change.mock.calls).toEqual([["A\r\n\u{1f600}новое!"]]);
  expect(insert).toHaveBeenCalledWith("insertText", false, "новое");
  expect(document.activeElement).toBe(ui.input);
  expect(ui.input.selectionStart).toBe(9);
  await ui.click();
  await ui.click();
  expect(ui.change.mock.calls[1]).toEqual(["A\r\n\u{1f600}новоеновое!"]);
  expect(ui.submit).not.toHaveBeenCalled();
});

it.each([{ readOnly: true }, { disabled: true }, { name: "apiKey" }, { autoComplete: "current-password" }])(
  "does not record in protected fields %j", async attrs => {
    const ui = await field(attrs);
    ui.trust();
    await ui.click();
    expect(ui.network).not.toHaveBeenCalled();
  });

it("does not start dictation on a field redacted from MCP by default", async () => {
  const ui = await field();
  ui.input.setAttribute("data-mcp-secret", "");
  ui.trust();
  await ui.click();
  expect(ui.network).not.toHaveBeenCalled();
});

it("rejects IME composition and split surrogate ranges", async () => {
  const ui = await field();
  ui.trust();
  ui.input.dispatchEvent(new Event("compositionstart"));
  await ui.click();
  ui.input.dispatchEvent(new Event("compositionend"));
  ui.input.setSelectionRange(3, 3);
  await ui.click();
  expect(ui.network).not.toHaveBeenCalled();
});

it.each(["busy", "empty", "limit"])("reports %s without writing", async reason => {
  const ui = await field(reason === "limit" ? { maxLength: 9 } : {});
  ui.trust();
  if (reason === "busy") ui.network.mockResolvedValueOnce(reply({ error: "record_busy" }, 409));
  await ui.click();
  if (reason === "empty") ui.network.mockResolvedValueOnce(reply({ text: " ", final: true }));
  if (reason !== "busy") await ui.click();
  expect(ui.container.querySelector('[role="alert"]')?.textContent).toBeTruthy();
  expect(ui.change).not.toHaveBeenCalled();
});

for (const stage of ["start", "finish"]) {
  it.each(["focus", "document", "input", "selection", "unmount", "blur", "disabled", "escape", "ime"])(
    "cancels pending " + stage + " on %s", async reason => {
      const ui = await field();
      ui.trust();
      if (stage === "finish") await ui.click();
      let resolve!: (response: Response) => void;
      ui.network.mockReturnValueOnce(new Promise(done => { resolve = done; }));
      await ui.click();
      if (reason === "document") {
        await ui.switchTo("b");
        await ui.switchTo("a");
      } else if (reason === "disabled") await ui.switchTo("a", true);
      else if (reason === "unmount") await ui.unmount();
      else await act(async () => {
        if (reason === "focus") ui.container.querySelector("input")!.focus();
        if (reason === "blur") window.dispatchEvent(new Event("blur"));
        if (reason === "escape") window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
        if (reason === "input") ui.input.dispatchEvent(new Event("input"));
        if (reason === "ime") ui.input.dispatchEvent(new Event("compositionstart"));
        if (reason === "selection") {
          ui.input.setSelectionRange(0, 0);
          ui.input.dispatchEvent(new Event("selectionchange"));
          ui.input.setSelectionRange(4, 9);
        }
      });
      await act(async () => resolve(reply(stage === "start" ? { session: "token" } : { text: "late", final: true })));
      expect(ui.calls.filter(op => op === "cancel")).toHaveLength(1);
      expect(ui.change).not.toHaveBeenCalled();
    });
}

it("shows and revises streamed speech without editing the field, and inserts only the final answer", async () => {
  const ui = await field(); ui.trust();
  vi.spyOn(document, "queryCommandSupported").mockReturnValue(false);
  ui.network.mockResolvedValueOnce(reply({ session: "token", stream: true }))
    .mockResolvedValueOnce(reply({ text: "грало радість", committed: "грало ", open: "раді", tail: "сть", final: false }))
    .mockResolvedValueOnce(reply({ text: "грало радіо", committed: "грало ", open: "радіо", tail: "", final: false }))
    .mockResolvedValueOnce(reply({ text: "", committed: "", open: "", tail: "", final: false }))
    .mockResolvedValueOnce(reply({ text: "грало радіо", final: true }));
  const original = ui.input.value;
  await ui.click();
  await act(async () => { await vi.advanceTimersByTimeAsync(179); });
  expect(ui.network.mock.calls.map(([, init]) => JSON.parse(String(init.body)).op)).toEqual(["start"]);
  await act(async () => { await vi.advanceTimersByTimeAsync(1); });
  let preview = document.querySelector<HTMLElement>('[role="region"][aria-label="dictationPreview.label"]')!;
  expect(preview.textContent).toBe("грало радість");
  expect(preview.getAttribute("aria-live")).toBe("off");
  expect(preview.hasAttribute("data-mcp-secret")).toBe(true);
  expect(preview.children[1].textContent).toBe("раді");
  expect(preview.children[2].textContent).toBe("сть");
  expect(ui.input.value).toBe(original);
  expect(ui.change).not.toHaveBeenCalled();
  await act(async () => { await vi.advanceTimersByTimeAsync(180); });
  preview = document.querySelector<HTMLElement>('[role="region"][aria-label="dictationPreview.label"]')!;
  expect(preview.textContent).toBe("грало радіо");
  await act(async () => { await vi.advanceTimersByTimeAsync(180); });
  expect(document.querySelector('[aria-label="dictationPreview.label"]')).toBeNull();
  await ui.click();
  expect(ui.change).toHaveBeenCalledExactlyOnceWith("A\r\n😀грало радіо!");
  expect(document.querySelector('[aria-label="dictationPreview.label"]')).toBeNull();
});

it("does not overlap streamed drafts and discards an outstanding draft after final", async () => {
  const ui = await field(); ui.trust();
  vi.spyOn(document, "queryCommandSupported").mockReturnValue(false);
  let resolve!: (response: Response) => void;
  ui.network.mockResolvedValueOnce(reply({ session: "token", stream: true }))
    .mockReturnValueOnce(new Promise(done => { resolve = done; }))
    .mockResolvedValueOnce(reply({ text: "final words", final: true }));
  await ui.click();
  await act(async () => { await vi.advanceTimersByTimeAsync(1800); });
  expect(ui.network.mock.calls.map(([, init]) => JSON.parse(String(init.body)).op)).toEqual(["start", "draft"]);
  await ui.click();
  expect(ui.change).toHaveBeenCalledTimes(1);
  await act(async () => resolve(reply({ text: "late", final: false })));
  expect(ui.change).toHaveBeenCalledTimes(1);
  expect(document.querySelector('[aria-label="dictationPreview.label"]')).toBeNull();
});

it("cancels the live preview once when the selection moves and never writes a late draft", async () => {
  const ui = await field(); ui.trust();
  let resolve!: (response: Response) => void;
  ui.network.mockResolvedValueOnce(reply({ session: "token", stream: true }))
    .mockReturnValueOnce(new Promise(done => { resolve = done; }))
    .mockResolvedValueOnce(reply({ ok: true }));
  await ui.click();
  await act(async () => { await vi.advanceTimersByTimeAsync(180); });
  await act(async () => { ui.input.setSelectionRange(0, 0); ui.input.dispatchEvent(new Event("selectionchange")); });
  await act(async () => resolve(reply({ text: "late", final: false })));
  expect(ui.network.mock.calls.map(([, init]) => JSON.parse(String(init.body)).op).filter(op => op === "cancel")).toHaveLength(1);
  expect(ui.change).not.toHaveBeenCalled();
  expect(document.querySelector('[aria-label="dictationPreview.label"]')).toBeNull();
});

it("clears an already visible preview on target switch and keeps the original field unchanged", async () => {
  const ui = await field(); ui.trust();
  ui.network.mockResolvedValueOnce(reply({ session: "token", stream: true }))
    .mockResolvedValueOnce(reply({ text: "temporary", final: false }))
    .mockResolvedValueOnce(reply({ ok: true }));
  const original = ui.input.value;
  await ui.click();
  await act(async () => { await vi.advanceTimersByTimeAsync(180); });
  expect(document.querySelector('[aria-label="dictationPreview.label"]')?.textContent).toBe("temporary");
  await ui.switchTo("b");
  expect(document.querySelector('[aria-label="dictationPreview.label"]')).toBeNull();
  expect(ui.input.value).toBe(original);
  expect(ui.change).not.toHaveBeenCalled();
  expect(ui.network.mock.calls.map(([, init]) => JSON.parse(String(init.body)).op).filter(op => op === "cancel")).toHaveLength(1);
});

it("allows explicitly marked private prose inside a secret section while hiding controls and preview", async () => {
  const ui = await field({}, { privateProse: true, mcpRedactedSample: true }); ui.trust();
  ui.input.setAttribute("data-mcp-secret", "");
  ui.input.setAttribute("data-dictation-prose", "");
  ui.input.parentElement!.setAttribute("data-mcp-secret", "");
  ui.network.mockResolvedValueOnce(reply({ session: "token", stream: true }))
    .mockResolvedValueOnce(reply({ text: "private speech", final: false }))
    .mockResolvedValueOnce(reply({ ok: true }));
  expect(ui.mic.closest('[data-mcp-secret]')).not.toBeNull();
  await ui.click();
  await act(async () => { await vi.advanceTimersByTimeAsync(180); });
  const preview = document.querySelector<HTMLElement>('[aria-label="dictationPreview.label"]')!;
  expect(preview.textContent).toBe("private speech");
  expect(preview.hasAttribute("data-mcp-secret")).toBe(true);
  expect(ui.change).not.toHaveBeenCalled();
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(document.querySelector('[aria-label="dictationPreview.label"]')).toBeNull();
  expect(ui.network.mock.calls.map(([, init]) => JSON.parse(String(init.body)).op)).toEqual(["start", "draft", "cancel"]);
});

it.each([
  { privateProse: false, mcpRedactedSample: true, own: true, prose: true },
  { privateProse: true, mcpRedactedSample: false, own: true, prose: true },
  { privateProse: true, mcpRedactedSample: true, own: false, prose: true },
  { privateProse: true, mcpRedactedSample: true, own: true, prose: false },
  { privateProse: true, mcpRedactedSample: true, own: true, prose: true, password: true },
])("rejects incomplete or password-like private prose markers %j", async options => {
  const ui = await field(options.password ? { name: "apiKey" } : {}, options); ui.trust();
  ui.input.parentElement!.setAttribute("data-mcp-secret", "");
  if (options.own) ui.input.setAttribute("data-mcp-secret", "");
  if (options.prose) ui.input.setAttribute("data-dictation-prose", "");
  await ui.click();
  expect(ui.network).not.toHaveBeenCalled();
});

it("cancels if the private prose marker is revoked during recording", async () => {
  const ui = await field({}, { privateProse: true, mcpRedactedSample: true }); ui.trust();
  ui.input.setAttribute("data-mcp-secret", ""); ui.input.setAttribute("data-dictation-prose", "");
  ui.input.parentElement!.setAttribute("data-mcp-secret", "");
  await ui.click();
  await act(async () => { ui.input.removeAttribute("data-dictation-prose"); await Promise.resolve(); });
  expect(ui.network.mock.calls.map(([, init]) => JSON.parse(String(init.body)).op)).toEqual(["start", "cancel"]);
  expect(ui.change).not.toHaveBeenCalled();
});
