import { describe, expect, test } from "bun:test";
import { enqueuedMessage } from "./enqueued";

const msg = (queued: number, skipped = 0, already = 0) =>
  enqueuedMessage({ queued, skipped, already });

describe("enqueuedMessage", () => {
  test("only queued", () => {
    expect(msg(1)).toBe("Queued 1 Track for analysis");
    expect(msg(12345)).toBe("Queued 12,345 Tracks for analysis");
  });

  test("queued and skipped", () => {
    expect(msg(3, 2)).toBe(
      "Queued 3 Tracks for analysis; skipped 2 already analysed",
    );
    expect(msg(3, 2, 1)).toBe(
      "Queued 3 Tracks for analysis; skipped 2 already analysed and 1 already queued",
    );
    expect(msg(3, 0, 4)).toBe(
      "Queued 3 Tracks for analysis; skipped 4 already queued",
    );
  });

  test("nothing queued", () => {
    expect(msg(0, 1500)).toBe(
      "Nothing new to analyse; skipped 1,500 already analysed",
    );
    expect(msg(0, 0, 2)).toBe(
      "Nothing new to analyse; skipped 2 already queued",
    );
    expect(msg(0)).toBe("No Tracks to analyse");
  });
});
