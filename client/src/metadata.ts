// Removes metadata (EXIF with GPS position and camera serials, XMP, IPTC,
// comments, text chunks) from images before they are encrypted, without
// re-encoding them. Mirrors crates/rookla-server/src/metadata.rs, which does
// the same for unencrypted uploads:
// - JPEG: keeps JFIF, ICC profile, Adobe, tables, frames and scans; drops
//   other APP segments, comments and data after the end of the image. The
//   EXIF orientation survives as a minimal EXIF block.
// - PNG: drops tEXt, zTXt, iTXt, eXIf and tIME chunks.
// - WebP: drops EXIF and XMP chunks and clears their header flags.
// - Anything else is returned unchanged.

const EXIF_HEADER = [0x45, 0x78, 0x69, 0x66, 0, 0]; // "Exif\0\0"
const PNG_SIGNATURE = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

class Malformed extends Error {}

function at(data: Uint8Array, i: number): number {
  const b = data[i];
  if (b === undefined) throw new Malformed();
  return b;
}

function startsWith(data: Uint8Array, prefix: ArrayLike<number>, offset = 0): boolean {
  if (data.length < offset + prefix.length) return false;
  for (let i = 0; i < prefix.length; i++) if (data[offset + i] !== prefix[i]) return false;
  return true;
}

const ascii = (s: string) => Array.from(s, (c) => c.charCodeAt(0));

class Out {
  private parts: Uint8Array[] = [];
  push(bytes: Uint8Array | number[]) {
    this.parts.push(bytes instanceof Uint8Array ? bytes : Uint8Array.from(bytes));
  }
  bytes(): Uint8Array {
    const total = this.parts.reduce((n, p) => n + p.length, 0);
    const out = new Uint8Array(total);
    let o = 0;
    for (const p of this.parts) {
      out.set(p, o);
      o += p.length;
    }
    return out;
  }
}

/** The EXIF orientation (2-8) of a TIFF block, or null. */
export function exifOrientation(tiff: Uint8Array): number | null {
  try {
    const order = String.fromCharCode(at(tiff, 0), at(tiff, 1));
    if (order !== "MM" && order !== "II") return null;
    const big = order === "MM";
    const u16 = (i: number) => (big ? (at(tiff, i) << 8) | at(tiff, i + 1) : at(tiff, i) | (at(tiff, i + 1) << 8));
    const u32 = (i: number) => (big ? u16(i) * 0x10000 + u16(i + 2) : u16(i) + u16(i + 2) * 0x10000);
    const ifd = u32(4);
    const count = Math.min(u16(ifd), 512);
    for (let n = 0; n < count; n++) {
      const entry = ifd + 2 + n * 12;
      if (u16(entry) === 0x0112 && u16(entry + 2) === 3) {
        const o = u16(entry + 8);
        return o >= 2 && o <= 8 ? o : null;
      }
    }
  } catch {
    // Unreadable EXIF: no orientation.
  }
  return null;
}

function orientationSegment(o: number): number[] {
  return [
    0xff, 0xe1, 0x00, 0x22, ...EXIF_HEADER,
    ...ascii("MM"), 0x00, 0x2a, 0x00, 0x00, 0x00, 0x08,
    0x00, 0x01, 0x01, 0x12, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00, o, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
  ];
}

