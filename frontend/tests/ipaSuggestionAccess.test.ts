import "./support/initialLanguage";
import { act, createElement } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import IpaSuggestionAccess from "../src/components/speech/IpaSuggestionAccess";
import { OPEN_SETTINGS_EVENT } from "../src/lib/settingsNav";
import i18n from "../src/lib/i18n";

it("does not grant access from installed sources or opening model settings", async () => {
  const change = vi.fn();
  const render = (enabled: boolean) => createElement(IpaSuggestionAccess, {
    enabled, change, disabled: false, sources: [
      { id: "uccharan_stress_ru", version: "1.2.2", license: "CC-BY-SA-4.0", status: "verified", reason: null },
      { id: "ruaccent_homographs", version: "abc", license: "MIT", status: "unavailable", reason: "input_missing" },
      { id: "ruaccent_yo_homographs", version: "abc", license: "MIT", status: "unavailable", reason: "invalid_sha256" },
    ],
  });
  const { container, rerender } = await mount(render(false));
  const toggle = container.querySelector("input")!;
  expect(toggle.checked).toBe(false);
  expect(container.querySelector("ul")).toBeNull();
  const settings = vi.fn();
  window.addEventListener(OPEN_SETTINGS_EVENT, settings, { once: true });
  await act(async () => container.querySelector("button")!.click());
  expect(settings.mock.calls[0][0].detail).toBe("models");
  expect(change).not.toHaveBeenCalled();
  await act(async () => toggle.click());
  expect(change.mock.calls).toEqual([[true]]);
  await rerender(render(true));
  const rows = container.querySelectorAll("li");
  expect(rows).toHaveLength(3);
  expect(rows[0].textContent).toContain("1.2.2 · CC-BY-SA-4.0");
  expect(rows[0].textContent).toContain(i18n.t("ipaLocal.verified"));
  expect(rows[1].textContent).toContain(i18n.t("ipaLocal.missing"));
  expect(rows[2].textContent).toContain(i18n.t("ipaLocal.invalid"));
  await act(async () => toggle.click());
  expect(change.mock.calls).toEqual([[true], [false]]);
});
