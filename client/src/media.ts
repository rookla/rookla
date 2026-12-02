// Image previews made in the browser for encrypted channels, where the
// server only sees ciphertext. Mirrors the server's thumbnails: they fit a
// 640×480 box, small images and animations get none.

import { INLINE_IMAGES } from "./store/files";

export const THUMB_WIDTH = 640;
export const THUMB_HEIGHT = 480;
const SMALL_FILE = 256 * 1024;

export interface ImageInfo {
  /** Displayed size (after EXIF rotation). */
  w: number;
  h: number;
  thumb: Blob | null;
}

/** Whether the first bytes of a GIF or WebP file mark it as animated. */
export function isAnimated(head: Uint8Array): boolean {
  const ascii = (from: number, to: number) => String.fromCharCode(...head.slice(from, to));
  if (ascii(0, 4) === "GIF8") return true;
  return head.length > 20 && ascii(0, 4) === "RIFF" && ascii(12, 16) === "VP8X" && (head[20]! & 0x02) !== 0;
}

/** Size that fits `w`×`h` into the box, keeping the aspect ratio. */
export function fitInto(w: number, h: number, maxW: number, maxH: number): { w: number; h: number } {
  const scale = Math.min(maxW / w, maxH / h, 1);
  return { w: Math.max(1, Math.round(w * scale)), h: Math.max(1, Math.round(h * scale)) };
}

function toBlob(canvas: HTMLCanvasElement, type: string): Promise<Blob | null> {
  return new Promise((resolve) => canvas.toBlob(resolve, type, 0.8));
}

/** Size and (if useful) a preview of an image file; null for other files. */
export async function inspectImage(file: Blob): Promise<ImageInfo | null> {
  if (!INLINE_IMAGES.includes(file.type) || typeof createImageBitmap !== "function") return null;
  let bitmap: ImageBitmap;
  try {
    bitmap = await createImageBitmap(file, { imageOrientation: "from-image" });
  } catch {
    return null;
  }
  try {
    const w = bitmap.width;
    const h = bitmap.height;
    const head = new Uint8Array(await file.slice(0, 32).arrayBuffer());
    if (isAnimated(head) || (w <= THUMB_WIDTH && h <= THUMB_HEIGHT && file.size <= SMALL_FILE)) {
      return { w, h, thumb: null };
    }
    const size = fitInto(w, h, THUMB_WIDTH, THUMB_HEIGHT);
    const canvas = document.createElement("canvas");
    canvas.width = size.w;
    canvas.height = size.h;
    const ctx = canvas.getContext("2d");
    if (!ctx) return { w, h, thumb: null };
    ctx.drawImage(bitmap, 0, 0, size.w, size.h);
    // WebP keeps transparency; browsers without WebP encoding return PNG.
    let thumb = await toBlob(canvas, "image/webp");
    if (thumb && thumb.type !== "image/webp" && file.type === "image/jpeg") thumb = await toBlob(canvas, "image/jpeg");
    // A preview larger than the image itself is pointless.
    return { w, h, thumb: thumb && thumb.size < file.size ? thumb : null };
  } finally {
    bitmap.close();
  }
}
