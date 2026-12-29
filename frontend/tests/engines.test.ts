import "./support/initialLanguage";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { createElement } from "react";
import { mount } from "./support/mounted";
import ModelsSection from "../src/components/setup/ModelsSection";
import i18n from "../src/lib/i18n";
import { BASE } from "../src/lib/api";
import { refreshEngines, subscribeEngines } from "../src/lib/engines";

describe("Drama on a low-memory card", () => {
  const old = { state: "outdated", canRepair: true, repairId: "library", currentVersion: null,
    expectedVersion: null, reason: "drama_runtime_unverified", ruIpa: false, zhPinyin: false };
  it.each([
    ["old server", undefined, true],
    ["Linux", null, true],
    ["macOS", undefined, false],
    ["unsupported", { ...old, state: "incompatible" }, false],
    ["no weights", old, false],
    ["no permission", { ...old, canRepair: false }, true],
    ["unconfirmed", { ...old, canRepair: null, repairId: null }, true],
    ["blank selector", { ...old, repairId: " " }, true],
    ["full installation selector", { ...old, repairId: "drama3" }, true],
  ] as const)("blocks full download and DLL repair: %s", async (_, dramaRuntime, installed) => {
    const component = { id: "drama3", name: "Drama", installed, fitsVram: false, delivery: "download",
      missing: installed ? [] : ["weights"], size: 9000000000, bytesOnDisk: 0, dramaRuntime };
    const fetchMock = vi.spyOn(globalThis, "fetch").mockImplementation(async url =>
      Response.json(url === BASE + "/setup/status"
        ? { components: [component], gpu: { cards: [] }, active: null, queue: { revision: 1, items: [] } }
        : { selection: {} }));
    onTestFinished(() => { fetchMock.mockRestore(); });
    const { container } = await mount(createElement(ModelsSection));
    const card = container.querySelector('[data-model="drama3"]')!;
    expect(card.textContent).toContain(i18n.t("setup.noVramShort"));
    expect(card.textContent).not.toContain(i18n.t("settings.redownload"));
    expect(card.textContent).not.toContain(i18n.t("dramaDll.repair"));
    expect(card.textContent).not.toContain(i18n.t("dramaDll.import"));
    if (!dramaRuntime) expect(card.textContent).not.toContain(i18n.t("dramaDll.library"));
  });
});

describe("the engines list of an open picker", () => {
  it("is read again after a download or a removal", () => {
    const read = vi.fn();
    const stop = subscribeEngines(read);
    refreshEngines();
    expect(read).toHaveBeenCalledTimes(1);
    stop();
    refreshEngines();
    expect(read).toHaveBeenCalledTimes(1);
  });
});
