import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ROLE_CHANGED, useChanged } from "../../lib/mcpBridge";
import { talkApi, type LiveRoles, type RoleReview } from "../../lib/talk";
import { errorText } from "../../lib/voices";
import Hint from "../Hint";

const metrics = ["words", "wpm", "fillers_per_100_words", "pauses_500", "pauses_1000", "start_latency_median_ms"] as const;

function LastReview({ review }: { review: RoleReview }) {
  const { t, i18n } = useTranslation();
  if ("problem" in review) return <p role="alert">{t("roleReview.problem")}</p>;
  const compared = metrics.filter(key => review.comparison[key]);
  if (!review.goal && !review.quotes.length && !review.fixes.length && !compared.length) return null;
  return (
    <details data-mcp-secret="" data-person-only="" className="space-y-2 wrap-anywhere">
      <summary className="cursor-pointer font-medium">{t("roleReview.title")}</summary>
      {(["quotes", "fixes"] as const).map(section => review[section].length > 0 && (
        <div key={section}>
          <p className="text-[var(--color-muted)]">{t(`roleReview.${section}`)}</p>
          <ol className="list-decimal pl-5">{review[section].map((item, index) => <li key={index}>{item}</li>)}</ol>
        </div>
      ))}
      {review.goal && <p>{t("roleReview.goal")}: {review.goal}</p>}
      {compared.length > 0 && (
        <table className="w-full text-right tabular-nums">
          <thead><tr>
            <th scope="col" className="text-left">{t("roleReview.metric")}</th>
            <th scope="col">{t("roleReview.previous")}</th>
            <th scope="col">{t("roleReview.latest")}</th>
          </tr></thead>
          <tbody>{compared.map(key => {
            const row = review.comparison[key]!;
            return <tr key={key}>
              <th scope="row" className="text-left font-normal">{t(`roleReview.${key}`)}</th>
              <td>{row.before.toLocaleString(i18n.language)}</td>
              <td>{row.now.toLocaleString(i18n.language)}</td>
            </tr>;
          })}</tbody>
        </table>
      )}
    </details>
  );
}

/** The role of the Live conversation: the person picks one of the studio's folder, and sees the one the agent took. */
export default function RolePicker() {
  const { t, i18n } = useTranslation();
  const lang = i18n.language;
  const [roles, setRoles] = useState<LiveRoles | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const generation = useRef(0);
  const [pending, setPending] = useState(false);

  const load = useCallback(() => {
    const request = ++generation.current;
    talkApi.roles(lang, true).then((r) => {
      if (generation.current !== request) return;
      setRoles(r);
      setError(null);
    }, (e: unknown) => {
      if (generation.current !== request) return;
      setRoles(null);
      setError(errorText(e));
    });
  }, [lang]);
  useEffect(() => {
    load();
    return () => { generation.current++; };
  }, [load]);
  useChanged(ROLE_CHANGED, () => {
    setRoles(null);
    load();
  });

  const playing = roles?.playing ?? null;
  const listed = roles?.roles.find((r) => r.id === playing?.id);
  const pick = (id: string) => {
    const request = ++generation.current;
    setPending(true);
    setOpen(false);
    talkApi.setRole(id || null, lang).catch((e: unknown) => {
      if (generation.current === request) setError(errorText(e));
    }).finally(() => setPending(false));
  };
  const review = roles?.review;

  return (
    <>
      <div className="flex flex-wrap items-center gap-2 min-w-0 text-[12px]">
        <label className="flex items-center gap-1 min-w-0 max-w-full">
          <select aria-label={t("talk.role")} title={playing?.name} disabled={pending || !roles} value={playing?.id ?? ""} onChange={(e) => pick(e.target.value)} className="min-w-0 max-w-40 bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1.5 text-[12px]">
            <option value="">{t("talk.roleNone")}</option>
            {playing && !listed && <option value={playing.id}>{playing.name}</option>}
            {roles?.roles.map((r) => <option key={r.id} value={r.id} disabled={!!r.problem} title={r.problem ? t("talk.roleBroken", { problem: r.problem }) : r.goal ?? undefined}>{r.name}</option>)}
          </select>
          <Hint text={t("talk.roleHint")} />
        </label>
        {playing && (
          <button onClick={() => setOpen((v) => !v)} aria-expanded={open} className="max-w-full rounded-md border border-[var(--color-border)] px-2 py-1 hover:border-[var(--color-accent)]">{t("talk.roleDetails")}</button>
        )}
      </div>
      {playing?.goal && <p className="order-last w-full truncate text-[12px] text-[var(--color-muted)]" title={playing.goal}>{playing.goal}</p>}
      {playing && open && !pending && (
        <div className="order-last w-full text-[12px] max-h-[40vh] overflow-y-auto rounded-xl border border-[var(--color-border)] bg-[var(--color-surface)] p-3 space-y-2">
          <p className="text-[var(--color-muted)]">
            {t("talk.roleDifficulty", { n: playing.difficulty })} · {t("talk.roleTurns", { n: playing.turns_taken, of: playing.turns })}
          </p>
          {playing.opens && <p><span className="text-[var(--color-muted)]">{t("talk.roleOpens")}: </span>{playing.opens}</p>}
          {playing.checks.length > 0 && (
            <div>
              <p className="text-[var(--color-muted)]">{t("talk.roleChecks")}</p>
              <ul className="list-disc pl-4">{playing.checks.map((c) => <li key={c}>{c}</li>)}</ul>
            </div>
          )}
          {playing.notes.length > 0 && (
            <div>
              <p className="text-[var(--color-muted)]">{t("talk.roleNotes")}</p>
              <ul className="list-disc pl-4">{playing.notes.map((n) => <li key={n}>{n}</li>)}</ul>
            </div>
          )}
          {review && review.role === playing.id && <LastReview key={playing.id} review={review} />}
        </div>
      )}
      {error && <p role="alert" className="order-last w-full text-[12px] text-[var(--color-warn)]">{error}</p>}
    </>
  );
}
