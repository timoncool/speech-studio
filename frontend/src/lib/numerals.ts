export type NumeralRequestBlock = { id: string; text: string; lang: string; engine: string };

/** Return only conversions whose block still matches the request snapshot. */
export function safeNumeralUpdates(
  current: readonly NumeralRequestBlock[],
  requested: readonly NumeralRequestBlock[],
  converted: readonly (string | null)[],
): { id: string; text: string }[] {
  const byId = new Map(current.map((block) => [block.id, block]));
  return requested.flatMap((before, index) => {
    const text = converted[index];
    const now = byId.get(before.id);
    return text != null && text !== before.text && now?.text === before.text && now.lang === before.lang && now.engine === before.engine
      ? [{ id: before.id, text }]
      : [];
  });
}
