import { act, useState } from "react";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import { describe, expect, it, vi } from "vitest";
import ConfirmDialog from "../src/components/ConfirmDialog";
import { coveringLayerOpen, useEscapeLayer } from "../src/lib/escape";
import { bundles } from "../src/locales/additions";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { mount } from "./support/mounted";

const i18n = createInstance();
await i18n.init({ lng: "en", resources: { en: { translation: bundles.en } } });

async function openDialog(danger = true, disabled = false, onConfirm = vi.fn<() => Promise<void>>()) {
  const onCancel = vi.fn();
  const render = (danger: boolean, disabled: boolean) => (
    <I18nextProvider i18n={i18n}>
      <ConfirmDialog title="Title" message="Details" confirmLabel="Proceed"
        {...{ danger, disabled, onCancel, onConfirm }} />
    </I18nextProvider>
  );
  const { container, rerender } = await mount(render(danger, disabled));
  const panel = container.querySelector<HTMLElement>('[role="alertdialog"]')!;
  const [cancel, proceed] = panel.querySelectorAll("button");
  return { panel, cancel, proceed, onCancel, onConfirm,
    update: (danger: boolean, disabled: boolean) => rerender(render(danger, disabled)) };
}

// happy-dom lacks native keyboard activation and sequential navigation.
async function press(key: string, shiftKey = false) {
  await act(async () => {
    const target = document.activeElement!;
    const event = new KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true });
    if (!target.dispatchEvent(event) || document.activeElement !== target) return;
    if (key === "Enter" && target instanceof HTMLButtonElement) target.click();
    if (key === "Tab") {
      const buttons = [...document.querySelectorAll("button")].filter(button =>
        !button.disabled && !button.closest("[hidden],[inert]") && button.tabIndex >= 0 &&
        getComputedStyle(button).display !== "none" && getComputedStyle(button).visibility !== "hidden");
      const index = buttons.findIndex(button => button === target);
      buttons[index + (shiftKey ? -1 : 1)].focus();
    }
  });
}

describe("ConfirmDialog", () => {
  it("danger Enter", async () => {
    const { panel, cancel, proceed, onCancel, onConfirm } = await openDialog();
    expect(document.activeElement).toBe(cancel);
    expect(panel.getAttribute("aria-modal")).toBe("true");
    expect(document.getElementById(panel.getAttribute("aria-labelledby")!)?.textContent).toBe("Title");
    expect(document.getElementById(panel.getAttribute("aria-describedby")!)?.textContent).toBe("Details");
    expect(panel.querySelector("svg")).not.toBeNull();
    expect(cancel.textContent).toBe(i18n.t("common.cancel"));
    expect(proceed.textContent).toBe("Proceed");
    await press("Enter");
    expect(onCancel).toHaveBeenCalledOnce();
    expect(onConfirm).not.toHaveBeenCalled();
  });

  it("Tab", async () => {
    const { proceed, onConfirm, update } = await openDialog();
    await press("Tab");
    await update(true, false);
    expect(document.activeElement).toBe(proceed);
    await press("Enter");
    expect(onConfirm).toHaveBeenCalledOnce();
  });

  it("Shift+Tab", async () => {
    const { cancel, onCancel, onConfirm } = await openDialog();
    await press("Tab");
    await press("Tab", true);
    expect(document.activeElement).toBe(cancel);
    await press("Enter");
    expect(onCancel).toHaveBeenCalledOnce();
    expect(onConfirm).not.toHaveBeenCalled();
  });

  it("safe", async () => {
    const { proceed, onConfirm } = await openDialog(false);
    expect(document.activeElement).toBe(proceed);
    await press("Enter");
    expect(onConfirm).toHaveBeenCalledOnce();
  });

  it("disabled", async () => {
    const { cancel, proceed, onConfirm } = await openDialog(false, true);
    expect(document.activeElement).toBe(cancel);
    expect(proceed.disabled).toBe(true);
    await press("Enter");
    expect(onConfirm).not.toHaveBeenCalled();
  });

  it("changes", async () => {
    const { cancel, proceed, update, onConfirm } = await openDialog(false);
    await update(true, false);
    expect(document.activeElement).toBe(cancel);
    await press("Tab");
    expect(document.activeElement).toBe(proceed);
    await update(true, true);
    expect(document.activeElement).toBe(cancel);
    await press("Enter");
    expect(onConfirm).not.toHaveBeenCalled();
  });

  it("Escape", async () => {
    const outer = vi.fn();
    const outside = vi.fn();
    function Parent() {
      const [open, setOpen] = useState(false);
      useEscapeLayer(outer);
      return <div onKeyDown={outside}>
        <button onClick={() => setOpen(true)}>Open</button>
        {open && <ConfirmDialog title="Title" message="Details" confirmLabel="Proceed"
          danger onCancel={() => setOpen(false)} onConfirm={vi.fn()} />}
      </div>;
    }
    const { container, unmount } = await mount(<I18nextProvider i18n={i18n}><Parent /></I18nextProvider>);
    for (let n = 0; n < 2; n++) {
      await act(async () => container.querySelector("button")!.click());
      expect(document.activeElement).toBe(container.querySelector('[role="alertdialog"] button'));
      await press("Escape");
      expect(container.querySelector('[role="alertdialog"]')).toBeNull();
      expect(outer).not.toHaveBeenCalled();
      expect(outside).not.toHaveBeenCalled();
    }
    await press("Escape");
    expect(outer).toHaveBeenCalledOnce();
    await unmount();
    expect(coveringLayerOpen()).toBe(false);
    await press("Escape");
    expect(outer).toHaveBeenCalledOnce();
  });

  it.each(["mouse", "touch"])("%s", async pointerType => {
    const { proceed, onConfirm } = await openDialog();
    await act(async () => {
      for (const type of ["pointerdown", "pointerup", "click"]) {
        proceed.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerType }));
      }
    });
    expect(onConfirm).toHaveBeenCalledOnce();
  });

  it("busy/retry", async () => {
    let reject!: (error: Error) => void;
    const pending = new Promise<void>((_, fail) => { reject = fail; });
    const action = vi.fn<() => Promise<void>>().mockReturnValueOnce(pending).mockResolvedValue(undefined);
    const { panel, proceed, cancel, onCancel } = await openDialog(true, false, action);
    const scrim = panel.parentElement!;
    await act(async () => proceed.click());
    expect(proceed.disabled && cancel.disabled).toBe(true);
    await press("Escape");
    await act(async () => { proceed.click(); cancel.click(); scrim.click(); });
    expect(action).toHaveBeenCalledOnce();
    expect(onCancel).not.toHaveBeenCalled();
    await act(async () => reject(new Error("offline")));
    expect(panel.querySelector('[role="alert"]')?.textContent).toBe("offline");
    expect(document.activeElement).toBe(cancel);
    await press("Tab");
    await press("Enter");
    expect(action).toHaveBeenCalledTimes(2);
    expect(panel.querySelector('[role="alert"]')).toBeNull();
  });

  it("backdrop", async () => {
    const { panel, onCancel } = await openDialog();
    await act(async () => panel.click());
    expect(onCancel).not.toHaveBeenCalled();
    await act(async () => panel.parentElement!.click());
    expect(onCancel).toHaveBeenCalledOnce();
  });
});

