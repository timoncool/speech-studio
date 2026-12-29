import "./support/initialLanguage";
import { act, createElement } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { block, project } from "./support/factories";
import { speechApi } from "../src/lib/speech";
import { useSpeechProject } from "../src/lib/useSpeechProject";
import { type AuthorIpaRequest } from "../src/lib/ipaAnnotations";
import IpaAnnotationsPanel from "../src/components/speech/IpaAnnotationsPanel";

afterEach(() => vi.restoreAllMocks());

const text = "мир";
const selection = { from: 0, to: 3, expected: text };
const span = { start: 0, end: 3, source: text };
const response = { rev: 2, selection: span, pieces: [{ ...span, class: "proposal", reason: null,
  vowels: [{ start: 1, vowel: 0 }], options: [{ ipa: "mʲir", vowel: 0, origin: "lexical" }] }] };

async function editor() {
  const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  const digest = Array.from(new Uint8Array(hash), n => n.toString(16).padStart(2, "0")).join("");
  const request = vi.fn<AuthorIpaRequest>().mockImplementation(async (pid, block_id, rev) =>
    ({ pid, block_id, rev, writable: true, entries: [], stale: [], digest }));
  const suggest = vi.fn().mockResolvedValue(response);
  const onChanged = vi.fn();
  const saved = project([block("a", text), block("b", "neighbor")]);
  vi.spyOn(speechApi, "get").mockResolvedValue(saved);
  const put = vi.spyOn(speechApi, "put").mockRejectedValue(new Error("unexpected write"));
  function Book({ pid, rev, dirty }: { pid: string; rev: number; dirty: boolean }) {
    const { project } = useSpeechProject(pid);
    if (!project) return null;
    const row = project.chapters[0].blocks[0];
    const target = { pid, rev, block_id: row.id, text: dirty ? row.text + "!" : row.text, lang: project.settings.lang };
    return createElement(IpaAnnotationsPanel, { target, selection, request, suggest, onChanged });
  }
  const panel = (pid: string, rev = 2, dirty = false) => createElement(Book, { pid, rev, dirty });
  const { container, rerender } = await mount(panel("one"));
  const start = () => container.querySelector<HTMLButtonElement>("section > div button")!;
  await vi.waitFor(() => expect(start()).not.toBeNull());
  return { container, start, request, suggest, onChanged, put, panel, rerender };
}

it("ignores a delayed response after switching projects and refuses unsaved source", async () => {
  const { container, start, suggest, panel, rerender, put } = await editor();
  let finish!: (reply: unknown) => void;
  suggest.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await act(async () => start().click());
  await rerender(panel("two"));
  await vi.waitFor(() => expect(start()).not.toBeNull());
  await act(async () => finish(response));
  expect(container.querySelector("input[type=radio]")).toBeNull();
  await rerender(panel("two", 2, true));
  await vi.waitFor(() => expect(container.querySelector("[role=alert]")).not.toBeNull());
  expect(start()).toBeNull();
  expect(suggest).toHaveBeenCalledTimes(1);
  expect(put).not.toHaveBeenCalled();
});

it("clears a rejected change without retry or loss of private input", async () => {
  const { container, start, request, onChanged, put } = await editor();
  const input = container.querySelector("input")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "personal");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => start().click());
  await act(async () => container.querySelector<HTMLInputElement>("input[type=radio]")!.click());
  request.mockResolvedValueOnce({ preview: true, rev: 2 }).mockRejectedValueOnce(new Error("http_409"));
  const action = () => container.querySelector<HTMLButtonElement>("section > div fieldset button")!;
  await act(async () => action().click());
  await act(async () => action().click());
  expect(request).toHaveBeenCalledTimes(3);
  expect(request.mock.calls[2][3]).toMatchObject({ change: { create: { ipa: "mʲir" } } });
  expect(container.querySelector("[role=alert]")).not.toBeNull();
  expect(container.querySelector("input[type=radio]")).toBeNull();
  expect(input.value).toBe("personal");
  expect(onChanged).not.toHaveBeenCalled();
  expect(put).not.toHaveBeenCalled();
});

it("discards a checked reading when the revision changes", async () => {
  const { container, start, request, panel, rerender } = await editor();
  await act(async () => start().click());
  await act(async () => container.querySelector<HTMLInputElement>("input[type=radio]")!.click());
  request.mockResolvedValueOnce({ preview: true, rev: 2 });
  await act(async () => container.querySelector<HTMLButtonElement>("section > div fieldset button")!.click());
  await rerender(panel("one", 3));
  await vi.waitFor(() => expect(start()).not.toBeNull());
  expect(container.querySelector("input[type=radio]")).toBeNull();
  expect(request.mock.calls[2]).toEqual(["one", "a", 3]);
});
