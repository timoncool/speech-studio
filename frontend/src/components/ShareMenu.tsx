import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Copy, ExternalLink, Share2 } from "lucide-react";
import { named } from "../lib/a11y";
import { useEscapeLayer } from "../lib/escape";
import { LINKS } from "../lib/links";

/** Where a text and a link are posted, as VideoSOS and YuE2 Studio list them. */
const PLACES: Array<{ id: "telegram" | "x" | "vk" | "whatsapp" | "reddit"; url: (text: string, link: string) => string }> = [
  { id: "telegram", url: (text, link) => `https://t.me/share/url?url=${encodeURIComponent(link)}&text=${encodeURIComponent(text)}` },
  { id: "x", url: (text, link) => `https://twitter.com/intent/tweet?text=${encodeURIComponent(text)}&url=${encodeURIComponent(link)}` },
  { id: "vk", url: (text, link) => `https://vk.com/share.php?url=${encodeURIComponent(link)}&title=${encodeURIComponent(text)}` },
  { id: "whatsapp", url: (text, link) => `https://wa.me/?text=${encodeURIComponent(`${text}\n${link}`)}` },
  { id: "reddit", url: (text, link) => `https://reddit.com/submit?url=${encodeURIComponent(link)}&title=${encodeURIComponent(text)}` },
];

const canShareFiles = () => typeof navigator !== "undefined" && typeof navigator.share === "function" && typeof navigator.canShare === "function";

type ShareMenuProps = { title: string; file: () => Promise<File>; onAction?: () => void; showNote?: boolean };

export default function ShareMenu(props: ShareMenuProps) {
  return <ShareOptions key={props.title} {...props} />;
}

function ShareOptions({ title, file, onAction, showNote = true }: ShareMenuProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [note, setNote] = useState<{ text: string; error: boolean } | null>(null);
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const text = t("share.text", { title });
  const available = canShareFiles();
  useEscapeLayer(() => setOpen(false), open, false);
  useLayoutEffect(() => () => { pending.current = false; }, []);
  const clearFeedback = () => {
    setNote(null);
    onAction?.();
  };
  const run = async (action: "file" | "copy") => {
    if (pending.current || (action === "file" && !available)) return;
    pending.current = true;
    setBusy(true);
    clearFeedback();
    setOpen(false);
    try {
      if (action === "copy") {
        await navigator.clipboard.writeText(`${text}\n${LINKS.repo}`);
        if (pending.current) setNote({ text: t("share.copied"), error: false });
        return;
      }
      const shared = await file();
      if (!pending.current) return;
      const data = { files: [shared] };
      if (!navigator.canShare(data)) {
        setNote({ text: t("share.fileRefused"), error: true });
        return;
      }
      try {
        await navigator.share(data);
      } catch (e) {
        if (e instanceof DOMException && e.name === "AbortError") return;
        throw e;
      }
    } catch (e) {
      if (pending.current) setNote({ text: t("share.failed", { reason: e instanceof Error ? e.message : String(e) }), error: true });
    } finally {
      if (pending.current) {
        pending.current = false;
        setBusy(false);
      }
    }
  };
  const item = "flex w-full items-center gap-2.5 px-3 py-2 rounded-md text-[12px] text-left text-[var(--color-text)] hover:bg-[var(--color-surface-2)] disabled:opacity-40";
  return (
    <div className="relative inline-flex items-center gap-1.5">
      <button onClick={() => { clearFeedback(); setOpen(!open); }} disabled={busy} aria-haspopup="menu" aria-expanded={open} {...named(t("share.title"))}
        className="p-1.5 rounded-lg border border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-40"><Share2 size={13} /></button>
      {open && (
        <>
          <div className="fixed inset-0 z-40" onClick={() => setOpen(false)} />
          <div role="menu" aria-label={t("share.title")} className="absolute left-0 top-full mt-1 z-50 w-60 rounded-xl border border-[var(--color-border)] bg-[var(--color-surface)] shadow-xl p-1.5">
            <button role="menuitem" disabled={!available} onClick={() => void run("file")} className={item}>
              <Share2 size={13} className="text-[var(--color-muted)]" />{available ? t("share.file") : t("share.fileUnavailable")}
            </button>
            <div className="my-1 border-t border-[var(--color-border)]" />
            {PLACES.map((place) => (
              <a key={place.id} role="menuitem" href={place.url(text, LINKS.repo)} target="_blank" rel="noreferrer" onClick={() => { clearFeedback(); setOpen(false); }} className={item}>
                <ExternalLink size={13} className="text-[var(--color-muted)]" />{t(`share.places.${place.id}`)}
              </a>
            ))}
            <div className="my-1 border-t border-[var(--color-border)]" />
            <button role="menuitem" onClick={() => void run("copy")} className={item}>
              <Copy size={13} className="text-[var(--color-muted)]" />{t("share.copyText")}
            </button>
          </div>
        </>
      )}
      {showNote && note && <span role={note.error ? "alert" : "status"} className={`text-[11px] ${note.error ? "text-[var(--color-warn)]" : "text-[var(--color-muted)]"}`}>{note.text}</span>}
    </div>
  );
}
