import { createElement } from "react";
import { expect, it, vi } from "vitest";
import VoiceConversionUnavailable from "../src/components/performance/VoiceConversionUnavailable";
import copy from "../src/locales/additions/fk046.json";
import { mount } from "./support/mounted";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

it("explains the limitation without offering conversion or a download", async () => {
  const { container } = await mount(createElement(VoiceConversionUnavailable));
  expect(container.textContent).toBe("fk046.conversion");
  expect(container.querySelector("button,a,input,[role=button]")).toBeNull();
  for (const locale of Object.values(copy)) expect(locale.fk046.conversion).not.toMatch(/RVC/i);
});
