// What the toast says after queuing Tracks for analysis.
import type { Enqueued } from "./api";

const count = (n: number) => new Intl.NumberFormat("en").format(n);
const tracks = (n: number) => (n === 1 ? "1 Track" : `${count(n)} Tracks`);

/** The queued and skipped counts in words, e.g. "Queued 3 Tracks; skipped 2 already analysed". */
export function enqueuedMessage({
  queued,
  skipped,
  already,
}: Enqueued): string {
  const reasons = [
    skipped > 0 && `${count(skipped)} already analysed`,
    already > 0 && `${count(already)} already queued`,
  ].filter(Boolean);
  if (queued === 0 && reasons.length === 0) return "No Tracks to analyse";
  const head =
    queued > 0
      ? `Queued ${tracks(queued)} for analysis`
      : "Nothing new to analyse";
  return reasons.length === 0
    ? head
    : `${head}; skipped ${reasons.join(" and ")}`;
}
