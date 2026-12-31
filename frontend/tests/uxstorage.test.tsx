import "./support/initialLanguage";
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { StorageMoveCard } from "../src/components/setup/ModelsSection";
import { api, BASE, type SetupStatus } from "../src/lib/api";
import { fmtBytes } from "../src/lib/format";
import i18n from "../src/lib/i18n";
import { mount } from "./support/mounted";

const path = "D:/" + "very-long-folder/".repeat(32) + "models";
const storage = { path, default_path: path, moved: false, free_bytes: null, used_bytes: null,
  job: { running: false, total_bytes: 0, copied_bytes: 0, error: null } };
const status = { modelsDir: "C:/models", freeBytes: 9000000, active: null,
  components: [{ id: "voice", size: 8000000, spaceNeeded: 5000000 }] } as unknown as SetupStatus;

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

async function renderStorage(data: unknown = storage, current = status) {
  const fetcher = vi.spyOn(globalThis, "fetch").mockImplementation(async url => {
    if (url !== BASE + "/setup/storage") throw new Error(String(url));
    return Response.json(data);
  });
  const onDone = vi.fn();
  const adopt = vi.fn();
  const ui = (snapshot: SetupStatus) => <StorageMoveCard status={snapshot} disabled={false} adopt={adopt} onDone={onDone} />;
  const view = await mount(ui(current));
  const button = (label: string) => Array.from(view.container.querySelectorAll("button")).find(b => b.textContent === label)!;
  const click = async (label: string) => act(async () => { button(label).click(); });
  const input = view.container.querySelector<HTMLInputElement>("input:not([readonly])")!;
  async function ask() {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, " E:/archive ");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(i18n.t("uxstorage.move"));
  }
  return { ...view, ui, fetcher, adopt, onDone, button, click, input, ask };
}

it("keeps the entire active path selectable and does not substitute catalog size or another disk's space", async () => {
  const { container } = await renderStorage();
  const active = container.querySelector<HTMLInputElement>("input[readonly]")!;
  active.focus();
  expect(active.value).toBe(path);
  expect(active.selectionEnd).toBe(path.length);
  expect(container.textContent).toContain(i18n.t("uxstorage.unknown"));
  expect(container.textContent).toContain(i18n.t("downloads.freeUnknown"));
  expect(container.textContent).not.toContain(fmtBytes(9000000));
  expect(container.textContent).not.toContain(fmtBytes(8000000));
});

it("preserves the destination on either cancellation and adopts only a picked import", async () => {
  const browse = vi.spyOn(api, "setupBrowse").mockResolvedValueOnce({ picked: false, imported: [], files: 0, errors: [], status })
    .mockResolvedValueOnce({ picked: true, imported: ["voice"], files: 1, errors: [], status });
  const view = await renderStorage();
  await view.ask();
  expect(view.container.querySelector('[role="alertdialog"]')?.textContent).toContain("E:/archive");
  await view.click(i18n.t("common.cancel"));
  await view.click(i18n.t("uxstorage.ready"));
  expect(view.input.value).toBe(" E:/archive ");
  expect(view.adopt).not.toHaveBeenCalled();
  expect(view.fetcher).toHaveBeenCalledTimes(1);
  await view.click(i18n.t("uxstorage.ready"));
  expect(browse).toHaveBeenCalledWith();
  expect(view.adopt).toHaveBeenCalledWith(status);
  expect(view.onDone).not.toHaveBeenCalled();
});

it("blocks confirmation if a download starts and shows its progress", async () => {
  const view = await renderStorage();
  await view.ask();
  await view.rerender(view.ui({ ...status, active: { status: "downloading", downloaded: 3, total: 4 } } as SetupStatus));
  expect(view.container.querySelector("progress")?.value).toBe(0.75);
  expect(view.button(i18n.t("setup.storageMoveBtn")).disabled).toBe(true);
  await view.click(i18n.t("setup.storageMoveBtn"));
  expect(view.fetcher).toHaveBeenCalledTimes(1);
});

it("shows a single download deficit without charging the move against the source volume", async () => {
  const view = await renderStorage({ ...storage, free_bytes: 2000000, used_bytes: 6000000 },
    { ...status, active: { status: "failed", errorCode: "disk_space", ids: ["voice"] } } as SetupStatus);
  expect(view.container.querySelectorAll('[role="alert"]')).toHaveLength(1);
  expect(view.container.textContent).toContain(fmtBytes(3000000));
  expect(view.container.textContent).toContain(fmtBytes(6000000));
  await view.ask();
  expect(view.button(i18n.t("setup.storageMoveBtn")).disabled).toBe(false);
});

it("allows retry after refusal, locks while copying and refreshes only after completion", async () => {
  vi.useFakeTimers();
  const view = await renderStorage();
  await view.ask();
  view.fetcher.mockResolvedValueOnce(Response.json({ detail: "in use" }, { status: 409 }));
  await view.click(i18n.t("setup.storageMoveBtn"));
  expect(view.container.querySelector('[role="alert"]')?.textContent).toContain("in use");
  expect(view.input.value).toBe(" E:/archive ");
  view.fetcher.mockResolvedValueOnce(Response.json({ ok: true }, { status: 202 }))
    .mockResolvedValueOnce(Response.json({ ...storage, job: { running: true, total_bytes: 10, copied_bytes: 4 } }))
    .mockResolvedValueOnce(Response.json({ ...storage, moved: true, path: "E:/archive/Speech Studio models/models" }));
  await view.click(i18n.t("uxstorage.move"));
  await view.click(i18n.t("setup.storageMoveBtn"));
  expect(view.fetcher).toHaveBeenCalledWith(BASE + "/setup/storage/move",
    expect.objectContaining({ method: "POST", body: JSON.stringify({ target: "E:/archive" }) }));
  expect(view.container.querySelector("progress")?.value).toBe(0.4);
  expect(view.button(i18n.t("uxstorage.move")).disabled).toBe(true);
  expect(view.onDone).not.toHaveBeenCalled();
  await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
  expect(view.onDone).toHaveBeenCalledTimes(1);
  expect(view.container.querySelector<HTMLInputElement>("input[readonly]")?.value).toBe("E:/archive/Speech Studio models/models");
});
