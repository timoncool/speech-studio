import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { BookOpen, X } from "lucide-react";
import { useEscapeLayer } from "../../lib/escape";

const guides = import.meta.glob<string>("../../../../docs/VOICE-TRANSFER*.md", {
  query: "?raw", import: "default",
});

function GuideBody({ language, positions }: { language: string; positions: Map<string, number> }) {
  const { t } = useTranslation();
  const [attempt, setAttempt] = useState(0);
  const [content, setContent] = useState<string | null>();
  const reader = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let active = true;
    async function read() {
      const suffix = language === "en" ? "" : "-" + language.toUpperCase();
      const load = guides[`../../../../docs/VOICE-TRANSFER${suffix}.md`];
      if (!load) throw new Error(language);
      const markdown = (await load()).trim();
      if (!markdown.startsWith("# ") || !markdown.includes("\n## ")) throw new Error(language);
      return markdown;
    }
    void read().then(
      markdown => { if (active) setContent(markdown); },
      () => { if (active) setContent(null); },
    );
    return () => { active = false; };
  }, [language, attempt]);

  useLayoutEffect(() => {
    const element = reader.current!;
    if (content) {
      const restore = () => { element.scrollTop = positions.get(language) ?? 0; };
      restore();
      const observer = new ResizeObserver(restore);
      observer.observe(element);
      return () => observer.disconnect();
    }
  }, [content, language, positions]);

  return <div ref={reader} tabIndex={0} role="region" aria-label={t("transferGuide.title")}
    aria-busy={content === undefined} lang={language}
    className="min-h-0 overflow-y-auto overscroll-contain px-4 pb-4 text-sm leading-relaxed"
    onScroll={event => {
      const { scrollTop, scrollHeight, clientHeight } = event.currentTarget;
      // A taller viewport can clamp the offset until the window shrinks again.
      if (content && !(scrollHeight && scrollTop + clientHeight >= scrollHeight &&
        scrollTop < (positions.get(language) ?? 0))) positions.set(language, scrollTop);
    }}>
    {content === null && <>
      <p role="alert">{t("transferGuide.failed")}</p>
      <button type="button" className="min-h-11 text-[var(--color-accent)]" onClick={() => {
        reader.current?.focus();
        setContent(undefined);
        setAttempt(n => n + 1);
      }}>{t("transferGuide.retry")}</button>
    </>}
    {content && content.split(/\r?\n\r?\n/).slice(1).map((block, index) =>
      block.startsWith("## ") ? <h3 key={index} className="mt-4 mb-1 font-semibold">{block.slice(3)}</h3>
        : <p key={index}>{block}</p>)}
  </div>;
}

export default function VoiceTransferArticle() {
  const { t, i18n } = useTranslation();
  const [open, setOpen] = useState(false);
  const [positions] = useState(() => new Map<string, number>());
  const trigger = useRef<HTMLButtonElement>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const title = useId();
  const close = () => setOpen(false);
  useEscapeLayer(close, open, true, dialog);

  useLayoutEffect(() => {
    if (!open) return;
    const button = trigger.current!;
    const parent = button.closest<HTMLElement>('[role="dialog"]')!;
    const scroller = button.closest<HTMLElement>('[role="region"]') ?? parent;
    const offset = scroller.scrollTop;
    for (const player of parent.querySelectorAll("audio")) player.pause();
    dialog.current!.querySelector("button")!.focus();
    parent.setAttribute("inert", "");
    return () => {
      parent.removeAttribute("inert");
      scroller.scrollTop = offset;
      button.focus({ preventScroll: true });
    };
  }, [open]);

  return <>
    <button ref={trigger} type="button" aria-haspopup="dialog" onClick={() => setOpen(true)}
      className="inline-flex min-h-11 items-center gap-2 text-left text-[13px] text-[var(--color-accent)] hover:underline">
      <BookOpen size={16} className="shrink-0" />{t("transferGuide.title")}
    </button>
    {open && createPortal(
      <div className="fixed inset-0 z-[90] grid place-items-center glass-scrim"
        onClick={event => { event.stopPropagation(); if (event.target === event.currentTarget) close(); }}>
        <div ref={dialog} role="dialog" aria-modal="true" aria-labelledby={title}
          className="flex flex-col w-[94vw] max-w-[680px] max-h-[92vh] rounded-xl glass-panel wrap-anywhere">
          <div className="flex items-center justify-between gap-2 pl-4 border-b border-[var(--color-border)]">
            <h2 id={title} className="font-semibold max-h-[30vh] overflow-y-auto">{t("transferGuide.title")}</h2>
            <button type="button" onClick={close} aria-label={t("a11y.close")} className="grid place-items-center size-11 shrink-0">
              <X size={16} />
            </button>
          </div>
          <GuideBody key={i18n.language} language={i18n.language} positions={positions} />
        </div>
      </div>, document.body)}
  </>;
}
