import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { motion, useReducedMotion } from "motion/react";
import { useTranslation } from "react-i18next";
import { ArrowLeft, Boxes, Cloud, Gauge, Globe, Info, Keyboard, Monitor, Volume2, Plug, Terminal, X, type LucideIcon, ShieldCheck, Fingerprint } from "lucide-react";
import { ModelFocusContext, parseSettingsTarget, type SettingsSection } from "../../lib/settingsNav";
import { topDialog, useEscapeLayer } from "../../lib/escape";
import { pageZoom, UI_SCALE_EVENT } from "../../lib/uiScale";
import QualitySection from "./QualitySection";
import SoundSection from "./SoundSection";
import InterfaceSection from "./InterfaceSection";
import ShortcutsSection from "./ShortcutsSection";
import VoiceGateSection from "./VoiceGateSection";
import AboutSection from "./AboutSection";
import PrivacySection, { HubPrivacyChoices } from "./PrivacySection";
import ApiSection from "./ApiSection";

// Разделы, которые окно настроек получает от места подключения: их компоненты живут рядом со своим
// состоянием (модели, облако, сеть). agent появляется, когда передана его панель.
export type SettingsPanes = { models: ReactNode; cloud: ReactNode | ((keyRequest?: number) => ReactNode); network: ReactNode; agent?: ReactNode };

const SECTIONS: { id: SettingsSection; icon: LucideIcon }[] = [
  { id: "interface", icon: Monitor },
  { id: "sound", icon: Volume2 },
  { id: "shortcuts", icon: Keyboard },
  { id: "models", icon: Boxes },
  { id: "voicegate", icon: Fingerprint },
  { id: "quality", icon: Gauge },
  { id: "network", icon: Globe },
  { id: "cloud", icon: Cloud },
  { id: "agent", icon: Plug },
  { id: "api", icon: Terminal },
  { id: "privacy", icon: ShieldCheck },
  { id: "about", icon: Info },
];

const LABEL = {
  models: ["prefs.sections.models", "prefs.sections.modelsHint"],
  cloud: ["prefs.sections.cloud", "prefs.sections.cloudHint"],
  shortcuts: ["prefs.sections.shortcuts", "hotkeys.setHint"],
  quality: ["r34prefs.title", "r34prefs.hint"],
  network: ["prefs.sections.network", "prefs.sections.networkHint"],
  sound: ["prefs.sections.sound", "prefs.sections.soundHint"],
  interface: ["prefs.sections.interface", "prefs.sections.interfaceHint"],
  voicegate: ["prefs.sections.voicegate", "prefs.sections.voicegateHint"],
  agent: ["prefs.sections.agent", "prefs.sections.agentHint"],
  api: ["prefs.sections.api", "prefs.sections.apiHint"],
  privacy: ["prefs.sections.privacy", "prefs.sections.privacyHint"],
  about: ["prefs.sections.about", "prefs.sections.aboutHint"],
} as const satisfies Record<SettingsSection, readonly [string, string]>;

const scrollStyle = "settings-scroll [scrollbar-color:color-mix(in_srgb,var(--color-muted)_45%,transparent)_transparent]! hover:[scrollbar-color:var(--color-muted)_transparent]! focus-within:[scrollbar-color:var(--color-muted)_transparent]! forced-colors:[scrollbar-color:auto]!";

