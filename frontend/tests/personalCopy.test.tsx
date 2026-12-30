import { act, useMemo } from "react";
import { afterEach, expect, it, vi } from "vitest";
import ExportDialog from "../src/components/speech/ExportDialog";
import { ActingContext } from "../src/lib/performance/editor";
import { useActingSession } from "../src/lib/performance/session";
import { connectPerformance, refreshPerformance, type PerformanceIPC } from "../src/lib/performance/transport";
import type { SpeechProject } from "../src/lib/speech";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en" }, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en", t: (key: string) => key } }),
}));

const project = { chapters: [], settings: { loudness: "off" } } as unknown as SpeechProject;
const flush = vi.fn(async () => {});
const snapshot = (pid: string, rev: number) => ({
  pid, rev, ttl_seconds: 600, m1: true, m2: false, capture: false, roles: [], blocks: [],
});
const open = vi.fn(async (pid: string, _editor: string, rev: number) => snapshot(pid, rev));
const ipc: PerformanceIPC = { open, close: vi.fn(), unlink: vi.fn() };
connectPerformance(ipc, () => true);
afterEach(() => {
  delete ipc.personal;
  vi.unstubAllGlobals();
  refreshPerformance(true);
});

function Editor({ pid = "book", revision = 3 }) {
  const installed = useMemo(() => ({ project, revision, current: () => true, sending: () => false }), [revision]);
  const session = useActingSession(pid, installed);
  return <ActingContext.Provider value={session?.context ?? null}>
    <ExportDialog pid={pid} project={project} flush={flush} onChange={vi.fn()} onDone={vi.fn()}
      onClose={vi.fn()} onVoiceMissing={vi.fn()} />
  </ActingContext.Provider>;
}

async function screen(available = true) {
  open.mockClear();
  const preview_id = crypto.randomUUID();
  const groups = { notes: false, samples: true, transcripts: false };
  const losses = ["samples_unavailable", "library_voices_not_embedded"];
  const preview = { preview_id, revision: 3, groups, losses, expires_at: Math.floor(Date.now() / 1000) + 300 };
  const commit = vi.fn(async (): Promise<unknown> => ({ saved: true, file: "personal-only.speechproj", bytes: 20 }));
  const personal = vi.fn<NonNullable<PerformanceIPC["personal"]>>(async (_pid, _editor, _revision, body) => {
    const request = body as { personal: { op: string } };
    return request.personal.op === "preview" ? structuredClone(preview) : commit();
  });
  if (available) ipc.personal = personal;
  const http = vi.fn();
  vi.stubGlobal("fetch", http);
  const view = await mount(<Editor />);
  const button = (key: string) => [...view.container.querySelectorAll("button")].find(b => b.textContent === "personalCopy." + key);
  const click = async (key: string) => act(async () => { button(key)!.click(); });
  const toggle = async (name: string) => act(async () => {
    view.container.querySelector<HTMLInputElement>(`input[name="${name}"]`)!.click();
  });
  await click("title");
  expect(button("preview")!.disabled).toBe(true);
  if (available) await toggle("samples");
  return { ...view, click, toggle, button, http, personal, commit, preview };
}

it("keeps the portable project available without a native personal method", async () => {
  const { container, button, click, http } = await screen(false);
  expect(open).toHaveBeenCalledOnce();
  expect(container.textContent).toContain("personalCopy.unavailable");
  await click("preview");
  expect(button("preview")!.disabled).toBe(true);
  expect(http).not.toHaveBeenCalled();
  await click("portable");
  expect(container.textContent).toContain("speech.packRun");
});

