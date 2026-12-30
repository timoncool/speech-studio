import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Check, Copy, HelpCircle, Star, X } from "lucide-react";
import { DONATE } from "../../lib/links";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import EngineTable from "./EngineTable";
import CloneWalkthrough from "../voices/CloneWalkthrough";
import VoiceTransferArticle from "./VoiceTransferArticle";

function HelpSection({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <div className="mt-4">
      <div className="text-[11px] uppercase tracking-[0.16em] text-[var(--color-muted)] mb-1.5">{title}</div>
      {children}
    </div>
  );
}

function CryptoRow({ coin, addr }: { coin: string; addr: string }) {
  const { t } = useTranslation();
  const [done, setDone] = useState(false);
  return (
    <button title={t("help.copy")}
      onClick={async () => { try { await navigator.clipboard.writeText(addr); setDone(true); setTimeout(() => setDone(false), 1200); } catch { /* clipboard blocked */ } }}
      className="w-full grid grid-cols-[1fr_auto] @[480px]:grid-cols-[92px_1fr_auto] items-center gap-x-2 gap-y-1 px-2.5 py-1.5 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)] hover:border-[var(--color-accent)] transition-colors text-left">
      <span className="text-[11px] uppercase tracking-[0.1em] text-[var(--color-muted)]">{coin}</span>
      <span className="mono text-[11px] col-span-full row-start-2 @[480px]:col-auto @[480px]:row-auto">{addr}</span>
      {done ? <Check size={13} className="text-[var(--color-accent)] shrink-0" /> : <Copy size={13} className="text-[var(--color-muted)] shrink-0" />}
    </button>
  );
}

