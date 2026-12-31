import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import type { Release } from "../src/lib/componentUpdates";

const digest = "b".repeat(64);
const previous = { unitId: "alpha", releaseId: "initial", variant: "bundle-cpu" };
const selected = { ...previous, unitId: "beta" };
const base: Release = {
  ...previous, label: { en: "First engine" }, kind: "engine", family: "audio", version: "1", backend: "cpu",
  digest, installedReleaseId: "initial", selectedReleaseId: null, previousReleaseId: "initial",
  runningReleaseId: "initial", selected, previous, running: [selected, previous],
  busy: true, held: false, restartRequired: false, reason: null, downloadBytes: 0,
  dependencies: [], actions: ["select", "rollback"],
};
const active: Release = {
  ...base, ...selected, label: { en: "Second engine" }, selectedReleaseId: "initial",
  previousReleaseId: null, actions: ["hold"],
};

async function show(packages: unknown[]) {
  const posts: unknown[] = [];
  const status = { active: null, components: [], updates: [], gpu: { cards: [] }, modelsDir: "models", packages };
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    const path = new URL(String(url), location.href).pathname;
    switch (path) {
      case "/settings/ui-lang": return Response.json({});
      case "/engine/capabilities": return Response.json({ selection: {} });
      case "/setup/status": return Response.json(status);
      case "/setup/catalogue": return Response.json({ revision: 1, digest, status: "updated", check_status: "idle" });
      case "/setup/download":
        posts.push(JSON.parse(String(init?.body)));
        return Response.json({ status });
      default: throw new Error(path);
    }
  });
  const { default: i18n } = await import("../src/lib/i18n");
  await i18n.changeLanguage("en");
  const { default: ModelsSection } = await import("../src/components/setup/ModelsSection");
  const { container } = await mount(<ModelsSection />);
  const engines = [...container.querySelectorAll<HTMLButtonElement>('[role="tab"]')]
    .find(tab => tab.textContent === i18n.t("engineTable.engines"))!;
  await act(async () => engines.click());
  const summary = [...container.querySelectorAll("summary")].find(el => el.textContent === i18n.t("up08.title"))!;
  await act(async () => summary.click());
  return { container, posts, t: i18n.t.bind(i18n) };
}

afterEach(() => { vi.unstubAllGlobals(); });

it("shows both live providers and restores only the exact previous variant", async () => {
  const { container, posts, t } = await show([base,
    { ...base, variant: "bundle-vulkan", backend: "vulkan", actions: ["rollback", "update"] }, active]);
  const articles = container.querySelectorAll("article");
  const alpha = "Provider First engine (alpha) · initial · bundle-cpu";
  const beta = "Provider Second engine (beta) · initial · bundle-cpu";
  for (const article of articles) {
    expect(article.textContent).toContain(t("up08.selected") + ": " + beta);
    expect(article.textContent).toContain(t("up08.running") + ": " + beta + "; " + alpha);
    expect(article.textContent).toContain(t("up08.previous") + ": " + alpha);
  }
  const buttons = (label: string) => [...container.querySelectorAll("button")].filter(b => b.textContent === label);
  expect(buttons(t("up08.update"))).toHaveLength(0);
  expect(buttons(t("up08.rollback"))).toHaveLength(1);
  await act(async () => buttons(t("up08.rollback"))[0].click());
  await act(async () => buttons(t("up08.confirm"))[0].click());
  expect(posts).toEqual([{ package: { ...previous, digest, action: "rollback", offline: false } }]);
});

const damaged: Release = {
  ...base, damaged: true, installedReleaseId: null, selected: null, previous: null,
  previousReleaseId: null, running: [], runningReleaseId: null, busy: false, actions: ["repair"],
};
const alternative: Release = {
  ...active, selected: null, selectedReleaseId: null, previous: null,
  running: [], runningReleaseId: null, busy: false, actions: ["select"],
};

it("repairs the damaged provider without disabling the verified alternative", async () => {
  const { container, posts, t } = await show([damaged, alternative]);
  const [broken, healthy] = container.querySelectorAll("article");
  expect(broken.textContent).toContain(t("providerVersions.damaged"));
  expect(broken.textContent).not.toContain(t("up08.installed") + ":");
  expect(healthy.textContent).toContain(t("up08.select"));
  const click = async (label: string) => {
    const button = [...broken.querySelectorAll("button")].find(b => b.textContent === label);
    await act(async () => button!.click());
  };
  await click(t("up08.repair"));
  await click(t("up08.confirm"));
  expect(posts).toEqual([{ package: { ...previous, digest, action: "repair", offline: false } }]);
});

it("does not invent repair or running coordinates for a busy damaged package", async () => {
  const { container, t } = await show([{ ...damaged, busy: true, actions: [] }, alternative]);
  const broken = container.querySelector("article")!;
  expect(broken.textContent).toContain(t("providerVersions.damaged"));
  expect(broken.textContent).not.toContain(t("up08.running") + ":");
  expect(broken.querySelector("button")).toBeNull();
});

it("rejects rollback coordinates pointing to a damaged version", async () => {
  const { container } = await show([damaged, { ...alternative, previous }]);
  expect(container.querySelector('[role="alert"]')).not.toBeNull();
  expect(container.querySelector("article")).toBeNull();
});

it.each([
  { selected: { ...selected, unitId: "D:/secret" } },
  { previous: { ...previous, variant: "unknown" } },
  { running: [null] },
  { running: [selected, selected] },
])("rejects malformed generation references", async invalid => {
  const { container } = await show([{ ...base, ...invalid }, active]);
  expect(container.querySelector('[role="alert"]')).not.toBeNull();
  expect(container.querySelector("article")).toBeNull();
  expect(container.textContent).not.toContain("secret");
});

it("keeps release-only status and rollback for older servers", async () => {
  const legacy = { ...base };
  delete legacy.selected;
  delete legacy.previous;
  delete legacy.running;
  const { container, t } = await show([legacy]);
  expect(container.textContent).toContain(t("up08.previous") + ": initial");
  expect(container.textContent).toContain(t("up08.rollback"));
});
