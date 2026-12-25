import { act, createElement, type ComponentType, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@dnd-kit/sortable", () => ({ useSortable: () => ({ transform: null }) }));
vi.mock("../src/lib/mcpBridge", () => ({ flash: vi.fn() }));

type Props = { id: string; chars: number; keep: boolean; label: string; children: () => ReactNode };
const { default: LazyBlock } = await vi.importActual<{ default: ComponentType<Props> }>(
  "../src/components/speech/LazyBlock",
);

describe("long project rows", () => {
  let root: Root;
  let list: HTMLUListElement;
  let observer: RowObserver;

  class RowObserver {
    watched = new Set<Element>();
    callback: IntersectionObserverCallback;

    constructor(callback: IntersectionObserverCallback, options: IntersectionObserverInit) {
      expect(options.root).toBe(list);
      this.callback = callback;
    }

    observe(target: Element) { this.watched.add(target); }
    unobserve(target: Element) { this.watched.delete(target); }

    deliver(target: Element, isIntersecting: boolean) {
      expect(this.watched.has(target)).toBe(true);
      this.callback([{ target, isIntersecting } as IntersectionObserverEntry], this as unknown as IntersectionObserver);
    }
  }

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    vi.stubGlobal("IntersectionObserver", function (callback: IntersectionObserverCallback, options: IntersectionObserverInit) {
      observer = new RowObserver(callback, options);
      return observer;
    });
    list = document.createElement("ul");
    list.setAttribute("data-block-scroll", "");
    document.body.appendChild(list);
    root = createRoot(list);
  });

  afterEach(async () => {
    await act(async () => { root.unmount(); });
    list.remove();
    vi.unstubAllGlobals();
    expect(observer.watched.size).toBe(0);
  });

  async function renderRow(keep: boolean, ref?: (node: HTMLLIElement | null) => void) {
    await act(async () => {
      root.render(createElement(LazyBlock, {
        id: "a", chars: 12, label: "A", keep,
        children: () => createElement("li", { id: "block-a", ref }, createElement("textarea")),
      }));
    });
  }

  const row = () => list.querySelector<HTMLLIElement>("#block-a")!;

  it("ignores an exit from the detached placeholder before passive cleanup", async () => {
    const mounts: HTMLLIElement[] = [];
    await renderRow(false, (node) => {
      if (!node) return;
      mounts.push(node);
      if (mounts.length === 1) {
        expect(node.isConnected).toBe(true);
        expect(placeholder.isConnected).toBe(false);
        expect(observer.watched.has(placeholder)).toBe(true);
        observer.deliver(placeholder, false);
      }
    });
    const placeholder = row();
    expect(placeholder.getAttribute("aria-label")).toBe("A");
    await act(async () => { observer.deliver(placeholder, true); });
    expect(mounts).toHaveLength(1);
    expect(row()).toBe(mounts[0]);
    expect(observer.watched.has(placeholder)).toBe(false);
    expect(observer.watched.has(mounts[0])).toBe(true);
  });

  it("measures a live row on exit and keeps focused or pinned rows mounted", async () => {
    await renderRow(false);
    await act(async () => { observer.deliver(row(), true); });
    const visible = row();
    expect(visible.querySelector("textarea")).not.toBeNull();
    Object.defineProperty(visible, "offsetHeight", { value: 107 });
    await act(async () => { observer.deliver(visible, false); });
    const placeholder = row();
    expect(placeholder.getAttribute("aria-label")).toBe("A");
    expect(placeholder.style.height).toBe("107px");
    await act(async () => { observer.deliver(placeholder, true); });
    const restored = row();
    const field = restored.querySelector("textarea")!;
    field.focus();
    await act(async () => { observer.deliver(restored, false); });
    expect(row()).toBe(restored);
    expect(document.activeElement).toBe(field);
    field.blur();
    await renderRow(true);
    await act(async () => { observer.deliver(restored, false); });
    expect(row()).toBe(restored);
  });
});
