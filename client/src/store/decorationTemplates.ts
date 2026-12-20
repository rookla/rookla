// Templates for people who draw their own decorations: which areas of the
// image stay visible, lie under a name or cover the avatar. Built here
// rather than shipped as files, so they follow the sizes decorations are
// drawn at and the language of the interface.

import type { DecorationKind } from "../api/types";
import { DECORATION_SIZE } from "./decorations";

/** What an area means: draw here, draw here with care, keep free, or a mark. */
export type AreaTone = "art" | "care" | "free" | "mark";

/** The areas of each kind, in the order the legend lists them. */
export const TEMPLATE_AREAS = {
  frame: { outside: "art", edge: "care", avatar: "free", status: "mark" },
  nameplate: { art: "art", name: "care", crop: "mark" },
  banner: { art: "art", avatar: "free", frame: "mark" },
} as const satisfies Record<DecorationKind, Record<string, AreaTone>>;

/** How much larger than its final size a template is. Animated images are
 * uploaded unscaled, so it has to stay within the server's 2048 pixels. */
export const TEMPLATE_SCALE: Record<DecorationKind, number> = { frame: 4, nameplate: 3, banner: 2 };

export function templateSize(kind: DecorationKind): { width: number; height: number } {
  const { width, height } = DECORATION_SIZE[kind];
  return { width: width * TEMPLATE_SCALE[kind], height: height * TEMPLATE_SCALE[kind] };
}

/** The same colours as the legend in styles.css (.area-…). */
const COLOR: Record<AreaTone, string> = { art: "#2fb672", care: "#f0a020", free: "#e5484d", mark: "#3a8dff" };

const escape = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

type Label = (area: string) => string;

const zone = (tone: AreaTone, shape: string) =>
  `<g fill="${COLOR[tone]}" fill-opacity="0.28" stroke="${COLOR[tone]}" stroke-width="1.5">${shape}</g>`;
/** Areas to keep free are hatched too, not just red. */
const keepFree = (shape: string) => `${zone("free", shape)}<g fill="url(#hatch)">${shape}</g>`;
const mark = (shape: string) =>
  `<g fill="none" stroke="${COLOR.mark}" stroke-width="2" stroke-dasharray="6 4">${shape}</g>`;

const text = (x: number, y: number, size: number, content: string, anchor = "middle") =>
  `<text x="${x}" y="${y}" font-size="${size}" text-anchor="${anchor}" dominant-baseline="central" font-family="sans-serif" font-weight="700" fill="#fff" stroke="#14141c" stroke-width="${size / 5}" stroke-linejoin="round" paint-order="stroke">${escape(content)}</text>`;

// Frames are drawn at 120 % of the avatar, so its edge is at radius 100 of
// 240 units. The status dot is the one of the 32 px avatar in lists.
function frameAreas(label: Label | null): string {
  const circle = (r: number) => `M${120 - r} 120a${r} ${r} 0 1 0 ${r * 2} 0a${r} ${r} 0 1 0 ${-r * 2} 0z`;
  const legend = (Object.entries(TEMPLATE_AREAS.frame) as [string, AreaTone][]).map(([area, tone], i) => {
    const y = 93 + i * 18;
    return `<circle cx="50" cy="${y}" r="4.5" fill="${COLOR[tone]}" stroke="#14141c"/>${text(59, y, 8.5, label?.(area) ?? "", "start")}`;
  });
  return (
    zone("art", `<path fill-rule="evenodd" d="M0 0h240v240h-240z${circle(100)}"/>`) +
    zone("care", `<path fill-rule="evenodd" d="${circle(100)}${circle(86)}"/>`) +
    keepFree(`<circle cx="120" cy="120" r="86"/>`) +
    mark(`<circle cx="189" cy="189" r="44"/>`) +
    (label ? legend.join("") : "")
  );
}

// Rows are about 224×38 px in the member list. Taller ones (a role below
// the name) cut off the left, wider ones (phones) the top and bottom.
function nameplateAreas(label: Label | null): string {
  return (
    zone("care", `<rect width="330" height="100"/>`) +
    zone("art", `<rect x="330" width="270" height="100"/>`) +
    mark(`<path d="M0 14h600M0 86h600"/>`) +
    (label ? text(165, 50, 15, label("name")) + text(465, 50, 15, label("art")) + text(300, 93, 8.5, label("crop")) : "")
  );
}

// On the narrowest cards (about 300 px) the avatar is largest in relation
// to the banner; its centre lies on the banner's lower edge.
function bannerAreas(label: Label | null): string {
  return (
    zone("art", `<path d="M0 0h960v320h-659a128 128 0 0 0-256 0h-45z"/>`) +
    keepFree(`<path d="M45 320a128 128 0 0 1 256 0z"/>`) +
    mark(`<path d="M19 320a154 154 0 0 1 308 0"/>`) +
    (label ? text(600, 160, 30, label("art")) + text(173, 270, 18, label("avatar")) + text(340, 296, 16, label("frame"), "start") : "")
  );
}

const AREAS: Record<DecorationKind, (label: Label | null) => string> = {
  frame: frameAreas,
  nameplate: nameplateAreas,
  banner: bannerAreas,
};

export interface TemplateLabels {
  area: Label;
  /** Name of the layer with the areas (it has to be hidden before saving). */
  guides: string;
  /** Name of the empty layer to draw on. */
  art: string;
}

/**
 * The areas of a kind as an SVG file. With `labels` it is the template to
 * draw on: the areas are a locked layer above an empty one. Without, it is
 * the overlay for the preview.
 */
export function templateSvg(kind: DecorationKind, labels: TemplateLabels | null): string {
  const { width, height } = DECORATION_SIZE[kind];
  const size = templateSize(kind);
  const layer = (id: string, name: string, locked: boolean, content: string) =>
    `<g id="${id}" inkscape:groupmode="layer" inkscape:label="${escape(name)}"${locked ? ' sodipodi:insensitive="true"' : ""}>${content}</g>`;
  const areas = AREAS[kind](labels?.area ?? null);
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" xmlns:sodipodi="http://sodipodi.sourceforge.net/DTD/sodipodi-0.dtd" width="${size.width}" height="${size.height}" viewBox="0 0 ${width} ${height}">` +
    `<defs><pattern id="hatch" width="10" height="10" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><rect width="3" height="10" fill="${COLOR.free}" fill-opacity="0.35"/></pattern></defs>` +
    (labels ? layer("art", labels.art, false, "") + layer("guides", labels.guides, true, areas) : areas) +
    `</svg>`
  );
}

export const svgBlob = (svg: string) => new Blob([svg], { type: "image/svg+xml" });

/** The template as a PNG with a transparent background, for any program. */
export async function templatePng(kind: DecorationKind, labels: TemplateLabels): Promise<Blob> {
  const { width, height } = templateSize(kind);
  const url = URL.createObjectURL(svgBlob(templateSvg(kind, labels)));
  try {
    const image = new Image();
    image.src = url;
    await image.decode();
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("canvas unavailable");
    ctx.drawImage(image, 0, 0, width, height);
    const png = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/png"));
    if (!png) throw new Error("encoding failed");
    return png;
  } finally {
    URL.revokeObjectURL(url);
  }
}