export default function HelpModal({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  useEscapeLayer(onClose);
  const how = t("help.how", { returnObjects: true }) as unknown as string[];
  const features = t("help.features", { returnObjects: true }) as unknown as string[];
  const sections = t("help.sections", { returnObjects: true }) as unknown as string[];
  const pay = "flex items-center justify-center gap-2 px-3 py-2 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)] text-[13px] font-medium text-[var(--color-text)] hover:border-[var(--color-accent)] transition-colors";
  const chip = "inline-flex items-center gap-1 px-2 py-1 rounded-md bg-[var(--color-surface-2)] border border-[var(--color-border)] text-[11px] text-[var(--color-muted)] hover:border-[var(--color-accent)] hover:text-[var(--color-text)] transition-colors";
  return (
    <div className="fixed inset-0 z-[60] flex items-center justify-center glass-scrim anim-fade" onClick={onClose}>
      <div role="dialog" aria-modal="true" aria-labelledby="help-title"
        className="[container-type:size] w-[94%] max-w-[760px] h-[92%] min-w-0 min-h-0 flex flex-col rounded-xl glass-panel anim-pop wrap-anywhere [&_:focus-visible]:outline-2 [&_:focus-visible]:outline-[var(--color-accent)]"
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key !== "Tab") return;
          const controls = e.currentTarget.querySelectorAll<HTMLElement>('button, a[href], [tabindex="0"]');
          const first = controls[0];
          const last = controls[controls.length - 1];
          if (e.target !== (e.shiftKey ? first : last)) return;
          e.preventDefault();
          (e.shiftKey ? last : first).focus();
        }}>
        <div className="flex shrink-0 items-center justify-between gap-2 px-2 py-1 @[420px]:px-4 @[420px]:py-2 border-b border-[var(--color-border)]">
          <span id="help-title" className="flex min-w-0 items-start gap-2 font-semibold max-h-[35cqh] overflow-y-auto overscroll-contain">
            <HelpCircle size={17} className="mt-1 shrink-0 text-[var(--color-accent)]" />{t("help.title")}
          </span>
          <button type="button" onClick={onClose} {...named(t("a11y.close"))}
            className="grid place-items-center shrink-0 size-11 rounded-lg text-[var(--color-muted)] hover:text-[var(--color-text)] hover:bg-[var(--color-surface-2)]"><X size={16} /></button>
        </div>
        <div role="region" aria-labelledby="help-title" tabIndex={0}
          className="min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain focus-visible:-outline-offset-2 p-3 @[420px]:p-5">
          <p className="text-[13px] leading-relaxed text-[var(--color-muted)]">{t("help.intro")}</p>
          <VoiceTransferArticle />

          <HelpSection title={t("help.howTitle")}>
            <ol className="space-y-1.5">
              {how.map((s, i) => (
                <li key={i} className="flex gap-2.5 text-[13px]">
                  <span className="grid place-items-center w-5 h-5 shrink-0 rounded-full bg-[var(--color-surface-2)] text-[var(--color-accent)] text-[11px] font-semibold">{i + 1}</span>
                  <span className="leading-relaxed">{s}</span>
                </li>
              ))}
            </ol>
          </HelpSection>

          <HelpSection title={t("help.featuresTitle")}>
            <ul className="grid @[600px]:grid-cols-2 gap-x-4 gap-y-1.5">
              {features.map((f, i) => (
                <li key={i} className="flex gap-2 text-[13px] leading-relaxed"><Check size={14} className="text-[var(--color-accent)] shrink-0 mt-[3px]" /><span>{f}</span></li>
              ))}
            </ul>
          </HelpSection>

          <HelpSection title={t("engineTable.title")}>
            <p lang="tr" className="mb-2 text-[13px] leading-relaxed">{t("cloneGuide.tr")}</p>
            <CloneWalkthrough />
            <p className="text-[12px] leading-relaxed text-[var(--color-muted)] mb-2">{t("engineTable.hint")}</p>
            <div role="region" aria-label={t("engineTable.title")} tabIndex={0}
              className="overflow-x-auto overscroll-x-contain wrap-normal [&>div]:min-w-max">
              <EngineTable />
            </div>
          </HelpSection>

          <HelpSection title={t("help.sectionsTitle")}>
            <ul className="space-y-1">
              {sections.map((s, i) => <li key={i} className="text-[13px] leading-relaxed text-[var(--color-muted)]">· {s}</li>)}
            </ul>
          </HelpSection>

          <HelpSection title={t("help.donateTitle")}>
            <p className="text-[13px] leading-relaxed text-[var(--color-muted)] mb-3">{t("help.donateIntro")}</p>
            <div className="grid @[520px]:grid-cols-2 gap-2 mb-2.5">
              <a href={DONATE.lava} target="_blank" rel="noreferrer" className={pay}>🌍 {t("help.lava")}</a>
              <a href={DONATE.lavaMonthly} target="_blank" rel="noreferrer" className={pay}>🌍 {t("help.lavaMonthly")}</a>
              <a href={DONATE.dalink} target="_blank" rel="noreferrer" className={pay}>💳 {t("help.card")}</a>
              <a href={DONATE.boosty} target="_blank" rel="noreferrer" className={pay}>🚀 {t("help.boostySub")}</a>
            </div>
            <div className="space-y-1.5">
              {DONATE.crypto.map(([c, a]) => <CryptoRow key={c} coin={c} addr={a} />)}
            </div>
            <div className="mt-4 pt-3 border-t border-[var(--color-border)] text-[12px] leading-relaxed text-[var(--color-muted)]">
              {t("help.madeBy")} <a className="text-[var(--color-text)] hover:text-[var(--color-accent)] transition-colors" href={DONATE.telegram} target="_blank" rel="noreferrer">Nerual Dreming</a> — {t("help.founder")} <a className="text-[var(--color-text)] hover:text-[var(--color-accent)] transition-colors" href="https://artgeneration.me" target="_blank" rel="noreferrer">ArtGeneration.me</a>
              <div className="flex flex-wrap gap-1.5 mt-2">
                <a href="https://t.me/neuroport" target="_blank" rel="noreferrer" className={chip}>Нейро-Софт</a>
                <a href={DONATE.github} target="_blank" rel="noreferrer" className={chip}><Star size={11} />GitHub</a>
                <a href={DONATE.telegram} target="_blank" rel="noreferrer" className={chip}>Telegram</a>
                <a href={DONATE.x} target="_blank" rel="noreferrer" className={chip}>X</a>
              </div>
            </div>
          </HelpSection>
        </div>
      </div>
    </div>
  );
}
