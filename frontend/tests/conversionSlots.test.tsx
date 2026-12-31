// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import type { VoiceEntry } from "../src/lib/api";
import type { ProfileProps } from "../src/lib/modelRoutes";
import { mount } from "./support/mounted";

vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));

// Supply the discovered modules, not the route checks or the slot component.
vi.mock("../src/lib/modelRoutes", async importOriginal => {
  const routes = await importOriginal<typeof import("../src/lib/modelRoutes")>();
  const registry = routes.buildProfileRegistry(Object.fromEntries(["first", "second"].map(slug => [
    `../components/profiles/${slug}.tsx`,
    {
      identity: { slug, stages: ["vc"] as const },
      Renderer: (props: ProfileProps) => <output data-stage={props.stage} data-release={props.release_id}
        data-allowed={props.allowed} data-fields={JSON.stringify([props.session, props.request, props.rules])} />,
    },
  ])));
  return {
    ...routes,
    resolveProfile: (...args: Parameters<typeof routes.resolveProfile>) =>
      routes.resolveProfile(args[0], args[1], args[2], args[3], registry),
  };
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function method(slug: string) {
  const route_id = "r1-" + (slug === "first" ? "a" : "b").repeat(64);
  const release_id = slug + "-base";
  return {
    route_id, release_id, engine: "local", model: slug, task: "vc", mode: "offline",
    profile_stage: "vc", profile_slug: slug, generation: "g1", planned_backend: "cpu", backend: "cpu",
    running: true, usable: true, selectable: true, profile_params: { session: {}, request: {} },
    packages: [{ route_id, release_id, generation: "g1", installed: true, selected: true, variant: "base" }],
  };
}

async function setup(routes = [method("first"), method("second")], revoked = false, pending = false) {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const voices = ["Source", "Target", "Denied", "Variant", "Same"].map(name => ({
    name, revision: name + "1", audio_revision: (name === "Same" ? "Source" : name) + "2",
    card: { lang: "en", kind: "clone", variant_of: name === "Variant" ? "Denied" : "",
      consent: name === "Denied" || (revoked && name === "Source") ? "" : "own" },
  } as VoiceEntry));
  const requests: Record<string, unknown>[] = [];
  const kept = vi.fn();
  const closed = vi.fn();
  const samples: AbortSignal[] = [];
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    switch (path) {
      case "/settings/ui-lang":
      case "/journal": return Response.json({});
      case "/voices": return Response.json({ voices, broken: [] });
      case "/engine/capabilities": return Response.json({ engine_capabilities: { schema: 1, routes } });
      case "/voices/transfer":
        requests.push(JSON.parse(String(init?.body)));
        return Response.json({ job_id: "slot-" + requests.length });
      case "/voices/transfer/sample":
        samples.push(init!.signal!);
        if (pending) return new Promise<Response>((_, reject) => {
          init!.signal!.addEventListener("abort", () => reject(new DOMException("closed", "AbortError")), { once: true });
        });
        return new Response(new Blob(["sample"], { type: "audio/wav" }));
      default: throw new Error(path);
    }
  });
  const { api } = await import("../src/lib/api");
  const { default: VoiceTransfer } = await import("../src/components/voices/VoiceTransfer");
  const { default: i18n } = await import("../src/lib/i18n");
  const { container, unmount } = await mount(<VoiceTransfer source={voices[0]} onClose={closed} onKept={kept} />);
  const button = (label: string) => [...container.querySelectorAll("button")].find(b => b.textContent === label)!;
  const click = async (label: string) => {
    expect(button(label).disabled).toBe(false);
    await act(async () => button(label).click());
  };
  await click(i18n.t("uxtransfer.replace"));
  const preview = () => container.querySelector<HTMLAudioElement>(`audio[aria-label="${i18n.t("voices.transferPreview")}"]`);
  const select = async (index: number, value: string) => {
    const control = container.querySelectorAll("select")[index];
    await act(async () => {
      control.value = value;
      control.dispatchEvent(new Event("change", { bubbles: true }));
    });
  };
  const generate = i18n.t("voices.transferGenerate");
  return { preview, api, button, click, select, generate, requests, kept, container, unmount, samples, closed, i18n };
}