it("flushes, reviews coded losses and commits exactly once with fresh request identity", async () => {
  const { container, button, click, personal, preview, http, commit } = await screen();
  let release!: () => void;
  flush.mockImplementationOnce(() => new Promise<void>(resolve => { release = resolve; }));
  await click("preview");
  expect(personal).not.toHaveBeenCalled();
  expect(http).not.toHaveBeenCalled();
  await act(async () => release());
  for (const code of preview.losses) expect(container.textContent).toContain("personalCopy." + code);
  await act(async () => { button("accept")!.click(); button("accept")!.click(); });
  expect(commit).toHaveBeenCalledTimes(1);
  expect(http).not.toHaveBeenCalled();
  expect(open).toHaveBeenCalledOnce();
  expect(personal).toHaveBeenCalledTimes(2);
  const editor = open.mock.calls[0][1];
  expect(editor).toBeTruthy();
  for (const call of personal.mock.calls) {
    expect(call).toHaveLength(4);
    expect(call.slice(0, 3)).toEqual(["book", editor, 3]);
  }
  const [first, second] = personal.mock.calls.map(call => call[3] as { personal: { request_id: string } });
  const common = { groups: preview.groups, expected_revision: 3, request_id: expect.any(String) };
  expect(first).toEqual({ audio: true, personal: { ...common, op: "preview" } });
  expect(second).toEqual({ audio: true, personal: { ...common, op: "commit", confirmed: true,
    preview_id: preview.preview_id, accepted_losses: preview.losses } });
  expect(first.personal.request_id).not.toBe(second.personal.request_id);
  expect(container.textContent).toContain("personalCopy.saved");
  expect(container.textContent).not.toContain("personal-only");
});

it.each([["403", "denied"], ["409", "changed"], ["410", "expired"], [Error("409"), "changed"]] as const)("requires fresh review after %s and cancelled Save As", async (status, key) => {
  const { container, click, button, commit } = await screen();
  commit.mockRejectedValueOnce(status).mockResolvedValueOnce({ saved: false, file: null, bytes: 0 });
  for (const notice of [key, "cancelled", "saved"]) {
    await click("preview");
    await click("accept");
    expect(container.textContent).toContain("personalCopy." + notice);
    expect(button("accept")).toBeUndefined();
  }
});

it("rejects mismatched or unknown plans and forgets approval on edits and session changes", async () => {
  const { preview, click, button, toggle, container, rerender, commit } = await screen();
  preview.groups.notes = true;
  await click("preview");
  expect(container.textContent).toContain("personalCopy.failed");
  preview.groups.notes = false;
  preview.losses.push("unknown_private_value");
  await click("preview");
  expect(container.textContent).toContain("personalCopy.unknown");
  expect(container.textContent).not.toContain("unknown_private_value");
  preview.losses.pop();
  for (const key of ["audio", "notes"]) {
    await click("preview");
    expect(button("accept")).toBeDefined();
    await toggle(key);
    expect(button("accept")).toBeUndefined();
    await toggle(key);
  }
  await click("preview");
  await rerender(<Editor revision={4} />);
  expect(button("accept")).toBeUndefined();
  await rerender(<Editor />);
  await toggle("samples");
  await click("preview");
  await act(async () => refreshPerformance(false));
  expect(button("accept")).toBeUndefined();
  expect(button("preview")!.disabled).toBe(true);
  await act(async () => refreshPerformance(true));
  await toggle("samples");
  await click("preview");
  await rerender(<Editor pid="other" />);
  expect(button("accept")).toBeUndefined();
  expect(commit).not.toHaveBeenCalled();
});

it("does not submit consent after failed save or show a late receipt in another project", async () => {
  const { click, commit, container, rerender } = await screen();
  await click("preview");
  flush.mockRejectedValueOnce(Error("write"));
  await click("accept");
  expect(commit).not.toHaveBeenCalled();
  expect(container.textContent).toContain("personalCopy.saveFailed");
  let resolve!: (response: unknown) => void;
  commit.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  await click("preview");
  await click("accept");
  await rerender(<Editor pid="other" />);
  await act(async () => resolve({ saved: true, file: "personal-old.speechproj", bytes: 20 }));
  expect(container.textContent).not.toContain("personalCopy.saved");
});
