import { useLayoutEffect, useRef, useState } from "react";
import { useShortcuts } from "../../lib/shortcuts";
import { openSettings } from "../../lib/settingsNav";
import { useTranslation } from "react-i18next";
import { Check, HelpCircle, X } from "lucide-react";
import AboutBlocks from "./AboutBlocks";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import EngineTable from "./EngineTable";
import CloneWalkthrough from "../voices/CloneWalkthrough";
import VoiceTransferArticle from "./VoiceTransferArticle";

function HelpSection({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <div className="mt-4">
      <div className="text-[13px] font-semibold text-[var(--color-text)] mb-2">{title}</div>
      {children}
    </div>
  );
}

export default function HelpModal({ onClose }: { onClose: () => void }) {
  const { t, i18n } = useTranslation();
  const dialog = useRef<HTMLDivElement>(null);
  useEscapeLayer(onClose, true, true, dialog);
  useLayoutEffect(() => { dialog.current?.querySelector("button")?.focus(); }, []);
  const keys = useShortcuts();
  const [page, setPage] = useState("guide");
  const body = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => { if (body.current) body.current.scrollTop = 0; }, [page]);
  const pages = [["guide", t("help.howTitle")], ["engines", t("engineTable.title")], ["about", t("prefs.sections.about")]] as const;
  const how = t("help.how", { returnObjects: true }) as unknown as string[];
  const features = t("help.features", { returnObjects: true }) as unknown as string[];
  const sections = t("help.sections", { returnObjects: true }) as unknown as string[];
  return (
    <div className="fixed inset-0 z-[60] flex items-center justify-center glass-scrim anim-fade" onClick={onClose}>
      <div ref={dialog} role="dialog" aria-modal="true" aria-labelledby="help-title"
        className="[container-type:size] w-[94%] max-w-[760px] h-[92%] min-w-0 min-h-0 flex flex-col rounded-xl glass-panel anim-pop wrap-anywhere [&_:focus-visible]:outline-2 [&_:focus-visible]:outline-[var(--color-accent)]"
        onClick={(e) => e.stopPropagation()}>
        <div className="flex shrink-0 items-center justify-between gap-2 px-2 py-1 @[420px]:px-4 @[420px]:py-2 border-b border-[var(--color-border)]">
          <span id="help-title" className="flex min-w-0 items-start gap-2 font-semibold max-h-[35cqh] overflow-y-auto overscroll-contain">
            <HelpCircle size={17} className="mt-1 shrink-0 text-[var(--color-accent)]" />{t("help.title")}
          </span>
          <button type="button" onClick={onClose} {...named(t("a11y.close"))}
            className="grid place-items-center shrink-0 size-11 rounded-lg text-[var(--color-muted)] hover:text-[var(--color-text)] hover:bg-[var(--color-surface-2)]"><X size={16} /></button>
        </div>
        <nav aria-label={t("help.title")} className="flex flex-wrap gap-1 border-b border-[var(--color-border)] p-2">
          {pages.map(([id, label]) => <button key={id} type="button" aria-current={page === id ? "page" : undefined}
            onClick={() => setPage(id)}
            className="rounded-lg px-3 py-2 text-[13px] text-[var(--color-muted)] hover:text-[var(--color-text)] aria-[current=page]:bg-[var(--color-surface-2)] aria-[current=page]:shadow-[inset_0_-2px_var(--color-accent)] aria-[current=page]:font-semibold aria-[current=page]:text-[var(--color-accent)]">
            {label}
          </button>)}
        </nav>
        <div ref={body} role="region" aria-labelledby="help-title" tabIndex={0}
          className="min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain focus-visible:-outline-offset-2 p-3 @[420px]:p-5">
          <div hidden={page !== "guide"}>
            <p className="text-[13px] leading-relaxed text-[var(--color-muted)]">{t("help.intro")}</p>
            <VoiceTransferArticle />

            <div className="mt-4">
              <ol className="space-y-1.5">
                {how.map((s, i) => (
                  <li key={i} className="flex gap-2.5 text-[13px]">
                    <span className="grid place-items-center w-5 h-5 shrink-0 rounded-full bg-[var(--color-surface-2)] text-[var(--color-accent)] text-[11px] font-semibold">{i + 1}</span>
                    <span className="leading-relaxed">{s}</span>
                  </li>
                ))}
              </ol>
            </div>

            <HelpSection title={t("help.sectionsTitle")}>
              <ul className="space-y-1">
                {sections.map((s, i) => <li key={i} className="text-[13px] leading-relaxed text-[var(--color-muted)]">· {s}</li>)}
              </ul>
            </HelpSection>

            <button className="mt-4 rounded-lg border border-[var(--color-border)] px-3 py-2 text-sm" onClick={() => openSettings("shortcuts")}>{t("prefs.sections.shortcuts")} <kbd>{keys.shortcuts}</kbd></button>
            <span className="ml-3 text-[13px] text-[var(--color-text)]">{t("hotkeys.palette")} <kbd>{keys.palette}</kbd></span>
          </div>
          <div hidden={page !== "engines"}>
            {i18n.resolvedLanguage === "tr" && <p lang="tr" className="mb-2 text-[13px] leading-relaxed">{t("cloneGuide.tr")}</p>}
            <CloneWalkthrough />
            <p className="text-[12px] leading-relaxed text-[var(--color-muted)] mb-2">{t("engineTable.hint")}</p>
            <div role="region" aria-label={t("engineTable.title")} tabIndex={0}
              className="overflow-x-auto overscroll-x-contain wrap-normal [&>div]:min-w-max">
              <EngineTable />
            </div>
          </div>
          <div hidden={page !== "about"}>
            <HelpSection title={t("help.featuresTitle")}>
              <ul className="grid @[600px]:grid-cols-2 gap-x-4 gap-y-1.5">
                {features.map((f, i) => (
                  <li key={i} className="flex gap-2 text-[13px] leading-relaxed"><Check size={14} className="text-[var(--color-accent)] shrink-0 mt-[3px]" /><span>{f}</span></li>
                ))}
              </ul>
            </HelpSection>
            <AboutBlocks prefix="help-" />
          </div>
        </div>
      </div>
    </div>
  );
}
