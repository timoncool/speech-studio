import { act, createRef, useState } from "react";
import { afterEach, expect, it, vi } from "vitest";
import FieldDictation from "../src/components/FieldDictation";
import * as person from "../src/lib/person";
import { openSettings } from "../src/lib/settingsNav";
import { mount } from "./support/mounted";

vi.mock("../src/lib/settingsNav", () => ({ openSettings: vi.fn() }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({
  i18n: { language: "ru" },
  t: (key: string, args?: { language?: string }) => args?.language ?? key,
}) }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const reply = (body: unknown, status = 200) => new Response(JSON.stringify(body), {
  status, headers: { "Content-Type": "application/json" },
});
const original = "до слова после";
const started = { session: "test", stream: true };
const final = { text: "фразы", final: true };

async function field() {
  vi.useFakeTimers();
  vi.spyOn(person, "byPerson").mockReturnValue(true);
  vi.spyOn(document, "queryCommandSupported").mockReturnValue(false);
  const network = vi.fn(async (_url: string, init: RequestInit): Promise<Response> => {
    throw new Error(String(init.body));
  });
  vi.stubGlobal("fetch", network);
  const area = createRef<HTMLTextAreaElement>();
  const insert = vi.fn();
  function Editor({ lang }: { lang: string }) {
    const [value, setValue] = useState(original);
    return <>
      <div className="dictation-field">
        <textarea ref={area} value={value} onChange={event => setValue(event.target.value)} />
        <FieldDictation inset area={area} value={value} lang={lang} targetKey="example"
          onChange={next => { insert(next); setValue(next); }} />
      </div>
      <input />
    </>;
  }
  const view = await mount(<Editor lang="ru" />);
  const input = area.current!;
  input.focus();
  input.setSelectionRange(3, 8);
  const mic = view.container.querySelector("button")!;
  return {
    input, insert, network, mic, container: view.container,
    changeLanguage: () => view.rerender(<Editor lang="fr" />),
    click: () => act(async () => mic.click()),
    tick: () => act(async () => { await vi.advanceTimersByTimeAsync(180); }),
    ops: () => network.mock.calls.map(([, init]) => JSON.parse(String(init.body)).op),
    overlay: () => view.container.querySelector<HTMLElement>(".dictation-overlay"),
  };
}

it("revises the same in-field draft, follows scrolling and ignores a late partial after insertion", async () => {
  const ui = await field();
  let late!: (response: Response) => void;
  ui.network.mockResolvedValueOnce(reply(started))
    .mockResolvedValueOnce(reply({ text: "фра", final: false }))
    .mockResolvedValueOnce(reply({ text: "фраза", final: false }))
    .mockReturnValueOnce(new Promise(resolve => { late = resolve; }))
    .mockResolvedValueOnce(reply(final));
  expect(ui.container.querySelectorAll("button")).toHaveLength(1);
  await ui.click();
  expect(ui.mic.querySelector(".dictation-signal")).not.toBeNull();
  await ui.tick();
  const region = ui.overlay()!.querySelector('[role="region"]');
  expect(region?.textContent).toBe("фра");
  await ui.tick();
  expect(ui.overlay()!.querySelector('[role="region"]')).toBe(region);
  expect(region?.textContent).toBe("фраза");
  ui.input.scrollTop = 24;
  ui.input.dispatchEvent(new Event("scroll"));
  expect(ui.overlay()!.scrollTop).toBe(24);
  expect(ui.input.value).toBe(original);
  expect(ui.insert).not.toHaveBeenCalled();
  await ui.tick();
  await ui.click();
  await act(async () => late(reply({ text: "поздно", final: false })));
  expect(ui.ops()).toEqual(["start", "draft", "draft", "draft", "finish"]);
  expect(ui.overlay()).toBeNull();
  expect(ui.insert).toHaveBeenCalledExactlyOnceWith("до фразы после");
  expect(ui.input.value).toBe("до фразы после");
});

it("queues a keyboard stop before start resolves and restores textarea focus", async () => {
  const ui = await field();
  let start!: (response: Response) => void;
  ui.network.mockReturnValueOnce(new Promise(resolve => { start = resolve; }))
    .mockResolvedValueOnce(reply(final));
  ui.mic.focus();
  await ui.click();
  await ui.click();
  expect(ui.mic.disabled).toBe(true);
  expect(document.activeElement).toBe(ui.input);
  await act(async () => start(reply(started)));
  expect(ui.ops()).toEqual(["start", "finish"]);
  expect(ui.insert).toHaveBeenCalledExactlyOnceWith("до фразы после");
});

it.each(["focus", "typing", "language"])("reveals editable text immediately on %s during finish", async reason => {
  const ui = await field();
  let finish!: (response: Response) => void;
  let cancel!: (response: Response) => void;
  ui.network.mockResolvedValueOnce(reply(started))
    .mockResolvedValueOnce(reply({ text: "черновик", final: false }))
    .mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockReturnValueOnce(new Promise(resolve => { cancel = resolve; }));
  await ui.click();
  await ui.tick();
  await ui.click();
  expect(ui.overlay()?.textContent).toContain("черновик");
  const other = ui.container.querySelector("input")!;
  if (reason === "language") await ui.changeLanguage();
  else await act(async () => {
    if (reason === "focus") other.focus();
    else {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
      setter.call(ui.input, "вручную");
      ui.input.dispatchEvent(new Event("input", { bubbles: true }));
    }
  });
  expect(ui.overlay()).toBeNull();
  expect(ui.ops()).toEqual(["start", "draft", "finish", "cancel"]);
  await act(async () => { finish(reply(final)); cancel(reply({ ok: true })); });
  expect(ui.insert).not.toHaveBeenCalled();
  expect(ui.input.value).toBe(reason === "typing" ? "вручную" : original);
  if (reason === "focus") expect(document.activeElement).toBe(other);
});

it("reports refusal without changing the selection or text", async () => {
  const ui = await field();
  ui.network.mockResolvedValueOnce(reply({ error: "record_failed" }, 403));
  await ui.click();
  expect(ui.container.querySelector('[role="alert"]')?.textContent).toBe("idea15.record_failed");
  expect(ui.input.value).toBe(original);
  expect([ui.input.selectionStart, ui.input.selectionEnd]).toEqual([3, 8]);
  expect(ui.mic.disabled).toBe(false);
  expect(ui.insert).not.toHaveBeenCalled();
});

it("links only to the requested language pack and drops the notice when language changes", async () => {
  const ui = await field();
  ui.network.mockResolvedValueOnce(reply({ error: "dictation_tinyasr_pack",
    args: { language: "ru", packages: ["tinyasr-en-ru-uk"] } }, 409));
  await ui.click();
  const notice = ui.container.querySelector('[role="alert"]')!;
  expect(notice.textContent).toContain("русский (ru)");
  expect(notice.textContent).toContain("tinyasr-en-ru-uk");
  expect(openSettings).not.toHaveBeenCalled();
  await act(async () => notice.querySelector("button")!.click());
  expect(openSettings).toHaveBeenCalledExactlyOnceWith("models:tinyasr/ru");
  await ui.changeLanguage();
  expect(ui.container.querySelector('[role="alert"]')).toBeNull();
  expect(ui.ops()).toEqual(["start"]);
  expect(ui.input.value).toBe(original);
});