function luminance(hex: string) {
  const [r, g, b] = hex.slice(1).match(/../g)!.map(pair => {
    const value = parseInt(pair, 16) / 255;
    return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(text: string, fill: string) {
  const a = luminance(text);
  const b = luminance(fill);
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
}

it("baseline", () => {
  expect(contrast("#ffffff", "#ef4444")).toBeCloseTo(3.76, 2);
});

it("contrast", async () => {
  const css = readFileSync(join(import.meta.dirname, "../src/index.css"), "utf8");
  const { proceed } = await openDialog();
  expect(proceed.classList.contains("confirm-danger")).toBe(true);
  expect(proceed.className).not.toMatch(/brightness|(?:hover|focus-visible|active):(?:bg-|text-|opacity-)/);
  const base = css.match(/@theme\s*\{([^}]+)\}/)![1] + css.match(/:root\s*\{([^}]+)\}/)![1];
  const light = css.match(/:root\[data-theme="light"\]\s*\{([^}]+)\}/)![1];
  const systemLight = css.match(/@media\s*\(prefers-color-scheme: light\)\s*\{\s*:root\[data-theme="system"\]\s*\{([^}]+)\}/)![1];
  const rules = [...css.matchAll(/\.confirm-danger([^{]*)\{([^}]+)\}/g)];
  for (const [theme, overrides] of Object.entries({ dark: "", light, systemDark: "", systemLight })) {
    const tokens = new Map([...(base + overrides).matchAll(/(--color-[\w-]+):\s*(#[\da-f]{6});/gi)]
      .map(([, name, value]) => [name, value]));
    for (const state of ["", ":hover", ":active", ":focus-visible", ":hover:active:focus-visible"]) {
      const style = new Map<string, string>();
      for (const [, selector, declarations] of rules) {
        const conditions = selector.trim().split(":").filter(Boolean);
        if (conditions.every(condition => condition === "enabled" || state.includes(":" + condition))) {
          for (const [, name, value] of declarations.matchAll(/([\w-]+):\s*([^;]+);/g)) {
            style.set(name, value.trim());
          }
        }
      }
      expect([...style.keys()]).not.toContain("filter");
      expect(style.has("opacity") || style.has("background")).toBe(false);
      const resolve = (property: string) => tokens.get(style.get(property)!.match(/^var\((--color-[\w-]+)\)$/)![1])!;
      expect(contrast(resolve("color"), resolve("background-color")), theme + state).toBeGreaterThanOrEqual(4.5);
    }
  }
});
