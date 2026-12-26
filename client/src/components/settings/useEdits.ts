import { useState } from "react";

/**
 * Form state that only holds what the user changed: every other field
 * follows `current`, so saving never puts back an older value that someone
 * else has changed since the form was opened.
 */
export function useEdits<T extends object>(current: T) {
  const [edits, setEdits] = useState<Partial<T>>({});
  return {
    values: { ...current, ...edits } as T,
    /** The edited fields that differ from the current values. */
    changes: changedFields(current, edits),
    edit: (change: Partial<T>) => setEdits((e) => ({ ...e, ...change })),
    /** After saving `saved`: those fields follow the current values again. */
    done: (saved: Partial<T>) => setEdits((e) => withoutSaved(e, saved)),
  };
}

export function changedFields<T extends object>(current: T, edits: Partial<T>): Partial<T> {
  return pick(edits, (key, value) => value !== current[key]);
}

export function withoutSaved<T extends object>(edits: Partial<T>, saved: Partial<T>): Partial<T> {
  return pick(edits, (key, value) => !(key in saved) || saved[key] !== value);
}

function pick<T extends object>(from: Partial<T>, keep: (key: keyof T, value: T[keyof T]) => boolean): Partial<T> {
  const out: Partial<T> = {};
  for (const key of Object.keys(from) as (keyof T)[]) {
    const value = from[key] as T[keyof T];
    if (keep(key, value)) out[key] = value;
  }
  return out;
}

/** Permission bits switched on and off in a form, apart from the others. */
export interface BitEdits {
  on: bigint;
  off: bigint;
}

export const NO_BITS: BitEdits = { on: 0n, off: 0n };

/** `current` with the edited bits applied. */
export function applyBits(current: string, edits: BitEdits): string {
  return ((BigInt(current) | edits.on) & ~edits.off).toString();
}

/** The edits after a checkbox turned `before` into `after`. */
export function editBits(edits: BitEdits, before: string, after: string): BitEdits {
  const [a, b] = [BigInt(before), BigInt(after)];
  const [on, off] = [b & ~a, a & ~b];
  return { on: (edits.on & ~off) | on, off: (edits.off & ~on) | off };
}
