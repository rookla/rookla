// Images of decorations (avatar frames, nameplates, banners), loaded like
// avatars: always through the user's own home server. Animated ones also
// get a still first frame, because they only move while pointed at.

import { useEffect, useState } from "react";
import { create } from "zustand";

import type { DecorationKind } from "../api/types";
import { BlobUrls, type Loaded } from "./blobUrls";
import { useSession } from "./session";

const PREF_KEY = "rookla.hideDecorations";

/** Whether other people's decorations are hidden (per device). */
export const useDecorationPrefs = create<{ hideOthers: boolean }>(() => {
  try {
    return { hideOthers: localStorage.getItem(PREF_KEY) === "1" };
  } catch {
    return { hideOthers: false };
  }
});

export function setHideDecorations(hideOthers: boolean): void {
  useDecorationPrefs.setState({ hideOthers });
  try {
    localStorage.setItem(PREF_KEY, hideOthers ? "1" : "0");
  } catch {
    // Applies to this tab only.
  }
}

/** Object URLs of an image; `moving` is set for animated ones. */
export interface DecorationImage {
  still: string;
  moving: string | null;
}

const text = (bytes: Uint8Array, at: number, length: number) => String.fromCharCode(...bytes.subarray(at, at + length));

/** Whether a GIF, WebP or PNG file has several frames. */
export function isAnimated(bytes: Uint8Array): boolean {
  if (text(bytes, 0, 4) === "GIF8") {
    // Each frame follows a graphic control extension (21 F9 04).
    let frames = 0;
    for (let i = 10; i + 2 < bytes.length; i++) {
      if (bytes[i] === 0x21 && bytes[i + 1] === 0xf9 && bytes[i + 2] === 0x04 && ++frames > 1) return true;
    }
    return false;
  }
  if (text(bytes, 0, 4) === "RIFF") return text(bytes, 12, 4) === "VP8X" && ((bytes[20] ?? 0) & 0x02) !== 0;
  if (text(bytes, 1, 3) === "PNG") {
    // The animation chunk comes before the image data.
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    for (let at = 8; at + 8 <= bytes.length; at += 12 + view.getUint32(at)) {
      const chunk = text(bytes, at + 4, 4);
      if (chunk === "acTL") return true;
      if (chunk === "IDAT") return false;
    }
  }
  return false;
}

export async function blobIsAnimated(blob: Blob): Promise<boolean> {
  return isAnimated(new Uint8Array(await blob.arrayBuffer()));
}

async function firstFrame(blob: Blob): Promise<Blob> {
  const bitmap = await createImageBitmap(blob);
  const canvas = document.createElement("canvas");
  canvas.width = bitmap.width;
  canvas.height = bitmap.height;
  canvas.getContext("2d")?.drawImage(bitmap, 0, 0);
  bitmap.close();
  return new Promise((resolve, reject) =>
    canvas.toBlob((still) => (still ? resolve(still) : reject(new Error("encoding failed")))),
  );
}

/** Path of a decoration at the viewer's home server. */
export function decorationPath(homeServer: string, server: string, hash: string): string {
  if (server === homeServer) return `/decorations/images/${hash}`;
  return `/decoration-proxy?${new URLSearchParams({ server, hash })}`;
}

/** Images not on screen right now stay in memory up to this size. */
const images = new BlobUrls<DecorationImage | null>(30 * 1024 * 1024);

/** Forgets all loaded images (on sign-out). */
export function clearDecorationImages(): void {
  images.clear();
}

/** The image `hash` from `server` (default: the home server). */
export function useDecorationImage(hash: string | null | undefined, server?: string): DecorationImage | null {
  const home = useSession((s) => s.api);
  const path = hash && home ? decorationPath(home.serverName, server ?? home.serverName, hash) : null;
  const key = path && home ? `${home.serverName}|${path}` : null;
  const [state, setState] = useState<{ key: string; image: DecorationImage | null } | null>(null);
  useEffect(() => {
    if (!path || !key || !home) return;
    const load = async (): Promise<Loaded<DecorationImage | null>> => {
      const blob = await home.requestBlob(path);
      if (!blob.type.startsWith("image/")) return { value: null, urls: [], bytes: 0 };
      const still = (await blobIsAnimated(blob)) ? await firstFrame(blob) : null;
      const url = URL.createObjectURL(blob);
      if (!still) return { value: { still: url, moving: null }, urls: [url], bytes: blob.size };
      const stillUrl = URL.createObjectURL(still);
      return { value: { still: stillUrl, moving: url }, urls: [url, stillUrl], bytes: blob.size + still.size };
    };
    let cancelled = false;
    // A failure (offline, rate limit) isn't kept: the next one who shows it
    // tries again.
    images
      .acquire(key, load)
      .catch(() => null)
      .then((image) => !cancelled && setState({ key, image }));
    return () => {
      cancelled = true;
      images.release(key);
    };
  }, [path, key, home]);
  if (!key) return null;
  return state && state.key === key ? state.image : (images.peek(key) ?? null);
}

/** What uploads are scaled to (animated images are kept as they are). */
export const DECORATION_SIZE: Record<DecorationKind, { width: number; height: number }> = {
  frame: { width: 240, height: 240 },
  nameplate: { width: 600, height: 100 },
  banner: { width: 960, height: 320 },
};

/** Largest file per kind (the server checks it too). */
export const DECORATION_MAX_BYTES: Record<DecorationKind, number> = {
  frame: 1024 * 1024,
  nameplate: 1024 * 1024,
  banner: 2 * 1024 * 1024,
};

/**
 * Where an image is drawn on the target: frames fit in completely,
 * scaled by `adjust` (0.5 = as large as possible, up to twice or half of
 * that); the others fill it, with `adjust` choosing the visible part.
 */
export function placement(kind: DecorationKind, w: number, h: number, adjust: number) {
  const { width, height } = DECORATION_SIZE[kind];
  const scale =
    kind === "frame" ? Math.min(width / w, height / h) * 2 ** (adjust * 2 - 1) : Math.max(width / w, height / h);
  const at = kind === "frame" ? 0.5 : adjust;
  return { x: (width - w * scale) * at, y: (height - h * scale) * at, width: w * scale, height: h * scale };
}

/** Draws a still image at the size its kind is shown in. */
export async function renderDecoration(file: Blob, kind: DecorationKind, adjust: number): Promise<Blob> {
  const bitmap = await createImageBitmap(file);
  const canvas = document.createElement("canvas");
  canvas.width = DECORATION_SIZE[kind].width;
  canvas.height = DECORATION_SIZE[kind].height;
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("canvas unavailable");
  ctx.imageSmoothingQuality = "high";
  const p = placement(kind, bitmap.width, bitmap.height, adjust);
  ctx.drawImage(bitmap, p.x, p.y, p.width, p.height);
  bitmap.close();
  const encode = (type: string, quality?: number) =>
    new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, type, quality));
  const webp = await encode("image/webp", 0.9);
  if (webp?.type === "image/webp") return webp;
  const png = await encode("image/png");
  if (!png) throw new Error("encoding failed");
  return png;
}
