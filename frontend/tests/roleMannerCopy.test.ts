import { act, createElement } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import RoleMannerCopy from "../src/components/performance/RoleMannerCopy";
import type { Role } from "../src/lib/performance/roleStyles";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

it("copies a used mood by role ID, isolating its axes from both roles sharing a voice", async () => {
  const roles: Role[] = [
    { character_id: "a", default: "fast@1", moods: { calm: "slow@1" } },
    { character_id: "b", default: "fast@1", moods: {} },
  ];
  const styles = ["fast", "slow"].map((id, index) => ({
    id, rev: 1, name: id, purpose: "style" as const, analyzerVersion: "1", sampleLang: "en",
    features: { pace: { low: 2 - index, high: 2 - index, confidence: 1, origin: "measured" as const, observations: ["private"] } },
  }));
  const copy = vi.fn();
  const { container } = await mount(createElement(RoleMannerCopy, { roles, styles, onCopy: copy }));
  const select = container.querySelector("select")!;
  expect(select.value).toBe("");
  await act(async () => {
    select.selectedIndex = 2;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(copy).toHaveBeenCalledWith({ style_rev: "slow@1", change: { copy: { name: "slow", axes: { pace: 1 } } } });
  copy.mock.calls[0][0].change.copy.axes.pace = 4;
  expect(styles[1].features.pace.low).toBe(1);
  expect(roles[0].moods.calm).toBe("slow@1");
});
