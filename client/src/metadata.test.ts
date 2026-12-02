import { describe, expect, it } from "vitest";

import { exifOrientation, stripMetadata } from "./metadata";

const ascii = (s: string) => Array.from(s, (c) => c.charCodeAt(0));
const bytes = (...parts: number[][]) => Uint8Array.from(parts.flat());

function segment(marker: number, payload: number[]): number[] {
  const len = payload.length + 2;
  return [0xff, marker, len >> 8, len & 0xff, ...payload];
}

/** Little-endian EXIF with a GPS marker and the given orientation. */
function exif(orientation: number): number[] {
  return [
    ...ascii("Exif\0\0II"), 0x2a, 0, 8, 0, 0, 0,
    1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, orientation, 0, 0, 0, 0, 0, 0, 0,
    ...ascii("GPS 52.5N 13.4E"),
  ];
}

const scan = [0x12, 0xff, 0x00, 0x34, 0xff, 0xd0, 0x56];

function jpeg(app1: number[]): Uint8Array {
  return bytes(
    [0xff, 0xd8],
    segment(0xe0, ascii("JFIF\0\x01\x01\0\0\x01\0\x01\0\0")),
    segment(0xe1, app1),
    segment(0xe2, ascii("ICC_PROFILE\0\x01\x01data")),
    segment(0xe2, ascii("MPF\0secondary")),
    segment(0xed, ascii("Photoshop 3.0\0IPTC")),
    segment(0xfe, ascii("a comment")),
    segment(0xdb, new Array(65).fill(0)),
    segment(0xda, [1, 1, 0, 0, 63, 0]),
    scan,
    [0xff, 0xd9],
    ascii("trailing depth map"),
  );
}

const text = (b: Uint8Array) => String.fromCharCode(...b);

describe("stripMetadata", () => {
  it("cleans JPEGs and keeps the orientation", () => {
    const out = stripMetadata(jpeg(exif(6)));
    for (const gone of ["GPS", "MPF", "Photoshop", "a comment", "trailing"]) expect(text(out)).not.toContain(gone);
    expect(text(out)).toContain("JFIF");
    expect(text(out)).toContain("ICC_PROFILE");
    expect(text(out)).toContain(text(Uint8Array.from(scan)));
    expect(Array.from(out.slice(-2))).toEqual([0xff, 0xd9]);
    const app1 = text(out).indexOf("Exif");
    expect(exifOrientation(out.subarray(app1 + 6))).toBe(6);
    expect(stripMetadata(out)).toEqual(out);
  });

  it("drops EXIF without orientation and XMP", () => {
    expect(text(stripMetadata(jpeg(exif(1))))).not.toContain("Exif");
    expect(text(stripMetadata(jpeg(ascii("http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>"))))).not.toContain("xmpmeta");
  });

  it("cleans PNG text chunks", () => {
    const chunk = (kind: string, data: number[]) => {
      const n = data.length;
      return [n >>> 24, (n >> 16) & 0xff, (n >> 8) & 0xff, n & 0xff, ...ascii(kind), ...data, 0, 0, 0, 0];
    };
    const png = bytes(
      [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a],
      chunk("IHDR", new Array(13).fill(0)),
      chunk("tEXt", ascii("Author\0me")),
      chunk("eXIf", ascii("MM\0*")),
      chunk("IDAT", ascii("pixels")),
      chunk("IEND", []),
      ascii("junk"),
    );
    const out = text(stripMetadata(png));
    expect(out).not.toContain("Author");
    expect(out).not.toContain("eXIf");
    expect(out).toContain("pixels");
    expect(out.endsWith("IEND\0\0\0\0")).toBe(true);
  });

  it("cleans WebP chunks", () => {
    const body = [
      ...ascii("WEBP"),
      ...ascii("VP8X"), 10, 0, 0, 0, 0x0c, 0, 0, 0, 1, 0, 0, 1, 0, 0,
      ...ascii("VP8L"), 3, 0, 0, 0, ...ascii("abc"), 0,
      ...ascii("EXIF"), 5, 0, 0, 0, ...ascii("GPS!!"), 0,
      ...ascii("XMP "), 2, 0, 0, 0, ...ascii("<>"),
    ];
    const n = body.length;
    const out = stripMetadata(bytes(ascii("RIFF"), [n & 0xff, n >> 8, 0, 0], body));
    expect(text(out)).not.toContain("GPS");
    expect(text(out)).toContain("abc");
    expect(out[20]).toBe(0);
    expect(new DataView(out.buffer).getUint32(4, true)).toBe(out.length - 8);
  });

  it("leaves other and broken files alone", () => {
    const gif = Uint8Array.from(ascii("GIF89a..."));
    expect(stripMetadata(gif)).toBe(gif);
    const broken = Uint8Array.from([0xff, 0xd8, 0xff, 0xe1, 0x00]);
    expect(stripMetadata(broken)).toBe(broken);
  });
});
