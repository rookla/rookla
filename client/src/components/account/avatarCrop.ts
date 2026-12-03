// Geometry of the avatar cropper: a square viewport over an image that the
// user moves and zooms. The image always covers the whole viewport.

/** Side of the square output image in pixels (smaller sources aren't upscaled). */
export const OUTPUT_SIZE = 512;
export const MAX_ZOOM = 5;

export interface CropState {
  /** 1 = the image's short side just fills the viewport. */
  zoom: number;
  /** Offset of the image centre from the viewport centre, in viewport pixels. */
  x: number;
  y: number;
}

/** Viewport pixels per source pixel. */
export function scaleOf(width: number, height: number, view: number, zoom: number): number {
  return (view / Math.min(width, height)) * zoom;
}

/** Keeps zoom in range and the image covering the viewport. */
export function clampCrop(c: CropState, width: number, height: number, view: number): CropState {
  const zoom = Math.min(MAX_ZOOM, Math.max(1, c.zoom));
  const s = scaleOf(width, height, view, zoom);
  const maxX = Math.max(0, (width * s - view) / 2);
  const maxY = Math.max(0, (height * s - view) / 2);
  return {
    zoom,
    x: Math.min(maxX, Math.max(-maxX, c.x)),
    y: Math.min(maxY, Math.max(-maxY, c.y)),
  };
}

/**
 * Zooms to `zoom` while the image point under `(px, py)` (viewport
 * coordinates relative to its centre) stays where it is.
 */
export function zoomAt(c: CropState, zoom: number, px: number, py: number, width: number, height: number, view: number): CropState {
  const next = Math.min(MAX_ZOOM, Math.max(1, zoom));
  const ratio = next / c.zoom;
  return clampCrop({ zoom: next, x: px - (px - c.x) * ratio, y: py - (py - c.y) * ratio }, width, height, view);
}

/** The square of the source image that the viewport shows. */
export function sourceRect(c: CropState, width: number, height: number, view: number): { sx: number; sy: number; size: number } {
  const s = scaleOf(width, height, view, c.zoom);
  const size = view / s;
  return { sx: width / 2 - (view / 2 + c.x) / s, sy: height / 2 - (view / 2 + c.y) / s, size };
}

/** Side of the output image: the crop's source size, at most OUTPUT_SIZE. */
export function outputSize(sourceSize: number): number {
  return Math.max(1, Math.min(OUTPUT_SIZE, Math.round(sourceSize)));
}
