// What is being written in each channel: it stays when switching channels,
// and so does the outcome of a message that was still being sent.

import { create } from "zustand";

import type { FileRef } from "../e2ee/payload";
import type { Key } from "./chat";

export interface PendingFile {
  key: string;
  file: File;
  /** 0-1 while uploading. */
  progress: number | null;
}

export interface Composer {
  draft: string;
  files: PendingFile[];
  /** Files are deleted after this many seconds (null = the default). */
  expiresIn: number | null;
  sending: boolean;
  error: string | null;
}

const EMPTY: Composer = { draft: "", files: [], expiresIn: null, sending: false, error: null };

const useComposers = create<{ byChannel: Record<Key, Composer> }>(() => ({ byChannel: {} }));

export function useComposer(channel: Key | undefined): Composer {
  return useComposers((s) => (channel ? s.byChannel[channel] : undefined) ?? EMPTY);
}

export function composerOf(channel: Key): Composer {
  return useComposers.getState().byChannel[channel] ?? EMPTY;
}

export function patchComposer(channel: Key, change: Partial<Composer> | ((c: Composer) => Partial<Composer>)): void {
  useComposers.setState((s) => {
    const current = s.byChannel[channel] ?? EMPTY;
    const next = { ...current, ...(typeof change === "function" ? change(current) : change) };
    const byChannel = { ...s.byChannel };
    if (!next.draft && !next.files.length && !next.sending && !next.error) delete byChannel[channel];
    else byChannel[channel] = next;
    return { byChannel };
  });
}

/** A message that may or may not have arrived. */
export interface Attempt {
  content: string;
  nonce: string;
  /** Files that are uploaded already, by the key of the pending file. */
  uploads: Map<string, { ids: string[]; ref?: FileRef }>;
}

const attempts = new Map<Key, Attempt>();

let session = 0;

/** Tells whether the user signed out since this call. */
export function composerSession(): () => boolean {
  const mine = session;
  return () => mine !== session;
}

/**
 * The attempt to send this content: the previous one if it is the same
 * again (with the same expiry of its files), so that a repetition after a lost answer isn't stored twice.
 */
export function attemptFor(channel: Key, text: string, files: PendingFile[], expiresIn: number | null): Attempt {
  const content = JSON.stringify([text, files.map((f) => f.key), files.length ? expiresIn : null]);
  let attempt = attempts.get(channel);
  if (attempt?.content !== content) {
    attempt = { content, nonce: crypto.randomUUID(), uploads: new Map() };
    attempts.set(channel, attempt);
  }
  return attempt;
}

export function forgetAttempt(channel: Key): void {
  attempts.delete(channel);
}

/** On sign-out. */
export function clearComposers(): void {
  session += 1;
  attempts.clear();
  useComposers.setState({ byChannel: {} });
}
