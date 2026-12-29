import { act, StrictMode, useLayoutEffect } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import BlockRow, { type BlockActions } from "../src/components/speech/BlockRow";
import LazyBlock from "../src/components/speech/LazyBlock";
import Hotkeys from "../src/components/shell/Hotkeys";
import Hint from "../src/components/Hint";
import { useEscapeLayer } from "../src/lib/escape";
import { useRowRetention } from "../src/lib/rowRetention";
import { block, project, settings } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";
import { mount } from "./support/mounted";

vi.mock("@dnd-kit/sortable", () => ({ useSortable: () => ({ transform: null }) }));
vi.mock("../src/lib/mcpBridge", () => ({ flash: vi.fn() }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [] }));
vi.mock("../src/components/speech/EngineSelect", () => ({ default: () => null }));
vi.mock("../src/components/speech/VoicePicker", async () => {
  const { default: Combobox } = await import("../src/components/Combobox");
  return { default: ({ onChange }: { onChange: (value: string) => void }) =>
    <Combobox label="Voice" value="a" options={[{ value: "b", label: "B" }]} onChange={onChange} /> };
});
vi.mock("../src/store", () => ({ useStore: { getState: () => ({ stage: "ready" }) } }));
vi.mock("../src/lib/commands", () => ({ useCommands: vi.fn() }));
vi.mock("../src/components/shell/CommandPalette", () => ({ default: () => null }));

const observed = new Map<Element, IntersectionObserverCallback>();
class Observer {
  private callback: IntersectionObserverCallback;
  constructor(callback: IntersectionObserverCallback, options: IntersectionObserverInit) {
    expect(options.root).toBe(document.querySelector("[data-block-scroll]"));
    this.callback = callback;
  }
  observe(node: Element) { observed.set(node, this.callback); }
  unobserve(node: Element) { observed.delete(node); }
}

