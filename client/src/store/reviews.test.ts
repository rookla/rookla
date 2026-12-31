import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ApiClient } from "../api/client";
import type { OpenReviews } from "../api/moderation";
import { forgetReviews, recordReviewEvent, refreshReviews, resetReviews, REVIEWS_DELAY_MS, useReviews } from "./reviews";

const api = (serverName: string, request: () => Promise<OpenReviews>) =>
  ({ serverName, request: vi.fn(request) }) as unknown as ApiClient & { request: ReturnType<typeof vi.fn> };

const open = (reports: number): OpenReviews => ({ guilds: [{ guild_id: "1", reports }], reports, decorations: 0 });

describe("reviews", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => {
    resetReviews();
    vi.useRealTimers();
  });

  it("asks once for several changes and replaces only that server's numbers", async () => {
    let count = 2;
    const a = api("a", () => Promise.resolve(open(count)));
    const b = api("b", () => Promise.resolve(open(5)));
    refreshReviews(b);
    for (let i = 0; i < 3; i++) recordReviewEvent(a, "a", { t: "REVIEWS_UPDATE", d: {} });
    await vi.advanceTimersByTimeAsync(REVIEWS_DELAY_MS);
    expect(a.request).toHaveBeenCalledTimes(1);
    expect(useReviews.getState().guilds).toEqual({ "a|1": 2, "b|1": 5 });

    count = 0;
    recordReviewEvent(a, "a", { t: "REVIEWS_UPDATE", d: {} });
    await vi.advanceTimersByTimeAsync(REVIEWS_DELAY_MS);
    expect(useReviews.getState().reports).toEqual({ a: 0, b: 5 });
  });

  it("ignores a slow, older answer and answers after the server is gone", async () => {
    const answers: ((o: OpenReviews) => void)[] = [];
    const a = api("a", () => new Promise((resolve) => answers.push(resolve)));
    refreshReviews(a);
    await vi.advanceTimersByTimeAsync(REVIEWS_DELAY_MS);
    refreshReviews(a);
    await vi.advanceTimersByTimeAsync(REVIEWS_DELAY_MS);
    answers[1]!(open(1));
    answers[0]!(open(9));
    await vi.advanceTimersByTimeAsync(0);
    expect(useReviews.getState().reports).toEqual({ a: 1 });

    refreshReviews(a);
    await vi.advanceTimersByTimeAsync(REVIEWS_DELAY_MS);
    forgetReviews("a");
    answers[2]!(open(3));
    await vi.advanceTimersByTimeAsync(0);
    expect(useReviews.getState().reports).toEqual({});
  });
});
