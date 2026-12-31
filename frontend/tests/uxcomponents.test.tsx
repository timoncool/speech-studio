// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act, type ComponentProps } from "react";
import { afterEach, expect, it, vi } from "vitest";
import ComponentUpdates from "../src/components/setup/ComponentUpdates";
import DeviceTargets from "../src/components/setup/DeviceTargets";
import PresetsSection from "../src/components/setup/PresetsSection";
import { api, BASE, type SetupStatus } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import type { ModelRoute, Package } from "../src/lib/modelRoutes";
import { mount } from "./support/mounted";

afterEach(() => { vi.restoreAllMocks(); });

function button(root: HTMLElement, label: string) {
  return [...root.querySelectorAll("button")].find(item => item.textContent === label)!;
}

const digest = "a".repeat(64);
function catalogue(failed = false) {
  const runCatalogue = vi.fn();
  const refresh = vi.fn();
  const setup = {
    catalogue: { revision: 273, digest, status: "built-in", check_status: failed ? "unavailable" : "current" },
    catalogueErr: failed ? { op: "check", message: "network" } : null,
    runCatalogue, refresh, loadCatalogue: vi.fn(),
  } as unknown as ComponentProps<typeof ComponentUpdates>["setup"];
  const packages = [{
    digest, unitId: "engine", releaseId: "v2", version: "2", variant: "cpu", kind: "engine",
    family: "tts", backend: "cpu", label: { en: "Local engine" }, installedReleaseId: null,
    selectedReleaseId: null, runningReleaseId: null, previousReleaseId: null, reason: null,
    held: false, busy: false, restartRequired: false, downloadBytes: 4096, dependencies: [], actions: ["install"],
  }];
  const ui = (freeBytes: number | null) => <ComponentUpdates selection="cpu" disabled={false}
    setup={setup} status={{ freeBytes, packages } as unknown as SetupStatus} loadCap={vi.fn()} />;
  return { ui, runCatalogue, refresh };
}

it("retries only the catalogue check after a network failure, retaining offline choice", async () => {
  const { ui, runCatalogue, refresh } = catalogue(true);
  const { container } = await mount(ui(null));
  expect(container.querySelectorAll('[role="alert"]')).toHaveLength(1);
  expect(container.querySelector('[role="alert"]')!.textContent).toContain(i18n.t("uxcomponents.network"));
  const details = container.querySelector("details")!;
  expect(details.open).toBe(false);
  expect(details.textContent).toContain("273");
  await act(async () => { container.querySelector("input")!.click(); });
  await act(async () => { button(container, i18n.t("uxcomponents.again")).click(); });
  expect(runCatalogue.mock.calls).toEqual([["check", { offline: true }]]);
  expect(refresh).not.toHaveBeenCalled();
});

it("distinguishes unknown free space from one deficit and retains the reviewed package on reload", async () => {
  const { ui, refresh } = catalogue();
  const { container, rerender } = await mount(ui(null));
  await act(async () => { button(container, i18n.t("up08.install")).click(); });
  const dialog = container.querySelector<HTMLElement>('[role="alertdialog"]')!;
  expect(dialog.textContent).toContain(i18n.t("downloads.freeUnknown"));
  await rerender(ui(1024));
  expect(container.querySelectorAll('[role="alert"]')).toHaveLength(1);
  const confirm = button(dialog, i18n.t("up08.confirm"));
  expect(confirm.getAttribute("aria-disabled")).toBe("true");
  await act(async () => { button(dialog, i18n.t("up08.retry")).click(); });
  expect(refresh).toHaveBeenCalledOnce();
  await rerender(ui(4096));
  expect(dialog.isConnected).toBe(true);
  expect(dialog.textContent).toContain("Local engine");
  expect(confirm.getAttribute("aria-disabled")).toBe("false");
});

it("previews a global preset without writing until explicit application", async () => {
  vi.spyOn(api, "hwPresets").mockResolvedValue({
    current: "manual", hardware: { hasGpu: false, gpuName: "", totalRamGb: 16, totalVramGb: 0, recommended: "", reason: "" },
    presets: [{ id: "manual", title: "Manual", subtitle: "CPU" }, { id: "light", title: "Light", subtitle: "Low RAM" }],
  });
  const apply = vi.spyOn(api, "applyPreset").mockResolvedValue({ ok: true, id: "light", applied: [] });
  const { container } = await mount(<PresetsSection />);
  const select = container.querySelector("select")!;
  await act(async () => {
    select.value = "light";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(apply).not.toHaveBeenCalled();
  expect(container.querySelector('[role="status"]')!.textContent).toContain("Low RAM");
  await act(async () => { button(container, i18n.t("uxcomponents.apply")).click(); });
  expect(apply.mock.calls).toEqual([["light"]]);
});

it("keeps an unavailable GPU disabled and retries the manually chosen CPU without cloud writes", async () => {
  const cpu = "t1-" + "a".repeat(64);
  const gpu = "t1-" + "b".repeat(64);
  const route = { route_id: "ux-device", model: "local", mode: "offline", task: "tts", revision: "one",
    planned_backend: "cpu", requestedTargetId: gpu, plannedTargetId: cpu, targets: [
      { targetId: gpu, kind: "cuda", state: "missing", backend: "cuda", displayName: "Test GPU" },
      { targetId: cpu, kind: "cpu", state: "ready", backend: "cpu" },
    ] } as ModelRoute;
  const pkg: Package = { route_id: route.route_id, release_id: "v1", unitId: "local", variant: "cpu",
    revision: "one", generation: "one", targetId: cpu, installed: true, selected: true,
    busy: false, downloadBytes: 0, files: [], package: null };
  const fetcher = vi.spyOn(globalThis, "fetch").mockImplementation(async () => Response.json({ reason: "busy" }));
  const { container } = await mount(<DeviceTargets route={route} pkg={pkg} disabled={false} />);
  const [missing, manual] = container.querySelectorAll("input");
  expect(missing.disabled && missing.checked).toBe(true);
  expect(missing.labels![0].textContent).toContain(i18n.t("targetChoice.missing"));
  await act(async () => { manual.click(); });
  expect(fetcher).not.toHaveBeenCalled();
  const plan = button(container, i18n.t("deviceTargets.plan"));
  await act(async () => { plan.click(); });
  expect(manual.checked).toBe(true);
  expect(container.querySelector('[role="alert"]')!.textContent).toContain(i18n.t("up08.busy"));
  await act(async () => { plan.click(); });
  expect(fetcher.mock.calls).toHaveLength(2);
  for (const [url, init] of fetcher.mock.calls) {
    expect(url).toBe(BASE + "/engine/select");
    expect(JSON.parse(String(init?.body))).toMatchObject({ mode: "plan", targetId: cpu });
  }
});