beforeEach(() => {
  vi.stubGlobal("IntersectionObserver", Observer);
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function intersect(target: Element, isIntersecting: boolean) {
  const callback = observed.get(target)!;
  act(() => callback([{ target, isIntersecting } as IntersectionObserverEntry], {} as IntersectionObserver));
}

function pointer(target: EventTarget, type: string, pointerId = 7) {
  act(() => { target.dispatchEvent(new PointerEvent(type, { pointerId, bubbles: true, cancelable: true })); });
}

function advance(ms = 2000) {
  act(() => { vi.advanceTimersByTime(ms); });
}

function actions() {
  return {
    focus: vi.fn(), release: vi.fn(), setText: vi.fn(), setExpression: vi.fn(), patch: vi.fn(), select: vi.fn(), synth: vi.fn(),
    split: vi.fn(), mergeNext: vi.fn(), insertAfter: vi.fn(), move: vi.fn(), remove: vi.fn(), cancel: vi.fn(),
    play: vi.fn(), ab: vi.fn(), playFrom: vi.fn(), stress: vi.fn(), pick: vi.fn(), panel: vi.fn(),
    ownRef: vi.fn(), compare: vi.fn(), fragment: vi.fn(), menu: vi.fn(),
  } satisfies BlockActions;
}

function row(id: string, a: BlockActions, side: HTMLElement | null = null, text = id, open = !!side) {
  return <BlockRow pid="p" engine="higgs" projectEngine="higgs" projectLang="ru" speakerEngine={null}
    voice={null} block={block(id, text)} index={0} state="pending" rendering={false} playing={false}
    playingTake={null} simple inheritedParams={settings().params} tint="" stressing={false} doubts={[]}
    selected={false} selecting={false} open={open} side={side} variants={null} a={a} />;
}

function lazy(id: string, a: BlockActions, side: HTMLElement | null = null, text = id) {
  return <LazyBlock id={id} label={id} chars={text.length} keep={false}>{() => row(id, a, side, text)}</LazyBlock>;
}

it("keeps both the edited row and the pressed field until click has finished", async () => {
  const a = actions();
  const b = actions();
  const list = (text: string) => <ol data-block-scroll>{lazy("a", a, null, text)}{lazy("b", b)}</ol>;
  const { container, rerender } = await mount(list("a"));
  for (const node of container.querySelectorAll("li")) intersect(node, true);
  const [from, to] = container.querySelectorAll("textarea");
  act(() => from.focus());
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(from, "draft");
    from.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(a.setText).not.toHaveBeenCalled();
  pointer(to, "pointerdown");
  intersect(to.closest("li")!, false);
  expect(to.isConnected).toBe(true);
  act(() => to.focus());
  intersect(from.closest("li")!, false);
  expect(a.setText).toHaveBeenCalledExactlyOnceWith("draft");
  await rerender(list("draft"));
  advance();
  expect(from.isConnected).toBe(true);
  expect(from.value).toBe("draft");
  expect(a.setText).toHaveBeenCalledExactlyOnceWith("draft");
  expect(a.release).not.toHaveBeenCalled();
  pointer(to, "pointerup");
  advance(30);
  const clicked = vi.fn(() => from.isConnected);
  to.addEventListener("click", clicked);
  pointer(to, "click");
  expect(clicked).toHaveReturnedWith(true);
  expect(clicked).toHaveBeenCalledTimes(1);
  advance();
  expect(a.release).toHaveBeenCalledTimes(1);
  expect(from.isConnected).toBe(false);
  expect(container.querySelector("textarea")).toBe(to);
  expect(document.activeElement).toBe(to);
  expect(b.focus).toHaveBeenCalledTimes(1);
  expect(b.select).not.toHaveBeenCalled();
  act(() => to.blur());
  expect(b.release).toHaveBeenCalledTimes(1);
  expect(to.isConnected).toBe(false);
});

it("ignores a different pointer and releases on cancellation", async () => {
  const a = actions();
  const { container } = await mount(<ol>{row("a", a)}</ol>);
  const field = container.querySelector("textarea")!;
  act(() => field.focus());
  pointer(document.body, "pointerdown");
  act(() => field.blur());
  pointer(document.body, "pointerup", 8);
  pointer(document.body, "click", 8);
  advance();
  expect(a.release).not.toHaveBeenCalled();
  pointer(document.body, "pointercancel");
  advance();
  expect(a.release).toHaveBeenCalledTimes(1);
});

it.each(["outside", "window blur", "no click"])("ends a press once on %s", async (end) => {
  const a = actions();
  const { container } = await mount(<ol>{row("a", a)}</ol>);
  const field = container.querySelector("textarea")!;
  act(() => field.focus());
  pointer(container, "pointerdown");
  act(() => field.blur());
  advance();
  expect(a.release).not.toHaveBeenCalled();
  if (end === "window blur") act(() => { window.dispatchEvent(new Event("blur")); });
  else pointer(end === "outside" ? window : container, "pointerup");
  advance(end === "no click" ? 2000 : 0);
  expect(a.release).toHaveBeenCalledTimes(1);
  pointer(container, "pointercancel");
  pointer(container, "pointerup");
  pointer(container, "click");
  advance();
  expect(a.release).toHaveBeenCalledTimes(1);
  act(() => field.focus());
  act(() => field.blur());
  expect(a.release).toHaveBeenCalledTimes(2);
});

it("does not release refocused text on a late click, a new press or an old timer", async () => {
  const a = actions();
  const { container } = await mount(<ol>{row("a", a)}</ol>);
  const field = container.querySelector("textarea")!;
  act(() => field.focus());
  pointer(container, "pointerdown");
  act(() => field.blur());
  pointer(container, "pointerup");
  pointer(container, "click");
  pointer(field, "pointerdown", 9);
  act(() => field.focus());
  act(() => field.blur());
  pointer(container, "pointercancel", 7);
  pointer(container, "click", 7);
  advance();
  expect(a.release).not.toHaveBeenCalled();
  act(() => field.focus());
  pointer(container, "pointerdown", 10);
  pointer(container, "pointerup", 9);
  pointer(container, "pointerup", 10);
  pointer(container, "click", 10);
  advance();
  expect(document.activeElement).toBe(field);
  expect(a.release).not.toHaveBeenCalled();
});

it("keeps the row through its side panel and the combobox portal, but not a keyboard exit", async () => {
  const a = actions();
  const { container: side } = await mount(null);
  const { container } = await mount(<ol data-block-scroll>{lazy("a", a, side)}</ol>);
  intersect(container.querySelector("li")!, true);
  const field = container.querySelector("textarea")!;
  const direction = side.querySelector<HTMLInputElement>('input:not([type])')!;
  const voice = side.querySelector<HTMLInputElement>('[role="combobox"]')!;
  act(() => field.focus());
  act(() => direction.focus());
  intersect(container.querySelector("li")!, false);
  act(() => side.querySelector("select")!.focus());
  act(() => field.focus());
  expect(document.activeElement).toBe(field);
  act(() => voice.focus());
  const option = document.body.querySelector<HTMLElement>('[role="option"]')!;
  pointer(option, "pointerdown");
  const mouse = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
  act(() => { option.dispatchEvent(mouse); });
  expect(mouse.defaultPrevented).toBe(true);
  pointer(option, "pointerup");
  pointer(option, "click");
  advance();
  expect(a.patch).toHaveBeenCalledExactlyOnceWith({ voice: "b" });
  expect(a.select).not.toHaveBeenCalled();
  expect(a.release).not.toHaveBeenCalled();
  expect(container.querySelector("textarea")).toBe(field);
  act(() => voice.blur());
  expect(a.release).toHaveBeenCalledTimes(1);
  expect(field.isConnected).toBe(false);
});

it("does not recreate or activate a pressed button twice and leaves selection modifiers intact", async () => {
  const a = actions();
  const { container } = await mount(<ol data-block-scroll>{lazy("a", a)}</ol>);
  intersect(container.querySelector("li")!, true);
  const li = container.querySelector("li")!;
  const button = li.querySelector<HTMLButtonElement>('[aria-label="speech.voiceBlock"]')!;
  pointer(button, "pointerdown");
  intersect(li, false);
  advance();
  pointer(button, "pointerup");
  advance(30);
  expect(button.isConnected).toBe(true);
  expect(document.activeElement).not.toBe(button);
  pointer(button, "click");
  expect(a.synth).toHaveBeenCalledExactlyOnceWith(false);
  expect(a.select).not.toHaveBeenCalled();
  advance();
  expect(li.isConnected).toBe(false);
  expect(a.focus).not.toHaveBeenCalled();
  expect(a.release).not.toHaveBeenCalled();
  expect(a.panel).not.toHaveBeenCalled();
  intersect(container.querySelector("li")!, true);
  for (const modifier of ["metaKey", "ctrlKey"]) {
    const event = new MouseEvent("click", { bubbles: true, shiftKey: true, [modifier]: true });
    act(() => { container.querySelector("li")!.dispatchEvent(event); });
  }
  expect(a.select.mock.calls).toEqual([[true, true], [true, true]]);
});

it("moves only an open side panel on a focusless activation and never toggles it twice", async () => {
  const { container: side } = await mount(null);
  const a = actions();
  const b = actions();
  const list = (open: string | null) => <ol>
    {row("a", a, side, "a", open === "a")}
    {row("b", b, side, "b", open === "b")}
  </ol>;
  const { container, rerender } = await mount(list(null));
  const synth = container.querySelector<HTMLButtonElement>('#block-b [aria-label="speech.voiceBlock"]')!;
  const toggle = container.querySelector<HTMLButtonElement>('#block-b [aria-label="speech.blockPanel"]')!;
  act(() => synth.click());
  expect(b.panel).not.toHaveBeenCalled();
  await rerender(list("a"));
  act(() => synth.click());
  expect(b.synth).toHaveBeenCalledTimes(2);
  expect(b.panel).toHaveBeenCalledExactlyOnceWith(true);
  await rerender(list("b"));
  act(() => toggle.click());
  await rerender(list("a"));
  act(() => toggle.click());
  expect(b.panel.mock.calls).toEqual([[true], [false], [true]]);
  expect(b.focus).not.toHaveBeenCalled();
  expect(b.release).not.toHaveBeenCalled();
  expect(b.select).not.toHaveBeenCalled();
});

it("keeps the editor contract stable, forgets deleted ids and uses the latest release", async () => {
  let retention: ReturnType<typeof useRowRetention>;
  function Owner({ release }: { release: (id: string) => void }) {
    const current = useRowRetention(release);
    useLayoutEffect(() => { retention = current; });
    return null;
  }
  const old = vi.fn();
  const next = vi.fn();
  const { rerender, unmount } = await mount(<Owner release={old} />);
  const first = retention!;
  pointer(document.body, "pointerdown");
  for (const id of ["a", "a", "b", "c", "d"]) first.defer(id);
  first.cancel("b");
  first.forget(["c", "d"]);
  await rerender(<Owner release={next} />);
  expect(retention!).toBe(first);
  pointer(document.body, "pointerup");
  pointer(document.body, "click");
  expect(next).not.toHaveBeenCalled();
  advance();
  expect(old).not.toHaveBeenCalled();
  expect(next).toHaveBeenCalledExactlyOnceWith("a");
  first.defer("b");
  expect(next).toHaveBeenLastCalledWith("b");
  pointer(document.body, "pointerdown");
  first.defer("c");
  await unmount();
  expect(next).toHaveBeenLastCalledWith("c");
  pointer(document.body, "pointerup");
  advance();
  expect(next).toHaveBeenCalledTimes(3);
});

it("shares and removes capture listeners across repeated StrictMode mounts", async () => {
  const add = vi.spyOn(window, "addEventListener");
  const remove = vi.spyOn(window, "removeEventListener");
  const events = ["pointerdown", "pointerup", "pointercancel", "click", "blur"];
  for (let pass = 0; pass < 2; pass++) {
    const a = actions();
    const { container, unmount } = await mount(<StrictMode><ol>{row("a", a)}{row("b", actions())}</ol></StrictMode>);
    for (const name of events) {
      const added = add.mock.calls.filter(([type]) => type === name);
      const removed = remove.mock.calls.filter(([type]) => type === name);
      expect(added.length - removed.length).toBe(1);
    }
    const field = container.querySelector("textarea")!;
    act(() => field.focus());
    pointer(container, "pointerdown");
    act(() => field.blur());
    await unmount();
    for (const name of events) {
      expect(remove.mock.calls.filter(([type]) => type === name)).toEqual(add.mock.calls.filter(([type]) => type === name));
    }
    pointer(window, "pointerup");
    advance();
    expect(a.release).toHaveBeenCalledTimes(1);
  }
});

it("only mounts the visible rows of a 4500-block project and unobserves every slot", async () => {
  const studio = createFakeStudio({ p: project(Array.from({ length: 4500 }, (_, i) => block(String(i), "text"))) });
  const { chapters } = await studio.speechApi.get("p");
  const mounted = vi.fn();
  function Live({ id }: { id: string }) {
    useLayoutEffect(() => { mounted(id); }, [id]);
    return row(id, actions());
  }
  const { container, unmount } = await mount(<ol data-block-scroll>
    {chapters[0].blocks.map(({ id, text }) =>
      <LazyBlock key={id} id={id} label={id} chars={text.length} keep={false}>{() => <Live id={id} />}</LazyBlock>)}
  </ol>);
  expect(observed.size).toBe(4500);
  expect(mounted).not.toHaveBeenCalled();
  const slot = (i: number) => container.querySelector(`#block-${i}`)!;
  intersect(slot(100), true);
  intersect(slot(101), true);
  const field = slot(101).querySelector("textarea")!;
  act(() => field.focus());
  intersect(slot(100), false);
  intersect(slot(102), true);
  expect(slot(101).querySelector("textarea")).toBe(field);
  expect(mounted.mock.calls).toEqual([["100"], ["101"], ["102"]]);
  await unmount();
  expect(observed.size).toBe(0);
});

it("gives each Escape to just the top layer: hint, shortcuts, then page panel", async () => {
  const close = vi.fn();
  function Page() {
    useEscapeLayer(close, true, false);
    return <><Hotkeys /><Hint text="Hint" /></>;
  }
  const { container } = await mount(<Page />);
  function key(key: string) {
    act(() => { document.body.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); });
  }
  key("?");
  const help = container.querySelector('[role="dialog"]')!;
  expect(help).not.toBeNull();
  const anchor = container.querySelector<HTMLElement>('[role="button"]')!;
  act(() => anchor.focus());
  expect(document.querySelector('[role="tooltip"]')).not.toBeNull();
  key("Escape");
  expect(document.querySelector('[role="tooltip"]')).toBeNull();
  expect(help.isConnected).toBe(true);
  key("Escape");
  expect(help.isConnected).toBe(false);
  expect(document.activeElement).toBe(anchor);
  expect(close).not.toHaveBeenCalled();
  key("Escape");
  expect(close).toHaveBeenCalledTimes(1);
});