// Настройки разделами: навигация слева (на узком окне — выбор в шапке), Escape и клик
// по подложке закрывают. target — «раздел» или «раздел:часть»; часть — блок с data-settings-part, к нему
// окно прокручивает и ставит фокус. request меняется с каждым новым запросом открыть цель, даже ту же самую.
export default function SettingsModal({ target, request, panes, onClose }: { target: string; request: number; panes: SettingsPanes; onClose: () => void }) {
  const { t } = useTranslation();
  const available = SECTIONS.filter((s) => s.id !== "agent" || panes.agent !== undefined);
  const ids = available.map((s) => s.id);
  const initial = parseSettingsTarget(target, ids);
  const [section, setSection] = useState<SettingsSection>(initial?.section ?? "models");
  const [focus, setFocus] = useState<{ part: string } | null>(initial?.part ? { part: initial.part } : null);
  const [seenRequest, setSeenRequest] = useState(request);
  const [listOpen, setListOpen] = useState(false);
  const sidebar = useRef<HTMLDivElement>(null);
  const compactList = useRef<HTMLElement>(null);
  const back = useRef<HTMLButtonElement>(null);
  const focusNext = useRef<"list" | "back" | "sidebar" | null>(null);
  const body = useRef<HTMLDivElement>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const hintId = useId();
  const heading = useRef<HTMLHeadingElement>(null);

  if (request !== seenRequest) {
    setSeenRequest(request);
    const next = parseSettingsTarget(target, ids);
    if (next) { setSection(next.section); setFocus(next.part ? { part: next.part } : null); setListOpen(false); }
  }

  const closeList = () => { focusNext.current = "back"; setListOpen(false); };
  useEscapeLayer(() => { if (listOpen) closeList(); else onClose(); }, true, true, dialog);

  // A new deep link takes precedence over pending navigation within the previous section.
  useLayoutEffect(() => {
    focusNext.current = null;
    if (document.activeElement === document.body && dialog.current === topDialog()) {
      heading.current?.focus({ preventScroll: true });
    }
  }, [seenRequest]);

  useLayoutEffect(() => {
    if (focusNext.current === "list" && listOpen) compactList.current?.querySelector<HTMLButtonElement>('[aria-current="page"]')?.focus();
    if (focusNext.current === "back" && !listOpen) back.current?.focus();
    if (focusNext.current === "sidebar" && !listOpen) sidebar.current?.querySelector<HTMLButtonElement>('[aria-current="page"]')?.focus();
    focusNext.current = null;
  }, [listOpen]);

  // Keep the active item visible in its own scroller; geometry is in physical pixels under zoom.
  useLayoutEffect(() => {
    const root = sidebar.current;
    if (!root) return;
    const reveal = () => {
      const item = root.querySelector<HTMLElement>('[aria-current="page"]');
      if (!item) return;
      const bounds = root.getBoundingClientRect(), selected = item.getBoundingClientRect();
      if (!bounds.height) return;
      const start = selected.top - bounds.top, end = selected.bottom - bounds.bottom;
      if (start * end > 0) root.scrollTop += (Math.abs(start) < Math.abs(end) ? start : end) / pageZoom();
    };
    reveal();
    window.addEventListener("resize", reveal);
    window.addEventListener(UI_SCALE_EVENT, reveal);
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(reveal);
    observer?.observe(root);
    return () => { window.removeEventListener("resize", reveal); window.removeEventListener(UI_SCALE_EVENT, reveal); observer?.disconnect(); };
  }, [section, t]);

  // A resize to desktop exits the temporary compact list without moving focus into a hidden control.
  useLayoutEffect(() => {
    const root = dialog.current;
    if (!root || typeof ResizeObserver === "undefined") return;
    let wide = !back.current?.getClientRects().length;
    const observer = new ResizeObserver(() => {
      // CSS can hide the focused button before ResizeObserver runs. Chromium then
      // reports document.body, not the item that just disappeared.
      const desktop = !back.current?.getClientRects().length;
      const active = document.activeElement;
      const lostFocus = active === document.body && topDialog() === root;
      if (desktop && listOpen) {
        focusNext.current = lostFocus || active === back.current || compactList.current?.contains(active) ? "sidebar" : null;
        setListOpen(false);
      } else if (wide !== desktop && topDialog() === root) {
        if (desktop && (lostFocus || active === back.current)) {
          sidebar.current?.querySelector<HTMLButtonElement>('[aria-current="page"]')?.focus();
        } else if (!desktop && (lostFocus || sidebar.current?.contains(active))) {
          back.current?.focus();
        }
      }
      wide = desktop;
    });
    observer.observe(root);
    return () => observer.disconnect();
  }, [listOpen]);

  // A section owns its own scroll position. On short windows the whole right column scrolls instead.
  useLayoutEffect(() => {
    const pane = body.current;
    if (!pane) return;
    pane.scrollTop = 0;
    if (pane.parentElement) pane.parentElement.scrollTop = 0;
  }, [section]);

  // Раздел может дорисоваться позже (ждёт ответа сервера): ждём появления блока, а не один кадр.
  useEffect(() => {
    const root = body.current;
    if (!focus || !root) return;
    const reveal = () => {
      const el = Array.from(root.querySelectorAll<HTMLElement>("[data-settings-part]"))
        .find(element => element.dataset.settingsPart === focus.part);
      if (!el) return false;
      el.scrollIntoView({ block: "center" });
      if (el.matches("[data-model]")) el.focus({ preventScroll: true });
      else el.querySelector<HTMLElement>("input, select, textarea, button")?.focus();
      return true;
    };
    if (reveal()) return;
    const watch = new MutationObserver(() => { if (reveal()) watch.disconnect(); });
    watch.observe(root, { childList: true, subtree: true });
    return () => watch.disconnect();
  }, [focus, section]);

  const choose = (id: SettingsSection, fromList = false) => { setSection(id); setFocus(null); if (fromList) closeList(); };
  const reduceMotion = useReducedMotion();
  const navId = useId();
  const [label, hint] = LABEL[section];
  const navigation = (compact: boolean) => available.map(({ id, icon: Icon }) => (
    <button key={id} type="button" onClick={event => { if (!compact) event.currentTarget.focus(); choose(id, compact); }} aria-current={section === id ? "page" : undefined}
      className={`relative isolate ${["models", "network", "privacy"].includes(id) ? "mt-3" : ""} flex min-h-10 w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-[13px] leading-5 font-medium transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-[var(--color-accent)] ${section === id ? "bg-[var(--color-surface-2)] text-[var(--color-text)]" : "text-[var(--color-muted)] hover:bg-[var(--color-surface-2)]/60 hover:text-[var(--color-text)]"}`}>
      {section === id && <motion.span aria-hidden layoutId={reduceMotion ? undefined : navId + (compact ? "-compact" : "-wide")}
        transition={{ duration: 0.16, ease: "easeOut" }}
        className="pointer-events-none absolute left-0 top-2 bottom-2 w-0.5 rounded-full bg-[var(--color-accent)]" />}
      <Icon size={15} className={`shrink-0 ${section === id ? "text-[var(--color-accent)]" : ""}`} />
      <span className="min-w-0 wrap-anywhere">{t(LABEL[id][0])}</span>
    </button>
  ));

  return (
    <div className="fixed inset-0 z-[68] flex items-center justify-center glass-scrim anim-fade" onClick={onClose}>
      <div ref={dialog} role="dialog" aria-modal="true" aria-labelledby={titleId} aria-describedby={listOpen ? undefined : hintId}
        className="[container-type:size] min-w-0 min-h-0 w-[94%] max-w-[900px] h-[88%] max-h-[760px] flex rounded-xl glass-panel anim-pop overflow-hidden" onClick={(e) => e.stopPropagation()}>
        <nav aria-label={t("prefs.title")} className="studio-sidebar hidden @[680px]:flex w-56 shrink-0 flex-col border-r border-[var(--color-border)] bg-[var(--color-sidebar)] p-3 wrap-anywhere">
          <h2 className="shrink-0 px-2 pt-1 pb-3 font-semibold">{t("prefs.title")}</h2>
          <div ref={sidebar} className={`${scrollStyle} min-h-0 flex-1 space-y-0.5 overflow-y-auto overscroll-contain`}>
            {navigation(false)}
          </div>
        </nav>
        <div className={`${scrollStyle} flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto overscroll-contain bg-[var(--color-surface)]`}>
          <div className="flex shrink-0 items-center justify-between gap-3 border-b border-[var(--color-border)] px-3 py-2 @[420px]:px-5 @[420px]:py-3.5 [@container(max-height:360px)]:py-2 wrap-anywhere">
            <div className="flex min-w-0 flex-1 items-start gap-2">
              <button ref={back} type="button" aria-label={t("prefs.title")} title={t("prefs.title")}
                aria-expanded={listOpen} onClick={() => { if (listOpen) closeList(); else { focusNext.current = "list"; setListOpen(true); } }}
                className="@[680px]:hidden shrink-0 rounded-md p-1.5 text-[var(--color-muted)] hover:text-[var(--color-text)] focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]"><ArrowLeft size={16} /></button>
              <div className="min-w-0">
                <h3 ref={heading} tabIndex={-1} id={titleId} className="font-semibold">{listOpen ? t("prefs.title") : t(label)}</h3>
                {!listOpen && <p id={hintId} className={section === "interface" || section === "about" ? "sr-only" : "text-[12px] leading-snug text-[var(--color-muted)]"}>{t(hint)}</p>}
              </div>
            </div>
            <button type="button" onClick={onClose} aria-label={t("prefs.close")} title={t("prefs.close")}
              className="shrink-0 p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] hover:bg-[var(--color-surface-2)] transition-colors"><X size={16} /></button>
          </div>

          {listOpen && <nav ref={compactList} aria-label={t("prefs.title")} className={`${scrollStyle} @[680px]:hidden min-h-0 flex-1 space-y-0.5 overflow-y-auto overscroll-contain px-3 py-2`}>
            {navigation(true)}
          </nav>}
          <div ref={body} inert={listOpen || undefined} aria-hidden={listOpen || undefined} className={`studio-view ${scrollStyle} ${listOpen ? "hidden @[680px]:block" : ""} min-h-0 min-w-0 flex-1 overflow-y-auto scroll-py-3 [@container(max-height:250px)]:flex-none px-2 pt-3 pb-5 @[420px]:px-5 @[420px]:pt-4`}>
            {section === "models" && <ModelFocusContext.Provider value={focus?.part}>{panes.models}</ModelFocusContext.Provider>}
            {section === "cloud" && (typeof panes.cloud === "function" ? panes.cloud(focus?.part === "key" ? request : undefined) : panes.cloud)}
            {section === "quality" && <QualitySection />}
            {section === "network" && <div className="space-y-4">
              <HubPrivacyChoices networkOnly />
              {panes.network}
            </div>}
            {section === "interface" && <InterfaceSection />}
            {section === "sound" && <SoundSection />}
            {section === "shortcuts" && <ShortcutsSection />}
            {section === "voicegate" && <VoiceGateSection />}
            {section === "agent" && panes.agent}
            {section === "api" && <ApiSection />}
            {section === "privacy" && <PrivacySection />}
            {section === "about" && <AboutSection />}
          </div>

          <div className={`${listOpen ? "hidden @[680px]:flex" : "flex"} shrink-0 justify-end border-t border-[var(--color-muted)]/25 px-3 py-2 @[420px]:px-5 @[420px]:py-3 [@container(max-height:360px)]:py-1.5`}>
            <button type="button" onClick={onClose}
              className="px-5 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold hover:brightness-105 transition">
              {t("r34prefs.close")}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
