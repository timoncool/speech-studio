import "./support/initialLanguage";
import { act } from "react";
import { MotionConfig } from "motion/react";
import { afterEach, expect, it, vi } from "vitest";
import FirstRun from "../src/components/setup/FirstRun";
import i18n from "../src/lib/i18n";
import { api, type SetupStatus } from "../src/lib/api";
import { audioSetup } from "../src/lib/modelVariants";
import { modelRoutes } from "../src/lib/modelRoutes";
import { mount } from "./support/mounted";

function inventory(...ids: string[]): SetupStatus {
  return {
    ready: false, updates: [], driverOk: true, downloadPending: 0, llamaBuild: "", llamaNote: null,
    modelsDir: "models", freeBytes: null, active: null,
    gpu: { cards: [], nvidia: false, cuda13Ok: false, minDriver: 0, minCompute: "" },
    components: ids.map(id => ({
      id, name: id, purpose: id, requirement: "required", delivery: "download",
      size: 1, installed: false, bytesOnDisk: 0, spaceNeeded: 1, missing: [],
    })),
  };
}

const language = i18n.language;
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it.each([false, true])("downloads the selected ASR model without retired libraries (upgrade: %s)", async upgrade => {
  const old = upgrade ? ["transcribe-engine", "transcribe-engine-cpu", "transcribe-engine-vulkan"] : [];
  const status = inventory(...old, "parakeet", "audiocpp-cpu", "langid", "silero-vad");
  status.components.push({ ...status.components[old.length], id: "parakeet-ultra", name: "Ultra", requirement: "optional" });
  const requests = vi.fn(async (url: string, init?: RequestInit) => {
    if (url.endsWith("/settings/ui-lang") && init?.method === "PUT") return new Response(null, { status: 204 });
    if (url.endsWith("/setup/download")) return Response.json({ code: "http_503", detail: "offline" }, { status: 503 });
    if (url.endsWith("/journal")) return Response.json({ tone: "error", text: "offline" });
    return Response.json({ error: "offline" }, { status: 503 });
  });
  vi.stubGlobal("fetch", requests);
  vi.spyOn(api, "setupStatus").mockResolvedValue(status);
  const download = vi.spyOn(api, "setupDownload");
  const { container, unmount } = await mount(<MotionConfig isStatic><FirstRun /></MotionConfig>);
  expect(container.textContent).not.toContain("transcribe-engine");
  expect(container.textContent?.includes(i18n.t("audioMigration.retired"))).toBe(upgrade);
  const radios = container.querySelectorAll<HTMLInputElement>('input[name="grp-parakeet"]');
  await act(async () => radios[1].click());
  await act(async () => { await i18n.changeLanguage("fr"); });
  expect(radios[1].checked).toBe(true);
  await act(async () => radios[0].click());
  expect(download).not.toHaveBeenCalled();
  await act(async () => radios[1].click());
  const button = Array.from(container.querySelectorAll("button")).find(b => b.textContent?.startsWith(i18n.t("setup.download")))!;
  await act(async () => button.click());
  expect(download.mock.calls).toEqual([[["audiocpp-cpu", "langid", "silero-vad", "parakeet-ultra"]]]);
  const posts = requests.mock.calls.filter(([url]) => url.endsWith("/setup/download"));
  expect(posts.map(([, init]) => JSON.parse(String(init?.body)))).toEqual([
    { ids: ["audiocpp-cpu", "langid", "silero-vad", "parakeet-ultra"] },
  ]);
  expect(JSON.stringify(requests.mock.calls)).not.toMatch(/transcribe-engine|transcribe\.cpp/);
  expect(container.textContent).toContain("offline");
  expect(radios[1].checked).toBe(true);
  await unmount();
  await i18n.changeLanguage(language);
});

it("cancels an optional ASR choice without starting a download", async () => {
  const status = inventory("parakeet", "parakeet-ultra", "audiocpp-cpu");
  for (const component of status.components) component.requirement = "optional";
  vi.stubGlobal("fetch", async () => Response.json({ error: "offline" }, { status: 503 }));
  vi.spyOn(api, "setupStatus").mockResolvedValue(status);
  const download = vi.spyOn(api, "setupDownload");
  const { container, unmount } = await mount(<MotionConfig isStatic><FirstRun /></MotionConfig>);
  const radios = container.querySelectorAll<HTMLInputElement>('input[name="grp-parakeet"]');
  expect(radios).toHaveLength(2);
  const pick = radios[0].closest("[data-setup-family]")!.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
  expect(pick.checked).toBe(false);
  const button = Array.from(container.querySelectorAll("button")).find(b => b.textContent?.trim() === i18n.t("setup.download"));
  expect(button?.disabled).toBe(true);
  await act(async () => radios[1].click());
  expect(radios[1].checked).toBe(true);
  expect(pick.checked).toBe(true);
  expect(button?.disabled).toBe(false);
  await act(async () => pick.click());
  expect(Array.from(radios).every(r=>!r.checked)).toBe(true);
  expect(button?.isConnected).toBe(true);
  expect(button?.disabled).toBe(true);
  expect(download).not.toHaveBeenCalled();
  await unmount();
});

it("retains model and language identity and never reports stale backend availability", () => {
  const row = { engine: "audio.cpp", model: "parakeet", route_id: "current", task: "asr", mode: "offline",
    backend: "cpu", usable: true, languages: ["fr", "ru"], packages: [] };
  const routes = [{ ...row, engine: "transcribe.cpp", route_id: "old" }, row];
  const status = { ...inventory(), engine_capabilities: { schema: 1, routes } };
  const result = audioSetup(status, i18n.t, null);
  expect(modelRoutes(result.status)).toEqual([row]);
  expect(routes).toHaveLength(2);
  const available = i18n.t("audioMigration.available", { list: "cpu" });
  expect(result.notice).toContain(available);
  expect(audioSetup(status, i18n.t, "offline").notice).not.toContain(available);
  row.usable = false;
  expect(audioSetup(status, i18n.t, null).notice).toContain(i18n.t("audioMigration.unavailable"));
});
