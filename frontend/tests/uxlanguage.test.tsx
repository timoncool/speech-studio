// @vitest-environment happy-dom
import { act, type ComponentProps } from "react";
import { afterEach, expect, it, vi } from "vitest";
import TinyAsrLanguages from "../src/components/setup/TinyAsrLanguages";
import { api, type SetupStatus } from "../src/lib/api";
import type { Release } from "../src/lib/componentUpdates";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "ru", t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({
  i18n: { language: "ru" },
  t: (key: string, args?: { packs?: string }) => args?.packs || key,
}) }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const digest = "a".repeat(64);
const russian: Release = {
  unitId: "tinyasr-en-ru-uk", releaseId: "v1", variant: "q4_0", kind: "model",
  family: "audio", version: "1", backend: "any", label: { en: "pack" }, digest,
  installedReleaseId: null, selectedReleaseId: null, runningReleaseId: null, previousReleaseId: null,
  held: false, busy: false, restartRequired: false, reason: null, downloadBytes: 33400935,
  dependencies: [], actions: ["install"],
};
const multilingual = { ...russian, unitId: "tinyasr-en-es-it-pt" };
const installed = (row: Release): Release => ({
  ...row, installedReleaseId: "v1", selectedReleaseId: "v1", actions: ["hold"], downloadBytes: 0,
});
const catalogue = { revision: 1, check_status: "current", digest, status: "ok" };
type Props = ComponentProps<typeof TinyAsrLanguages>;
function panel(packages: Release[], props: Partial<Props> = {}, state: object = {}) {
  const status = { components: [], packages } as unknown as SetupStatus;
  const setup = { catalogue, ...state } as unknown as Props["setup"];
  return <TinyAsrLanguages status={status} setup={setup} selection="tinyasr" disabled={false}
    loadCap={vi.fn()} {...props} />;
}

it("distinguishes loading from a failed check and previews the Russian download without starting it", async () => {
  const network = vi.fn();
  vi.stubGlobal("fetch", network);
  const rows = [russian, multilingual];
  const { container, rerender } = await mount(panel(rows, {}, { catalogue: null }));
  const status = container.querySelector('[role="status"]')!;
  expect(status.textContent).toContain("uxlanguage.loading");
  expect(status.textContent).not.toContain("tinyAsrLanguages.unavailable");
  await rerender(panel(rows, {}, { catalogueErr: { op: "check", message: "offline" } }));
  expect(status.textContent).toContain("uxcomponents.network");
  await rerender(panel(rows));
  const select = container.querySelector<HTMLSelectElement>('[aria-label="tinyAsrLanguages.dictationLanguage"]')!;
  expect(select.selectedOptions[0].textContent).toContain("tinyAsrLanguages.interfaceLanguage · русский (ru)");
  expect(status.textContent).toContain("tinyasr-en-ru-uk · 33 units.mb");
  expect(status.textContent).not.toContain(multilingual.unitId);
  const details = container.querySelector("details")!;
  expect(details.open).toBe(false);
  await act(async () => container.querySelector<HTMLButtonElement>("section > button")!.click());
  expect(details.open).toBe(true);
  expect(container.querySelectorAll("article")).toHaveLength(1);
  await act(async () => container.querySelector<HTMLButtonElement>('button[aria-label^="up08.install:"]')!.click());
  expect(container.querySelector("[role=alertdialog]")).toBeTruthy();
  expect(network).not.toHaveBeenCalled();
});

it("keeps the saved input language separate from the UI and respects an explicit pack offline", async () => {
  const rows = [installed(russian), installed(multilingual)];
  const save = vi.spyOn(api, "setSelection").mockRejectedValueOnce(new Error("save failed")).mockResolvedValue({});
  const offline = { catalogue: { ...catalogue, check_status: "offline" } };
  const props = { dictationLanguage: "en", preferredPack: multilingual.unitId, loadCap: vi.fn() };
  const { container, rerender } = await mount(panel(rows, props, offline));
  const status = container.querySelector('[role="status"]')!;
  expect(status.textContent).toBe("английский (en) · " + multilingual.unitId);
  const select = container.querySelector<HTMLSelectElement>('[aria-label="tinyAsrLanguages.dictationLanguage"]')!;
  async function change() {
    await act(async () => {
      select.value = "es";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }
  await change();
  expect(container.querySelector("[role=alert]")?.textContent).toContain("save failed");
  expect(select.value).toBe("en");
  await change();
  expect(save).toHaveBeenLastCalledWith("tinyasr_dictation_lang", "es");
  expect(props.loadCap).toHaveBeenCalledOnce();
  await rerender(panel(rows, { ...props, dictationLanguage: "es" }, offline));
  expect(status.textContent).toBe("испанский (es) · " + multilingual.unitId);
});

it("returns from the exact field filter without overwriting dictation", async () => {
  const save = vi.spyOn(api, "setSelection");
  const { container } = await mount(panel([installed(russian), { ...russian, unitId: "tinyasr-zh" }],
    { initialLanguage: "zh-Hant", dictationLanguage: "uk" }));
  const details = container.querySelector("details")!;
  expect(details.open).toBe(true);
  expect(details.querySelector<HTMLSelectElement>("select")!.value).toBe("zh-Hant");
  await act(async () => details.querySelector<HTMLButtonElement>(":scope > button")!.click());
  expect(details.open).toBe(false);
  const select = container.querySelector<HTMLSelectElement>('[aria-label="tinyAsrLanguages.dictationLanguage"]')!;
  expect(document.activeElement).toBe(select);
  expect(select.value).toBe("uk");
  expect(save).not.toHaveBeenCalled();
});
