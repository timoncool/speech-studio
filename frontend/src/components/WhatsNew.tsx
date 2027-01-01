import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { openSettings } from "../lib/settingsNav";
import { Newspaper, X, ExternalLink, Boxes } from "lucide-react";
import newsData from "../data/news.json";
import { HUB_GRADIENTS, HUB_TEXT, hubMediaUrl, hubText, onOpenNews, openHubTarget, reportHubLink, reportNotice, useHubState, type HubButton, type HubState } from "../lib/studioHub";
import { useStore } from "../store";
import changelogRaw from "../../../CHANGELOG.md?raw";
import { useEscapeLayer } from "../lib/escape";

type Localized = Record<string, string>;
interface NewsItem {
  id: string;
  date: string;
  release?: string;
  settings?: "models:ffmpeg";
  settingsLabel?: string;
  title: Localized;
  body: Localized;
  /** A hub item's: its picture, its buttons in the window's language and its ad label. */
  image?: string | null;
  buttons?: HubButton[];
  ad?: { label: boolean; erid?: string } | null;
}
interface ChangelogSection { key: string; title: string; items: string[] }
interface ChangelogRelease { heading: string; unreleased: boolean; version: string; date: string; sections: ChangelogSection[] }

const BUNDLED = newsData as NewsItem[];

// Новости хаба — сверху: новая доходит до студии без релиза; вшитые с тем же id не повторяются.
function availableNews(lang: string, hub: HubState | null) {
  const fromHub: NewsItem[] = (hub?.items ?? [])
    .filter((item) => item.kind === "news" && item.eligible)
    .map((item) => ({
      id: `hub:${item.id}`,
      date: item.date ?? "",
      title: Object.fromEntries(Object.entries(item.content).map(([l, c]) => [l, c.title])),
      body: Object.fromEntries(Object.entries(item.content).map(([l, c]) => [l, c.body])),
      image: item.image,
      buttons: hubText(item, lang)?.buttons ?? [],
      ad: item.ad,
    }))
    .filter((n) => !BUNDLED.some((b) => b.id === n.id.slice(4)))
    .sort((a, b) => b.date.localeCompare(a.date));
  return { news: [...fromHub, ...BUNDLED], error: hub?.privacyError || hub?.lastError };
}

const pick = (text: Localized, lang: string): string => text[lang] ?? text.en ?? Object.values(text)[0] ?? "";
const SEEN_KEY = "speech-seen-news";

function readSeen(): string | null {
  return localStorage.getItem(SEEN_KEY);
}

function writeSeen(id: string): void {
  localStorage.setItem(SEEN_KEY, id);
}

