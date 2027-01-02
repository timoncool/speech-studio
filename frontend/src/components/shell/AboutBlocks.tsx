import StudioMark from "./StudioMark";
import { appVersion } from "../../lib/appVersion";
import { useTranslation } from "react-i18next";
import { AtSign, CodeXml, ExternalLink, Send, Tag, type LucideIcon } from "lucide-react";
import { AboutNews } from "../WhatsNew";
import { AUTHOR_LINKS, DONATE, LINKS } from "../../lib/links";
import ProblemReportButton from "../settings/ProblemReportButton";

const ICONS: Record<(typeof AUTHOR_LINKS)[number]["network"], LucideIcon> = { Telegram: Send, X: AtSign, GitHub: CodeXml };

const button = "inline-flex min-h-9 max-w-full items-center gap-1.5 text-left focus-visible:outline-2 focus-visible:outline-offset-2 px-2.5 py-1.5 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[12px] text-[var(--color-text)] hover:border-[var(--color-accent)] transition-colors";
const heading = "flex flex-wrap items-baseline gap-2 text-[11px] uppercase tracking-[0.14em] text-[var(--color-muted)]";
const block = "space-y-2 border-t border-[var(--color-border)] pt-4 first:border-t-0 first:pt-0";

export default function AboutBlocks({ prefix = "" }: { prefix?: string } = {}) {
  const { t, i18n } = useTranslation();
  const supportPage = new URL(DONATE.page);
  supportPage.searchParams.set("from", "app");
  supportPage.searchParams.set("lang", (i18n.resolvedLanguage || i18n.language || "en").toLowerCase().split(/[-_]/)[0]);

  return (
    <div className="min-w-0 space-y-4 wrap-anywhere">
      <section aria-labelledby={prefix + "about-studio"} className={block}>
        <h4 id={prefix + "about-studio"} className="flex flex-wrap items-center gap-2 text-[16px] font-semibold">
          <StudioMark size={28} className="rounded-lg" />
          {t("app.name")}
          <span className="mono text-[12px] font-normal text-[var(--color-muted)]">v{appVersion()}</span>
        </h4>
        <p className="text-[13px] leading-5 text-[var(--color-muted)]">{t("app.tagline")}</p>
        <div className="flex flex-wrap gap-2">
          <a href={LINKS.releases} target="_blank" rel="noopener noreferrer" className={button}>
            <Tag size={13} aria-hidden="true" className="shrink-0" />{t("uxnews.updates")}
          </a>
          <ProblemReportButton label={t("prefs.reportProblem")} className={button} />
          <a href={LINKS.repo} target="_blank" rel="noopener noreferrer" className={button}><CodeXml size={13} aria-hidden="true" className="shrink-0" />GitHub</a>
        </div>
      </section>

      {prefix !== "help-" && <section aria-labelledby={prefix + "about-news"} className={block}>
        <h4 id={prefix + "about-news"} className={heading}>{t("news.title")}</h4>
        <AboutNews />
      </section>}

      <section aria-labelledby={prefix + "about-author"} className={block}>
        <h4 id={prefix + "about-author"} className={heading}>
          {t("help.authorTitle")}
          <span className="normal-case tracking-normal font-medium text-[13px] text-[var(--color-text)]">Nerual Dreming</span>
        </h4>
        <p className="text-[13px] leading-5 text-[var(--color-muted)]">{t("help.authorLede")}</p>
        <div className="flex flex-wrap gap-2">
          {AUTHOR_LINKS.map((link) => {
            const Icon = ICONS[link.network];
            return (
              <a key={link.url} href={link.url} target="_blank" rel="noopener noreferrer" className={button}>
                <Icon size={13} aria-hidden="true" className="shrink-0" />
                <span>{link.network} · {link.name}</span>
              </a>
            );
          })}
        </div>
      </section>

      <section aria-labelledby={prefix + "about-support"} className={block}>
        <h4 id={prefix + "about-support"} className={heading}>{t("help.donateTitle")}</h4>
        <p className="text-[13px] leading-5 text-[var(--color-muted)]">{t("help.supportLine")}</p>
        <div className="grid gap-2.5 [grid-template-columns:repeat(auto-fit,minmax(min(100%,16rem),1fr))]">
          {[
            { href: DONATE.lava, title: t("help.donateAnyCountry"), frequency: t("help.donateAnyCountryMeta"), currencies: "RUB · USD · EUR", methods: t("help.donateAnyCountryMethods") },
            { href: DONATE.boosty, title: t("help.donateRussiaCis"), frequency: t("help.donateRussiaCisMeta"), currencies: null, methods: t("help.donateRussiaCisMethods") },
          ].map((item) => (
            <a key={item.href} href={item.href} target="_blank" rel="noopener noreferrer"
              className="block rounded-xl border border-[var(--color-border)] bg-[var(--color-surface-2)] p-3 text-[13px] leading-5 text-[var(--color-muted)] transition-colors hover:border-[var(--color-accent)] focus-visible:outline-2 focus-visible:outline-offset-2">
              <span className="flex items-start justify-between gap-2 font-semibold text-[var(--color-text)]">
                {item.title}<ExternalLink size={14} aria-hidden="true" className="mt-0.5 shrink-0" />
              </span>
              <span className="mt-1 block font-medium text-[var(--color-text)]">{item.frequency}</span>
              {item.currencies && <span className="block">{item.currencies}</span>}
              <span className="mt-1 block">{item.methods.split(/(Apple Pay|Diners Club|MB WAY|iDEAL \/ Wero|Visa \/ Mastercard)/).map((part, i) =>
                i % 2 ? <span key={i} className="inline-block max-w-full align-bottom">{part}</span> : part)}</span>
            </a>
          ))}
        </div>
        <a href={supportPage.href} target="_blank" rel="noopener noreferrer" className="inline-flex min-h-9 items-center gap-1.5 rounded text-[13px] font-medium underline underline-offset-4 hover:text-[var(--color-accent)] focus-visible:outline-2">
          {t("help.supportPageButton")}<ExternalLink size={13} aria-hidden="true" className="shrink-0" />
        </a>
        <p className="text-[13px] leading-5 text-[var(--color-muted)]">{t("help.supportThanks")}</p>
      </section>
    </div>
  );
}
