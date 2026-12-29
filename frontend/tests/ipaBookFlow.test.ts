import "./support/initialLanguage";
import { act, createElement } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import IpaAnnotationsPanel from "../src/components/speech/IpaAnnotationsPanel";
import type { AuthorIpaRequest } from "../src/lib/ipaAnnotations";
import { readPage } from "../src/lib/mcpBridge";

const target = { pid: "book", block_id: "a", text: "word word", rev: 1 };
const selection = { from: 5, to: 9, expected: "word" };

async function reply(book = target) {
  const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(book.text));
  const digest = Array.from(new Uint8Array(bytes), n => n.toString(16).padStart(2, "0")).join("");
  const source = { ...selection, digest, block_id: book.block_id };
  return { pid: book.pid, block_id: book.block_id, rev: book.rev, digest, writable: true, stale: [],
    entries: [{ id: "one", source, ipa: "private", stale: false }] };
}

async function loaded(container: HTMLElement) {
  await vi.waitFor(() => expect(container.querySelector("input")).not.toBeNull());
  return container.querySelector("input")!;
}

async function type(input: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

it("previews and confirms a rebind instead of duplicating the second word", async () => {
  const data = await reply();
  const request = vi.fn<AuthorIpaRequest>().mockResolvedValueOnce(data)
    .mockResolvedValueOnce({ preview: true, rev: 1 }).mockResolvedValueOnce({ id: "one", rev: 2 });
  const onChanged = vi.fn();
  const { container } = await mount(createElement(IpaAnnotationsPanel, { target, selection, request, onChanged }));
  const input = await loaded(container);
  expect(input.value).toBe("private");
  await type(input, "draft");
  expect(readPage()).not.toMatch(/private|draft/);
  expect(request).toHaveBeenCalledTimes(1);
  const operation = { rebind: { id: "one", source: data.entries[0].source, ipa: "draft" } };
  const button = container.querySelector("fieldset button")!;
  await act(async () => (button as HTMLButtonElement).click());
  expect(request).toHaveBeenLastCalledWith("book", "a", 1, { preview: operation });
  expect(onChanged).not.toHaveBeenCalled();
  await act(async () => (button as HTMLButtonElement).click());
  expect(request).toHaveBeenLastCalledWith("book", "a", 1, { change: operation });
  expect(onChanged).toHaveBeenCalledWith(target, 2);
});

it("reads a protected block without posting", async () => {
  const request = vi.fn<AuthorIpaRequest>().mockResolvedValue({ ...await reply(), writable: false });
  const { container } = await mount(createElement(IpaAnnotationsPanel, { target, selection, request, onChanged: vi.fn() }));
  await vi.waitFor(() => expect(container.querySelector("rt")?.textContent).toBe("private"));
  expect(container.querySelector("input,button")).toBeNull();
  expect(request.mock.calls).toEqual([["book", "a", 1]]);
});

it("keeps newer input when a previous save finishes late", async () => {
  const changed = { ...target, rev: 3, text: "word word!" };
  let finish!: (data: unknown) => void;
  const pending = new Promise(done => { finish = done; });
  const request = vi.fn<AuthorIpaRequest>().mockResolvedValueOnce({ ...await reply(), entries: [] })
    .mockResolvedValueOnce({ preview: true, rev: 1 }).mockReturnValueOnce(pending)
    .mockResolvedValueOnce(await reply(changed));
  const onChanged = vi.fn();
  const panel = (book: typeof target) => createElement(IpaAnnotationsPanel, { target: book, selection, request, onChanged });
  const { container, rerender } = await mount(panel(target));
  await type(await loaded(container), "first");
  const button = container.querySelector<HTMLButtonElement>("fieldset button")!;
  await act(async () => button.click());
  await act(async () => button.click());
  expect(request.mock.calls[2][3]).toMatchObject({ change: { create: { ipa: "first" } } });
  await rerender(panel(changed));
  const input = await loaded(container);
  await type(input, "newer");
  await act(async () => finish({ rev: 2, id: "one" }));
  expect(input.value).toBe("newer");
  expect(onChanged).not.toHaveBeenCalled();
});

it("isolates drafts across late reads and requires a new binding after source changes", async () => {
  const data = await reply();
  let resolve!: (data: unknown) => void;
  const late = new Promise(done => { resolve = done; });
  const changed = { ...target, rev: 2, text: "word word!" };
  const request = vi.fn<AuthorIpaRequest>().mockResolvedValueOnce(data).mockReturnValueOnce(late)
    .mockResolvedValueOnce({ ...await reply(changed), entries: [], stale: [{ ...data.entries[0], stale: true }] })
    .mockResolvedValueOnce({ preview: true, rev: 2 }).mockResolvedValueOnce(data);
  const panel = (book: typeof target) => createElement(IpaAnnotationsPanel, { target: book, selection, request, onChanged: vi.fn() });
  const { container, rerender } = await mount(panel(target));
  await type(await loaded(container), "mine");
  await rerender(panel({ ...target, block_id: "b" }));
  expect(container.querySelector("input")).toBeNull();
  await rerender(panel(changed));
  expect((await loaded(container)).value).toBe("mine");
  await act(async () => resolve(await reply({ ...target, block_id: "b" })));
  expect(container.querySelector("ruby")).toBeNull();
  const [move, preview] = container.querySelectorAll<HTMLButtonElement>("fieldset button");
  expect(preview.disabled).toBe(true);
  await act(async () => move.click());
  expect(request).toHaveBeenCalledTimes(3);
  await act(async () => container.querySelector<HTMLButtonElement>("fieldset button")!.click());
  expect(request.mock.calls[3][3]).toMatchObject({ preview: { rebind: { id: "one", ipa: "mine" } } });
  await rerender(panel(target));
  expect((await loaded(container)).value).toBe("mine");
  expect(container.querySelector("rt")?.textContent).toBe("private");
});