function parseChangelog(raw: string): ChangelogRelease[] {
  const releases: ChangelogRelease[] = [];
  let release: ChangelogRelease | null = null;
  let section: ChangelogSection | null = null;
  for (const line of raw.split(/\r?\n/)) {
    // Release headings are "## <version> — <date>" ("## Unreleased — <version>" for the pending one).
    const head = line.match(/^## (\S+) — (\S+)/);
    if (head) {
      const unreleased = head[1] === "Unreleased";
      release = { heading: line.slice(3), unreleased, version: unreleased ? head[2] : head[1], date: unreleased ? "" : head[2], sections: [] };
      releases.push(release);
      section = null;
      continue;
    }
    const sec = line.match(/^### (.+)/);
    if (sec && release) {
      section = { key: sec[1].trim().toLowerCase(), title: sec[1].trim(), items: [] };
      release.sections.push(section);
      continue;
    }
    if (!section) continue;
    const item = line.match(/^- (.+)/);
    if (item) section.items.push(item[1]);
    else if (/^\s{2,}\S/.test(line) && section.items.length) section.items[section.items.length - 1] += " " + line.trim();
  }
  return releases.filter((r) => r.sections.some((s) => s.items.length));
}

const INLINE = /(\*\*[^*]+\*\*|`[^`]+`|\[[^\]]+\]\(https?:\/\/[^)]+\)|https?:\/\/[^\s)]+)/g;

function inline(text: string, key: string): ReactNode[] {
  return text.split(INLINE).map((piece, i) => {
    const k = `${key}-${i}`;
    if (piece.startsWith("**") && piece.endsWith("**") && piece.length > 4)
      return <strong key={k} className="font-semibold text-[var(--color-text)]">{piece.slice(2, -2)}</strong>;
    if (piece.startsWith("`") && piece.endsWith("`") && piece.length > 2)
      return <code key={k} className="mono text-[12px]">{piece.slice(1, -1)}</code>;
    const md = piece.match(/^\[([^\]]+)\]\((https?:\/\/[^)]+)\)$/);
    if (md) return <a key={k} href={md[2]} target="_blank" rel="noreferrer" className="text-[var(--color-accent)] hover:underline">{md[1]}</a>;
    if (/^https?:\/\//.test(piece)) return <a key={k} href={piece} target="_blank" rel="noreferrer" className="text-[var(--color-accent)] hover:underline break-all">{piece}</a>;
    return piece;
  });
}

export function NewsBody({ text }: { text: string }) {
  return (
    <div className="mt-2 space-y-2.5 text-[13px] leading-relaxed text-[var(--color-muted)]">
      {text.split(/\n\s*\n/).map((block, i) => {
        const lines = block.split("\n").filter((l) => l.trim());
        if (lines.length && lines.every((l) => l.trimStart().startsWith("- "))) {
          return (
            <ul key={i} className="list-disc space-y-1.5 pl-5 marker:text-[var(--color-muted)]">
              {lines.map((l, j) => <li key={j}>{inline(l.trimStart().slice(2), `${i}-${j}`)}</li>)}
            </ul>
          );
        }
        return <p key={i}>{inline(block, String(i))}</p>;
      })}
    </div>
  );
}

function NewsTab({ lang, news: NEWS, onLeave }: { lang: string; news: NewsItem[]; onLeave: () => void }) {
  const { t } = useTranslation();
  // the hub's news count as its notices do: seen once a launch, clicks by button or link
  const hubIds = NEWS.filter((n) => n.id.startsWith("hub:")).map((n) => n.id.slice(4)).join(",");
  useEffect(() => {
    for (const id of hubIds ? hubIds.split(",") : []) reportNotice(id, "shown").catch((e: Error) => console.warn("[hub] news shown not recorded:", e.message));
  }, [hubIds]);
  if (NEWS.length === 0) return <p className="text-[13px] text-[var(--color-muted)] py-6 text-center">{t("news.empty")}</p>;
  const current = NEWS.filter(n => n.id.startsWith("hub:") || n === BUNDLED[0]);
  const archive = NEWS.filter(n => !current.includes(n));
  const press = (n: NewsItem, button: HubButton, index: number) => {
    const id = n.id.slice(4);
    reportNotice(id, button.action === "dismiss" ? "dismissed" : "clicked", button.action === "dismiss" ? undefined : `b${index}`)
      .catch((err: Error) => console.warn("[hub] news button not recorded:", err.message));
    if (button.action === "url" && button.url) window.open(button.url, "_blank", "noreferrer");
    if (button.action === "open" && button.target) {
      onLeave();
      openHubTarget(button.target);
    }
  };
  const article = (n: NewsItem) => (
        <article key={n.id} className="rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] p-3.5"
          onClickCapture={(e) => {
            if (n.id.startsWith("hub:")) reportHubLink(n.id.slice(4), e.target);
          }}>
          <div className="flex items-baseline justify-between gap-3">
            <h3 className="text-[14px] font-semibold">{pick(n.title, lang)}</h3>
            {n.date && <time className="text-[11px] text-[var(--color-muted)] shrink-0 tabnum" dateTime={n.date}>{new Date(n.date).toLocaleDateString(lang)}</time>}
          </div>
          {n.image && <img src={hubMediaUrl(n.image)} alt="" className="mt-2 max-h-56 w-full rounded-md object-cover" />}
          <NewsBody text={pick(n.body, lang)} />
          {n.ad?.label && <p className="mt-2 text-[11px] text-[var(--color-muted)]">{n.ad.erid ? t("hub.adErid", { erid: n.ad.erid }) : t("hub.ad")}</p>}
          {n.buttons && n.buttons.length > 0 && (
            <div className="mt-3 flex flex-wrap gap-2">
              {n.buttons.map((button, index) => (
                <button key={index} type="button" onClick={() => press(n, button, index)}
                  className={button.style === "primary" ? "px-3 py-1.5 rounded-lg text-[12px] font-semibold hover:opacity-90" : "px-3 py-1.5 rounded-lg text-[12px] border border-[var(--color-border)] text-[var(--color-text)] hover:bg-[var(--color-surface)]"}
                  style={button.style === "primary" ? { background: HUB_GRADIENTS.sunset, color: HUB_TEXT.sunset } : undefined}>
                  {button.label}
                </button>
              ))}
            </div>
          )}
          {n.settings === "models:ffmpeg" && (
            <button type="button" onClick={() => { onLeave(); openSettings("models:ffmpeg"); }}
              className="mr-4 mt-3 inline-flex min-h-9 items-center gap-2 rounded-lg bg-[var(--color-accent)] px-3 text-[13px] font-medium text-[var(--color-on-accent)]">
              <Boxes size={15} />{t("prefs.sections.models")} → {n.settingsLabel}
            </button>
          )}
          {n.release && (
            <a href={n.release} target="_blank" rel="noreferrer" className="mt-3 inline-flex items-center gap-1 text-[12px] text-[var(--color-accent)] hover:underline">
              {t("news.releaseNotes")}<ExternalLink size={11} />
            </a>
          )}
        </article>
  );
  return (
    <div className="space-y-3">
      {current.map(article)}
      {archive.length > 0 && <details>
        <summary className="cursor-pointer py-2 text-sm font-medium text-[var(--color-muted)] hover:text-[var(--color-text)]">
          {t("uxnews.more")} · {archive.length}
        </summary>
        <div className="space-y-3">{archive.map(article)}</div>
      </details>}
    </div>
  );
}

function ChangelogTab() {
  const { t } = useTranslation();
  const releases = useMemo(() => parseChangelog(changelogRaw), []);
  const sectionTitle = (s: ChangelogSection): string => {
    switch (s.key) {
      case "added": return t("news.sections.added");
      case "changed": return t("news.sections.changed");
      case "fixed": return t("news.sections.fixed");
      default: return s.title;
    }
  };
  return (
    <div>
      <p className="text-[11px] text-[var(--color-muted)] mb-3">{t("news.changelogNote")}</p>
      <div className="space-y-5">
        {releases.map((r) => (
          <section key={r.heading}>
            <h3 className="text-[14px] font-semibold flex items-baseline gap-2">
              <span>{r.unreleased ? `${t("news.unreleased")} · ${r.version}` : `v${r.version}`}</span>
              {!r.unreleased && <time className="text-[11px] font-normal text-[var(--color-muted)] tabnum" dateTime={r.date}>{r.date}</time>}
            </h3>
            {r.sections.filter((s) => s.items.length).map((s) => (
              <div key={s.key} className="mt-2">
                <div className="text-[11px] uppercase tracking-wide text-[var(--color-accent)] mb-1">{sectionTitle(s)}</div>
                <ul className="list-disc space-y-1 pl-5 text-[13px] leading-relaxed text-[var(--color-muted)] marker:text-[var(--color-muted)]">
                  {s.items.map((it, i) => <li key={i}>{inline(it, `${r.heading}-${s.key}-${i}`)}</li>)}
                </ul>
              </div>
            ))}
          </section>
        ))}
      </div>
    </div>
  );
}

// About reads only the feed already loaded by the toolbar; it never starts hub polling.
let toolbarFeed: { lang: string; hub: HubState | null } | null = null;
const listeners = new Set<() => void>();
function subscribeFeed(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function AboutNews() {
  const { t, i18n } = useTranslation();
  const lang = i18n.language;
  const hub = useSyncExternalStore(subscribeFeed, () => toolbarFeed?.lang === lang ? toolbarFeed.hub : null);
  const { news, error } = availableNews(lang, hub);
  const [showLog, setShowLog] = useState(false);
  const summary = "cursor-pointer rounded py-2 text-[13px] font-medium hover:text-[var(--color-accent)] focus-visible:outline-2";
  const note = (item: NewsItem) => (
    <article key={item.id} className="rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] p-3">
      <h5 className="text-[13px] font-semibold">{pick(item.title, lang)}</h5>
      {item.ad?.label && <p className="text-[11px]">{item.ad.erid ? t("hub.adErid", { erid: item.ad.erid }) : t("hub.ad")}</p>}
      <NewsBody text={pick(item.body, lang)} />
    </article>
  );
  return (
    <>
      {error && <p role="alert" className="text-[12px] text-[var(--color-warn)]">{t("uxnews.failed", { error })}</p>}
      {news.length ? note(news[0]) : <p className="text-[13px] text-[var(--color-muted)]">{t("news.empty")}</p>}
      {news.length > 1 && (
        <details>
          <summary className={summary}>{t("uxnews.more")}</summary>
          <div className="space-y-2">{news.slice(1).map(note)}</div>
        </details>
      )}
      <details onToggle={event => setShowLog(event.currentTarget.open)}>
        <summary className={summary}>{t("uxnews.technical")}</summary>
        {showLog && <ChangelogTab />}
      </details>
    </>
  );
}

type Tab = "news" | "changelog";

function WhatsNewModal({ onClose, news }: { onClose: () => void; news: NewsItem[] }) {
  const { t, i18n } = useTranslation();
  const [tab, setTab] = useState<Tab>("news");
  const dialog = useRef<HTMLDivElement>(null);
  useEscapeLayer(onClose, true, true, dialog);
  useLayoutEffect(() => { dialog.current?.querySelector("button")?.focus(); }, []);
  const tabCls = (on: boolean) =>
    `px-3 py-1.5 rounded-md text-[13px] transition-colors ${on ? "font-semibold shadow-[inset_0_-2px_var(--color-accent)] bg-[var(--color-surface-2)] text-[var(--color-text)] border border-[var(--color-border)]" : "text-[var(--color-muted)] hover:text-[var(--color-text)] border border-transparent"}`;
  return (
    <div className="fixed inset-0 z-50 grid place-items-center glass-scrim anim-fade" onClick={onClose}>
      <div ref={dialog} role="dialog" aria-modal="true" aria-label={t("news.title")}
        className="flex w-[min(92vw,760px)] max-h-[86vh] flex-col overflow-hidden rounded-xl glass-panel anim-pop p-5" onClick={(e) => e.stopPropagation()}>
        <div className="flex items-center justify-between mb-3">
          <span className="flex items-center gap-2 font-semibold"><Newspaper size={17} className="text-[var(--color-accent)]" />{t("news.title")}</span>
          <button onClick={onClose} aria-label={t("news.close")} className="grid size-9 place-items-center rounded-lg text-[var(--color-muted)] hover:text-[var(--color-text)]"><X size={16} /></button>
        </div>
        <div className="flex gap-1.5 mb-4">
          <button aria-pressed={tab === "news"} onClick={() => setTab("news")} className={tabCls(tab === "news")}>{t("news.tabNews")}</button>
          <button aria-pressed={tab === "changelog"} onClick={() => setTab("changelog")} className={tabCls(tab === "changelog")}>{t("news.tabChangelog")}</button>
        </div>
        <div key={tab} tabIndex={0} className="min-h-0 overflow-y-auto overscroll-contain pr-2 wrap-anywhere">
          {tab === "news" ? <NewsTab lang={i18n.language} news={news} onLeave={onClose} /> : <ChangelogTab />}
        </div>
      </div>
    </div>
  );
}

export default function WhatsNew() {
  const { t, i18n } = useTranslation();
  const lang = i18n.language;
  const hub = useHubState(lang);
  useEffect(() => {
    toolbarFeed = { lang, hub };
    listeners.forEach(listener => listener());
    return () => {
      toolbarFeed = null;
      listeners.forEach(listener => listener());
    };
  }, [lang, hub]);
  const { news: NEWS } = availableNews(lang, hub);
  const latest = NEWS.length ? NEWS[0].id : null;
  const [seen, setSeen] = useState<string | null>(readSeen);
  const [open, setOpen] = useState(false);
  const unseen = latest !== null && seen !== latest;
  const show = useCallback(() => {
    setOpen(true);
    if (latest) { writeSeen(latest); setSeen(latest); }
  }, [latest]);
  useEffect(() => onOpenNews(show), [show]);
  const setOverlay = useStore((s) => s.setOverlay);
  useEffect(() => {
    if (!open) return;
    setOverlay("news");
    return () => setOverlay(null);
  }, [open, setOverlay]);
  return (
    <>
      <button onClick={show} title={t("news.title")} aria-label={t("news.title")}
        className="relative p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] transition-colors">
        <Newspaper size={16} />
        {unseen && <span className="absolute top-1 right-1 w-1.5 h-1.5 rounded-full bg-[var(--color-accent)]" />}
      </button>
      {open && <WhatsNewModal onClose={() => setOpen(false)} news={NEWS} />}
    </>
  );
}
