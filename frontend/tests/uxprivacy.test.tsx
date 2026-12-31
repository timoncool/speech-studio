// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import PrivacySection, { HubPrivacyChoices } from "../src/components/settings/PrivacySection";
import { mount, unmountAll } from "./support/mounted";
import strings from "../src/locales/additions/uxprivacy.json";

const api = vi.hoisted(() => ({ capabilities: vi.fn(), setSelection: vi.fn() }));
vi.mock("../src/lib/api", () => ({ BASE: "", api }));
vi.mock("../src/lib/voices", () => ({ errorText: (error: Error) => error.message }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    i18n: { language },
    t: (key: string) => key.startsWith("uxprivacy.")
      ? strings.en.uxprivacy[key.slice(10) as keyof typeof strings.en.uxprivacy] : key,
  }),
}));

const request = vi.fn<typeof fetch>();
let sequence = 0;
let language: string;
const saved = {
  local_only: false, news: { enabled: true }, privacyError: null, items: [],
  telemetry: { enabled: false, acknowledged: false, disabledByEnv: false, install: "private-id" },
};
const selection = { cloud_ok_speech: "1", cloud_ok_director: "1", llm_provider: "local" };
beforeEach(() => {
  language = "en-x-" + ++sequence;
  api.capabilities.mockReset().mockResolvedValue({ selection });
  api.setSelection.mockReset();
  request.mockReset().mockImplementation(async () => Response.json(saved));
  vi.stubGlobal("fetch", request);
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
});
afterEach(async () => {
  await unmountAll();
  vi.unstubAllGlobals();
});

it("opens settings and the synthetic example without consent writes or a preview request", async () => {
  const { container } = await mount(<><PrivacySection /><HubPrivacyChoices networkOnly /></>);
  const boxes = Array.from(container.querySelectorAll("input"));
  expect(boxes.map(box => box.checked)).toEqual([false, true, false]);
  expect(boxes.map(box => document.getElementById(box.getAttribute("aria-describedby")!)?.textContent))
    .toEqual([strings.en.uxprivacy.statsOff, strings.en.uxprivacy.newsOn, strings.en.uxprivacy.online]);
  const details = container.querySelector("details")!;
  expect(details.open).toBe(false);
  await act(async () => details.querySelector("summary")!.click());
  expect(details.open).toBe(true);
  expect(details.textContent).toContain(strings.en.uxprivacy.sample);
  expect(container.textContent).not.toContain("private-id");
  expect(request.mock.calls).toEqual([["/v1/hub/state?lang=" + language, undefined]]);
  expect(api.capabilities).toHaveBeenCalledTimes(1);
  expect(api.setSelection).not.toHaveBeenCalled();
});

it("does not claim a refused local mode is saved and retries only the requested change", async () => {
  const { container } = await mount(<HubPrivacyChoices networkOnly />);
  const box = container.querySelector("input")!;
  request.mockResolvedValueOnce(new Response(null, { status: 403 }));
  await act(async () => box.click());
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("hub.saveFailed");
  expect(container.textContent).not.toContain(strings.en.uxprivacy.local);
  expect(box.checked).toBe(false);
  expect(box.disabled).toBe(true);
  const applied = { ...saved, local_only: true };
  request.mockImplementation(async () => Response.json(applied));
  await act(async () => container.querySelector("button")!.click());
  expect(request.mock.calls.filter(([url]) => url === "/v1/hub/privacy")
    .map(([, init]) => JSON.parse(String(init?.body)))).toEqual(
    Array(2).fill({ telemetry: false, news: true, local_only: true }));
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(box.checked).toBe(true);
  expect(container.textContent).toContain(strings.en.uxprivacy.local);
});

it("keeps the saved cloud grant on refusal and revokes only that stage on retry", async () => {
  const { container } = await mount(<PrivacySection />);
  const revoke = () => Array.from(container.querySelectorAll("button"))
    .find(button => button.textContent?.includes("privacy.stage_director"));
  api.setSelection.mockRejectedValueOnce(new Error("denied"))
    .mockResolvedValueOnce({ ...selection, cloud_ok_director: "0" });
  await act(async () => revoke()!.click());
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("denied");
  expect(revoke()!.parentElement?.textContent).toContain(strings.en.uxprivacy.allowed);
  await act(async () => revoke()!.click());
  expect(revoke()).toBeUndefined();
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(container.textContent).toContain(strings.en.uxprivacy.allowed);
  expect(api.setSelection.mock.calls).toEqual(Array(2).fill(["cloud_ok_director", "0"]));
  expect(request).toHaveBeenCalledTimes(1);
});