function stripJpeg(data: Uint8Array): Uint8Array {
  const out = new Out();
  out.push([0xff, 0xd8]);
  let i = 2;
  for (;;) {
    if (at(data, i) !== 0xff) throw new Malformed();
    while (at(data, i + 1) === 0xff) i++;
    const marker = at(data, i + 1);
    if (marker === 0xd9) {
      out.push([0xff, 0xd9]);
      return out.bytes();
    }
    if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) {
      out.push([0xff, marker]);
      i += 2;
      continue;
    }
    const len = (at(data, i + 2) << 8) | at(data, i + 3);
    if (len < 2) throw new Malformed();
    const end = i + 2 + len;
    if (end > data.length) throw new Malformed();
    const segment = data.subarray(i, end);
    const payloadAt = 4;
    let keep: boolean;
    if (marker === 0xe0) keep = true;
    else if (marker === 0xe2) keep = startsWith(segment, ascii("ICC_PROFILE\0"), payloadAt);
    else if (marker === 0xee) keep = startsWith(segment, ascii("Adobe"), payloadAt);
    else if (marker === 0xe1) {
      if (startsWith(segment, EXIF_HEADER, payloadAt)) {
        const o = exifOrientation(segment.subarray(payloadAt + EXIF_HEADER.length));
        if (o !== null) out.push(orientationSegment(o));
      }
      keep = false;
    } else keep = !((marker >= 0xe3 && marker <= 0xed) || marker === 0xef || marker === 0xfe);
    if (keep) out.push(segment);
    i = end;
    if (marker === 0xda) {
      const start = i;
      for (;;) {
        if (at(data, i) === 0xff) {
          const next = at(data, i + 1);
          if (next !== 0x00 && !(next >= 0xd0 && next <= 0xd7) && next !== 0xff) break;
          i += next === 0xff ? 1 : 2;
        } else i++;
      }
      out.push(data.subarray(start, i));
    }
  }
}

const PNG_DROP = new Set(["tEXt", "zTXt", "iTXt", "eXIf", "tIME"]);

function stripPng(data: Uint8Array): Uint8Array {
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  const out = new Out();
  out.push(data.subarray(0, 8));
  let i = 8;
  for (;;) {
    if (i + 8 > data.length) throw new Malformed();
    const len = view.getUint32(i);
    const kind = String.fromCharCode(...data.subarray(i + 4, i + 8));
    const end = i + 12 + len;
    if (end > data.length) throw new Malformed();
    if (!PNG_DROP.has(kind)) out.push(data.subarray(i, end));
    if (kind === "IEND") return out.bytes();
    i = end;
  }
}

function stripWebp(data: Uint8Array): Uint8Array {
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  const riffEnd = Math.min(8 + view.getUint32(4, true), data.length);
  const chunks = new Out();
  let size = 0;
  let i = 12;
  while (i + 8 <= riffEnd) {
    const kind = String.fromCharCode(...data.subarray(i, i + 4));
    const len = view.getUint32(i + 4, true);
    const end = Math.min(i + 8 + len + (len & 1), riffEnd);
    if (kind !== "EXIF" && kind !== "XMP ") {
      const chunk = data.slice(i, end);
      if (kind === "VP8X" && chunk.length > 8) chunk[8] = at(chunk, 8) & ~0x0c;
      chunks.push(chunk);
      size += chunk.length;
    }
    i = end;
  }
  const header = new Uint8Array(12);
  header.set(ascii("RIFF"), 0);
  new DataView(header.buffer).setUint32(4, 4 + size, true);
  header.set(ascii("WEBP"), 8);
  const out = new Out();
  out.push(header);
  out.push(chunks.bytes());
  return out.bytes();
}

/** The image without metadata; other or unreadable files unchanged. */
export function stripMetadata(data: Uint8Array): Uint8Array {
  try {
    if (startsWith(data, [0xff, 0xd8])) return stripJpeg(data);
    if (startsWith(data, PNG_SIGNATURE)) return stripPng(data);
    if (startsWith(data, ascii("RIFF")) && startsWith(data, ascii("WEBP"), 8)) return stripWebp(data);
  } catch (e) {
    if (!(e instanceof Malformed)) throw e;
  }
  return data;
}

/** A file's bytes ready for encryption: images without metadata. */
export async function cleanFileBytes(file: Blob): Promise<ArrayBuffer> {
  const original = await file.arrayBuffer();
  const clean = stripMetadata(new Uint8Array(original));
  return clean.byteLength === original.byteLength ? original : (clean.slice().buffer as ArrayBuffer);
}