it("binds only authorized recordings and drops a played trial when switching methods", async () => {
  const { api, select, requests, container, preview, click, generate, kept, button } = await setup();
  vi.spyOn(api, "watchJob").mockImplementation(async () => ({
    id: "trial", recipe: { ...requests.at(-1), reference_id: "cut" },
  }));
  expect(container.querySelector("textarea")).toBeNull();
  expect([...container.querySelector("select")!.options].map(o => o.value)).toEqual(["", "Target"]);
  await select(0, "Target");
  await select(1, method("first").route_id);
  const output = container.querySelector("output")!;
  expect(output.dataset.stage).toBe("vc");
  expect(output.dataset.allowed).toBe("false");
  expect(JSON.parse(output.dataset.fields!)).toEqual([{}, {}, { session: {}, request: {} }]);
  await click(generate);
  expect(requests[0]).toEqual({ mode: "conversion", source: "Source", source_revision: "Source1",
    target: "Target", target_revision: "Target1", method: method("first").route_id, generation: "g1" });
  await act(async () => { preview()!.dispatchEvent(new Event("ended")); });
  await select(1, method("second").route_id);
  expect(container.querySelector("output")!.dataset.release).toBe("second-base");
  expect(preview()).toBeNull();
  expect(button(generate).disabled).toBe(false);
  expect(kept).not.toHaveBeenCalled();
});

it("blocks revoked source consent even with a verified converter", async () => {
  const { container, button, generate, requests } = await setup(undefined, true);
  expect(container.querySelector("select")).toBeNull();
  expect(button(generate).disabled).toBe(true);
  expect(requests).toHaveLength(0);
});

it("rejects reading, cloning, ambiguous, unprobed and unregistered routes", async () => {
  const first = method("first");
  for (const rows of [
    [{ ...first, task: "tts" }], [{ ...first, task: "clon" }], [first, first],
    [{ ...first, running: false }], [{ ...first, packages: [] }], [method("absent")],
    [{ ...first, generation: "g2" }],
  ]) {
    const { container, button, generate, requests, unmount } = await setup(rows);
    expect(container.querySelector('[role="alert"]')).not.toBeNull();
    expect(button(generate).disabled).toBe(true);
    expect(requests).toHaveLength(0);
    await unmount();
  }
});

it("cancels the admitted conversion without fetching audio or switching to reading", async () => {
  const { api, select, click, generate, samples, kept, i18n, container, preview } = await setup();
  const { JobCancelledError } = await import("../src/lib/api");
  let cancel: () => void;
  vi.spyOn(api, "watchJob").mockImplementation(() => new Promise<never>((_, reject) => {
    cancel = () => reject(new JobCancelledError());
  }));
  const stop = vi.spyOn(api, "cancelJob").mockImplementation(async id => {
    cancel();
    return { id, status: "cancelled" as const };
  });
  await select(0, "Target");
  await select(1, method("first").route_id);
  await click(generate);
  await click(i18n.t("jobs.cancel"));
  expect(stop).toHaveBeenCalledWith("slot-1");
  expect(container.querySelector("textarea")).toBeNull();
  expect(preview()).toBeNull();
  expect(samples).toHaveLength(0);
  expect(kept).not.toHaveBeenCalled();
});

it("aborts the preview request on close and never keeps it", async () => {
  const { api, requests, select, click, generate, container, samples, unmount, closed, kept, i18n } =
    await setup(undefined, false, true);
  vi.spyOn(api, "watchJob").mockImplementation(async () => ({
    id: "trial", recipe: { ...requests.at(-1), reference_id: "cut" },
  }));
  await select(0, "Target");
  await select(1, method("first").route_id);
  await click(generate);
  expect(samples).toHaveLength(1);
  await act(async () => {
    [...container.querySelectorAll("button")].find(b => b.getAttribute("aria-label") === i18n.t("a11y.close"))!.click();
  });
  expect(closed).toHaveBeenCalledOnce();
  await unmount();
  expect(samples[0].aborted).toBe(true);
  expect(kept).not.toHaveBeenCalled();
});
