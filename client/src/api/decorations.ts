// Decorations (avatar frames, nameplates, banners) over the REST API of the
// user's home server.

import type { ApiClient } from "./client";
import type { Decoration, DecorationKind, DecorationReviewQueue, MyDecorations, User, UserProfile } from "./types";

export const DECORATION_PAGE = 48;

export const myDecorations = (api: ApiClient) => api.request<MyDecorations>("GET", "/users/@me/decorations");

/** Puts decorations on (by image hash) or takes them off (empty string). */
export const wearDecorations = (api: ApiClient, worn: Partial<Record<DecorationKind, string>>) =>
  api.request<{ user: User; profile: UserProfile }>("PUT", "/users/@me/decorations", worn);

/** `builtin`: also those built-in ones, whose names here are translated. */
export function decorationGallery(api: ApiClient, kind: DecorationKind, query: string, builtin: string[], before?: string) {
  const q = new URLSearchParams({ kind });
  if (builtin.length) q.set("builtin", builtin.join(","));
  if (query) q.set("q", query);
  if (before) q.set("before", before);
  return api.request<Decoration[]>("GET", `/decorations?${q}`);
}

export const deleteDecoration = (api: ApiClient, id: string) => api.request<void>("DELETE", `/decorations/${id}`);

/** Asks the reviewers to put it into the gallery. */
export const submitDecoration = (api: ApiClient, id: string) => api.request<Decoration>("PUT", `/decorations/${id}/submission`);

/** Takes it back out of the gallery or the review queue. */
export const withdrawDecoration = (api: ApiClient, id: string) =>
  api.request<Decoration>("DELETE", `/decorations/${id}/submission`);

export const reportDecoration = (api: ApiClient, hash: string, reason: string) =>
  api.request<void>("POST", `/decorations/images/${hash}/report`, { reason });

export const decorationReviews = (api: ApiClient) => api.request<DecorationReviewQueue>("GET", "/decorations/review");

export const reviewDecoration = (api: ApiClient, id: string, approve: boolean, note?: string) =>
  api.request<void>("POST", `/decorations/${id}/review`, { approve, note });

/** Reviewers: removes an image from the gallery and everyone wearing it. */
export const removeDecorationImage = (api: ApiClient, hash: string) =>
  api.request<void>("DELETE", `/decorations/images/${hash}`);

export const dismissDecorationReports = (api: ApiClient, hash: string) =>
  api.request<void>("DELETE", `/decorations/images/${hash}/reports`);

export const decorationReviewers = (api: ApiClient) => api.request<User[]>("GET", "/decorations/reviewers");

export const addDecorationReviewer = (api: ApiClient, username: string) =>
  api.request<User>("PUT", `/decorations/reviewers/${encodeURIComponent(username)}`);

export const removeDecorationReviewer = (api: ApiClient, username: string) =>
  api.request<void>("DELETE", `/decorations/reviewers/${encodeURIComponent(username)}`);
