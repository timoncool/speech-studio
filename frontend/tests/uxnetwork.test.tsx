// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProxySection from "../src/components/ProxySection";
import { api, type ProxyProbe, type ProxySettings } from "../src/lib/api";
import { mount } from "./support/mounted";

vi.mock("../src/components/cloud/CloudKeyTabs",()=>({HuggingFaceToken:()=>null}));
vi.mock("../src/lib/api", () => ({
  api: { proxySettings: vi.fn(), hfMirror: vi.fn(), saveProxy: vi.fn(), proxyTest: vi.fn() },
  ApiError: class extends Error {},
}));

vi.mock("react-i18next", () => {
  const t = (key: string, options?: { detail: string }) => options ? key + ": " + options.detail : key;
  return { useTranslation: () => ({ t }) };
});

const settings: ProxySettings = {
  mode: "system", kind: "http", url: "", password_set: false, problem: null, on: true,
};
const success = { ok: true, hf: true, openrouter: true };

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.mocked(api.proxySettings).mockResolvedValue(settings);
  vi.mocked(api.hfMirror).mockResolvedValue({ hf_mirror: "official", applied: true });
  vi.mocked(api.saveProxy).mockImplementation(async (form) => ({
    ...settings, mode: form.mode!, url: form.url ?? settings.url,
  }));
  vi.mocked(api.proxyTest).mockResolvedValue(success);
});

afterEach(() => {
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

async function renderNetwork() {
  const { container } = await mount(<ProxySection />);
  const button = (label: string) => Array.from(container.querySelectorAll("button"))
    .find((item) => item.textContent === label)!;
  const click = (label: string) => act(async () => button(label).click());
  const edit = (label: string, value: string) => act(async () => {
    const input = container.querySelector<HTMLInputElement>(`input[aria-label="${label}"]`)!;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const status = () => container.querySelector('[role="status"]')!.textContent;
  return { container, button, click, edit, status };
}

it("shows manual fields only in custom mode and applies system and off immediately", async () => {
  const { container, button, click, edit, status } = await renderNetwork();
  expect(container.querySelector("input")).toBeNull();
  await click("secrets.proxyModeCustom");
  expect(container.querySelectorAll("input")).toHaveLength(2);
  await edit("secrets.proxyUrl", "   ");
  expect(button("secrets.proxyTest").disabled).toBe(true);
  await edit("secrets.proxyUrl", " user@proxy.invalid:80 ");
  expect(button("secrets.proxyTest").disabled).toBe(false);
  expect(api.saveProxy).not.toHaveBeenCalled();
  await click("secrets.proxySave");
  expect(api.saveProxy).toHaveBeenCalledWith({ mode: "custom", kind: "http", url: "user@proxy.invalid:80" });
  const pending = Promise.withResolvers<ProxyProbe>();
  vi.mocked(api.proxyTest).mockReturnValueOnce(pending.promise);
  await click("secrets.proxyTest");
  await click("secrets.proxyModeOff");
  expect(api.saveProxy).toHaveBeenLastCalledWith({ mode: "off" });
  expect(container.querySelector("input")).toBeNull();
  expect(button("secrets.proxyTest").disabled).toBe(true);
  await act(async () => pending.resolve(success));
  expect(status()).toBe("");
  await click("secrets.proxyModeSystem");
  expect(api.saveProxy).toHaveBeenLastCalledWith({ mode: "system" });
  await click("secrets.proxyTest");
  expect(status()).toBe("uxnetwork.success");
});

it("allows correction and retry without echoing credentials in diagnostics", async () => {
  const secret = "synthetic-token";
  vi.mocked(api.proxyTest)
    .mockResolvedValueOnce({ ok: false, error: secret })
    .mockRejectedValueOnce(new Error(secret))
    .mockResolvedValueOnce({ ok: false, hf: true, openrouter: false, openrouter_error: secret });
  const { container, click, edit, status } = await renderNetwork();
  await click("secrets.proxyModeCustom");
  await edit("secrets.proxyUrl", "bad-address");
  await edit("secrets.proxyPassword", secret);
  await click("secrets.proxyTest");
  expect(status()).toBe("uxnetwork.invalid");
  expect(container.textContent).not.toContain(secret);
  await edit("secrets.proxyUrl", "user@proxy.invalid:80");
  expect(status()).toBe("");
  await click("secrets.proxyTest");
  expect(status()).toContain("secrets.proxyTestFailed");
  expect(container.textContent).not.toContain(secret);
  await click("uxnetwork.retry");
  expect(status()).toBe("uxnetwork.failed");
  expect(container.textContent).not.toContain(secret);
  await click("uxnetwork.retry");
  expect(status()).toBe("uxnetwork.success");
  await edit("secrets.proxyPassword", "");
  expect(status()).toBe("");
  await click("secrets.proxyTest");
  await click("SOCKS5");
  expect(status()).toBe("");
  expect(container.textContent).not.toContain("secrets.proxyReachable");
});

it("ignores a late success after the new address already failed", async () => {
  const first = Promise.withResolvers<ProxyProbe>();
  const second = Promise.withResolvers<ProxyProbe>();
  vi.mocked(api.proxyTest).mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
  const { click, edit, status } = await renderNetwork();
  await click("secrets.proxyModeCustom");
  await edit("secrets.proxyUrl", "first.invalid:80");
  await click("secrets.proxyTest");
  await edit("secrets.proxyUrl", "second.invalid:80");
  await click("secrets.proxyTest");
  expect(api.proxyTest).toHaveBeenLastCalledWith({ mode: "custom", kind: "http", url: "second.invalid:80" });
  await act(async () => second.resolve({ ok: false, hf: false, openrouter: false }));
  expect(status()).toBe("uxnetwork.failed");
  await act(async () => first.resolve(success));
  expect(status()).toBe("uxnetwork.failed");
});
