// Call sounds generated with Web Audio, so the app ships no audio files.
// "incoming" is a two-tone chirp for a call that rings me; "outgoing" is a
// soft ringback while I wait for the other side to pick up.

import { useEffect } from "react";

export type Ring = "incoming" | "outgoing";

interface Tone {
  /** Start within the cycle, in seconds. */
  at: number;
  duration: number;
  frequencies: number[];
}

const PATTERNS: Record<Ring, { cycle: number; volume: number; tones: Tone[] }> = {
  incoming: {
    cycle: 2.4,
    volume: 0.18,
    tones: [
      { at: 0, duration: 0.18, frequencies: [880] },
      { at: 0.22, duration: 0.18, frequencies: [660] },
      { at: 0.44, duration: 0.18, frequencies: [880] },
      { at: 0.66, duration: 0.18, frequencies: [660] },
    ],
  },
  outgoing: {
    cycle: 4,
    volume: 0.06,
    tones: [{ at: 0, duration: 1.2, frequencies: [440, 480] }],
  },
};

let context: AudioContext | null = null;

function audio(): AudioContext | null {
  if (typeof window === "undefined" || !("AudioContext" in window)) return null;
  context ??= new AudioContext();
  // Browsers start contexts suspended until the user has interacted with
  // the page; until then the ring is silent (the toast still shows).
  if (context.state === "suspended") void context.resume().catch(() => {});
  return context;
}

function scheduleCycle(ctx: AudioContext, ring: Ring, start: number, out: AudioNode): void {
  const { volume, tones } = PATTERNS[ring];
  for (const tone of tones) {
    const t0 = start + tone.at;
    const t1 = t0 + tone.duration;
    const gain = ctx.createGain();
    // Short ramps avoid clicks.
    gain.gain.setValueAtTime(0, t0);
    gain.gain.linearRampToValueAtTime(volume, t0 + 0.02);
    gain.gain.setValueAtTime(volume, t1 - 0.03);
    gain.gain.linearRampToValueAtTime(0, t1);
    gain.connect(out);
    for (const f of tone.frequencies) {
      const osc = ctx.createOscillator();
      osc.type = "sine";
      osc.frequency.value = f;
      osc.connect(gain);
      osc.start(t0);
      osc.stop(t1);
    }
  }
}

/** Plays `ring` until the returned function is called. */
export function startRing(ring: Ring): () => void {
  const ctx = audio();
  if (!ctx) return () => {};
  const out = ctx.createGain();
  out.connect(ctx.destination);
  const { cycle } = PATTERNS[ring];
  let next = ctx.currentTime + 0.05;
  const tick = () => {
    // Keep about two cycles scheduled ahead.
    while (next < ctx.currentTime + cycle * 2) {
      scheduleCycle(ctx, ring, next, out);
      next += cycle;
    }
  };
  tick();
  const timer = window.setInterval(tick, (cycle * 1000) / 2);
  return () => {
    window.clearInterval(timer);
    out.disconnect();
  };
}

/** Plays `ring` while it's set. */
export function useRing(ring: Ring | null): void {
  useEffect(() => {
    if (!ring) return;
    return startRing(ring);
  }, [ring]);
}
