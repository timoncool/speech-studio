import { act, StrictMode } from "react";
import { describe, expect, it } from "vitest";
import Hint from "../src/components/Hint";
import { block, project, settings, take } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";
import { mount } from "./support/mounted";

describe("mounted TSX", () => {
  it("updates a real Hint portal and unmounts only its own tree", async () => {
    const sibling = document.body.appendChild(document.createElement("div"));
    try {
      const { container, rerender, unmount } = await mount(<Hint text="First" />);
      const anchor = container.querySelector<HTMLElement>('[role="button"]')!;
      await act(async () => anchor.focus());
      const tip = document.body.querySelector('[role="tooltip"]')!;
      expect(tip.parentElement).toBe(document.body);
      expect(tip.textContent).toBe("First");
      expect(anchor.getAttribute("aria-describedby")).toBe(tip.id);

      await rerender(<Hint text="Second" />);
      expect(tip.textContent).toBe("Second");
      await unmount();
      await unmount();
      expect(container.isConnected).toBe(false);
      expect(tip.isConnected).toBe(false);
      expect(sibling.isConnected).toBe(true);
    } finally {
      sibling.remove();
    }
  });

  it.each([1, 2])("starts clean despite omitted unmounts (pass %i)", async () => {
    expect(document.body.childElementCount).toBe(0);
    await mount(<div />);
    const { container } = await mount(<StrictMode><Hint text="Strict" /></StrictMode>);
    await act(async () => container.querySelector<HTMLElement>('[role="button"]')!.focus());
    expect(document.body.querySelector('[role="tooltip"]')?.textContent).toBe("Strict");
    expect(document.body.childElementCount).toBe(3);
  });
});

describe("speech fixtures and fake studio", () => {
  it("isolates nested data even when inputs and overrides are shared", () => {
    const takeData = { retried: ["first"] };
    const takes = [take(3, takeData)];
    const blocks = [block("a", "one", takes, { marker: "green" })];
    const shared = { settings: settings({ lang: "en" }) };
    const first = project(blocks, shared);
    const second = project(blocks, shared);
    takeData.retried.push("later");
    expect(takes[0].retried).toEqual(["first"]);
    takes[0].retried.push("again");
    expect(blocks[0].takes[0].retried).toEqual(["first"]);
    blocks[0].text = "edited";
    first.chapters[0].blocks[0].takes[0].retried.push("changed");
    first.settings.params.seed++;
    expect(second.chapters[0].blocks[0]).toMatchObject({
      text: "one", marker: "green", active: 3, takes: [{ retried: ["first"] }],
    });
    expect(second.settings.lang).toBe("en");
    expect(second.settings.params.seed).toBe(settings().params.seed);
  });

  it("saves a snapshot, isolates reads, projects and history, and refuses unknown ids", async () => {
    const initial = project([block("a", "one")]);
    const { speechApi, calls } = createFakeStudio({ p: initial, other: initial });
    initial.name = "external";
    const copy = await speechApi.get("p");
    const originalName = copy.name;
    expect(originalName).not.toBe(initial.name);
    copy.name = "saved";
    expect((await speechApi.get("p")).name).toBe(originalName);
    const saving = speechApi.put("p", copy, 7);
    copy.name = "unsaved";
    const saved = await saving;
    expect(saved.name).toBe("saved");
    saved.name = "local";
    expect((await speechApi.get("p")).name).toBe("saved");
    expect((await speechApi.get("other")).name).toBe(originalName);
    expect(calls.map(call => call.method)).toEqual(["get", "get", "put", "get", "get"]);
    expect(calls[2]).toMatchObject({ pid: "p", base: 7, project: { name: "saved" } });
    await expect(speechApi.get("missing")).rejects.toThrow("missing");
    await expect(speechApi.put("missing", copy)).rejects.toThrow("missing");
  });

  it("delivers two reads in reverse order with their request-time snapshots", async () => {
    const { speechApi, deferNext } = createFakeStudio({ p: project([], { name: "old" }) });
    const first = deferNext("get", "p");
    const second = deferNext("get", "p");
    const arrivals: string[] = [];
    const read = () => speechApi.get("p").then(answer => arrivals.push(answer.name));
    const earlier = read();
    await speechApi.put("p", project([], { name: "new" }));
    const later = read();
    second.resolve();
    await later;
    expect(arrivals).toEqual(["new"]);
    first.resolve();
    await earlier;
    expect(arrivals).toEqual(["new", "old"]);
  });

  it("rejects only the selected requests and does not commit a failed write", async () => {
    const original = project([]);
    const { speechApi, deferNext } = createFakeStudio({ p: original, other: original });
    const read = deferNext("get", "p");
    const write = deferNext("put", "p");
    expect(await speechApi.get("other")).toEqual(original);
    const reading = speechApi.get("p");
    const saving = speechApi.put("p", project([], { name: "failed" }));
    const error = new Error("offline");
    read.reject(error);
    await expect(reading).rejects.toBe(error);
    write.reject(error);
    await expect(saving).rejects.toBe(error);
    expect(await speechApi.get("p")).toEqual(original);
  });
});
