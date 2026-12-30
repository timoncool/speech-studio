import "./support/initialLanguage";
import { createElement } from "react";
import { describe, expect, it, vi } from "vitest";
import SampleCapture from "../src/components/performance/SampleCapture";
import { ActingContext, type ActingScope } from "../src/lib/performance/editor";
import { connectPerformance, currentWindow, ownerFor } from "../src/lib/performance/transport";
import type { Block } from "../src/lib/speech";
import { mount } from "./support/mounted";

const ticket = "12345678-1234-1234-1234-123456789abc";
const capture = vi.fn(async (_pid: string, _editor: string, _revision: number, action: string, body: Record<string, unknown>) => {
  if (action === "start") return { ticket };
  if (action === "stop") return { frames: 100, sample_rate: 16000 };
  if (action === "confirm") return { sample_id: ticket, storage: body.storage };
  if (action === "cancel") return { cancelled: true };
  throw Error(action);
});
connectPerformance({
  open: async (pid, _editor, rev) => ({ pid, rev, capture: true, blocks: [{ id: "line", role_id: null }] }),
  close: async () => {},
  unlink: async () => { throw Error("unexpected_unlink"); },
  capture,
}, () => true);

describe("confirmed line capture", () => {
  it.each([["ru", "Да, да"], ["zh", "是，是"]])("binds %s to its exact reading and revokes it with the owner", async (lang, text) => {
    const owner = ownerFor("book", currentWindow()!);
    await owner.open(3);
    const driver = owner.capture("line", null, 3, text, undefined, () => true)!;
    expect(driver.lineEnabled).toBe(false);
    await expect(driver.openLine()).rejects.toThrow("acting_forbidden");
    const recording = await driver.start({ purpose: "line", storage: "session", lang }, new AbortController().signal);
    await recording.stop();
    await recording.saveSample(1, 99, true);
    expect(driver.lineEnabled).toBe(true);
    expect(await driver.openLine()).toMatchObject({ from: 1, to: 99, reading: { id: "line", rev: 1 } });
    owner.close();
    expect(driver.lineEnabled).toBe(false);
    await expect(driver.openLine()).rejects.toThrow("acting_forbidden");
  });

  it("does not expose capture when the current scope has no driver", async () => {
    const scope: ActingScope = { role: null, source: "inherit", linkedTakes: [], actions: [],
      line: null, lineReason: "line_contract_missing" };
    const block = { id: "line", text: "Да, да", hidden: false, active: null } as Block;
    const view = await mount(createElement(ActingContext.Provider, {
      value: { pid: "book", revision: 3, scopes: new Map([["line", scope]]) },
    }, createElement(SampleCapture, { pid: "book", block, lang: "ru", locked: false })));
    expect(view.container.querySelector('[data-sample="open"]')).toBeNull();
    expect(view.container.textContent).toBeTruthy();
  });
});
