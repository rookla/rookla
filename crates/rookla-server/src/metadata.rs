//! Removes metadata (EXIF with GPS position and camera serials, XMP, IPTC,
//! comments, text chunks) from uploaded images without re-encoding them.
//!
//! - JPEG: keeps only the segments needed to show the image (JFIF, ICC
//!   colour profile, Adobe colour transform, tables, frames, scans) and
//!   drops everything after the end of the image (e.g. embedded depth
//!   maps). The EXIF orientation survives as a minimal EXIF block, so
//!   photos are not shown rotated.
//! - PNG: drops `tEXt`, `zTXt`, `iTXt`, `eXIf` and `tIME` chunks.
//! - WebP: drops `EXIF` and `XMP ` chunks and clears their header flags.
//! - GIF is kept as it is (no camera metadata).
//!
//! The client does the same for encrypted uploads (`client/src/metadata.ts`).

/// The image without metadata, or `None` if there was nothing to remove or
/// the file is not a JPEG/PNG/WebP that can be parsed safely.
pub fn strip(data: &[u8]) -> Option<Vec<u8>> {
    let out = if data.starts_with(&[0xFF, 0xD8]) {
        strip_jpeg(data)?
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        strip_png(data)?
    } else if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        strip_webp(data)?
    } else {
        return None;
    };
    (out != data).then_some(out)
}

const EXIF_HEADER: &[u8] = b"Exif\0\0";

fn strip_jpeg(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..2]);
    let mut i = 2;
    loop {
        // Markers may be preceded by fill bytes.
        if *data.get(i)? != 0xFF {
            return None;
        }
        while *data.get(i + 1)? == 0xFF {
            i += 1;
        }
        let marker = *data.get(i + 1)?;
        match marker {
            0xD9 => {
                out.extend_from_slice(&[0xFF, 0xD9]);
                return Some(out);
            }
            0x01 | 0xD0..=0xD7 => {
                out.extend_from_slice(&[0xFF, marker]);
                i += 2;
                continue;
            }
            _ => {}
        }
        let len = u16::from_be_bytes([*data.get(i + 2)?, *data.get(i + 3)?]) as usize;
        if len < 2 {
            return None;
        }
        let end = i + 2 + len;
        let segment = data.get(i..end)?;
        let payload = &segment[4..];
        let keep = match marker {
            // JFIF / JFXX
            0xE0 => true,
            // ICC colour profile (not MPF, which points at extra images)
            0xE2 => payload.starts_with(b"ICC_PROFILE\0"),
            // Adobe colour transform, needed to decode some CMYK files
            0xEE => payload.starts_with(b"Adobe"),
            0xE1 => {
                if payload.starts_with(EXIF_HEADER) {
                    if let Some(o) = exif_orientation(&payload[EXIF_HEADER.len()..]) {
                        out.extend_from_slice(&orientation_segment(o));
                    }
                }
                false
            }
            // Other application segments and comments
            0xE3..=0xED | 0xEF | 0xFE => false,
            _ => true,
        };
        if keep {
            out.extend_from_slice(segment);
        }
        i = end;
        if marker == 0xDA {
            // Entropy-coded data up to the next real marker.
            let start = i;
            loop {
                let b = *data.get(i)?;
                if b == 0xFF {
                    let next = *data.get(i + 1)?;
                    if next != 0x00 && !(0xD0..=0xD7).contains(&next) && next != 0xFF {
                        break;
                    }
                    i += if next == 0xFF { 1 } else { 2 };
                } else {
                    i += 1;
                }
            }
            out.extend_from_slice(&data[start..i]);
        }
    }
}

/// The orientation tag (1-8) of an EXIF TIFF block, if set and not 1.
fn exif_orientation(tiff: &[u8]) -> Option<u8> {
    let big = match tiff.get(0..2)? {
        b"MM" => true,
        b"II" => false,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let b = [*tiff.get(at)?, *tiff.get(at + 1)?];
        Some(if big {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let b = [
            *tiff.get(at)?,
            *tiff.get(at + 1)?,
            *tiff.get(at + 2)?,
            *tiff.get(at + 3)?,
        ];
        Some(if big {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    };
    let ifd = u32_at(4)? as usize;
    let count = u16_at(ifd)? as usize;
    for n in 0..count.min(512) {
        let entry = ifd + 2 + n * 12;
        // Orientation, type SHORT
        if u16_at(entry)? == 0x0112 && u16_at(entry + 2)? == 3 {
            let o = u16_at(entry + 8)?;
            return (2..=8).contains(&o).then_some(o as u8);
        }
    }
    None
}

/// An APP1 segment with an EXIF block that holds only the orientation.
fn orientation_segment(o: u8) -> Vec<u8> {
    let mut s = vec![0xFF, 0xE1, 0x00, 0x22];
    s.extend_from_slice(EXIF_HEADER);
    // Big-endian TIFF header, IFD0 at offset 8
    s.extend_from_slice(b"MM\x00\x2a\x00\x00\x00\x08");
    // One entry: tag 0x0112, SHORT, count 1, value o
    s.extend_from_slice(&[0x00, 0x01, 0x01, 0x12, 0x00, 0x03]);
    s.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x00, o, 0x00, 0x00]);
    // No next IFD
    s.extend_from_slice(&[0x00; 4]);
    s
}

fn strip_png(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..8]);
    let mut i = 8;
    loop {
        let len = u32::from_be_bytes(data.get(i..i + 4)?.try_into().ok()?) as usize;
        let kind = data.get(i + 4..i + 8)?;
        let end = i.checked_add(12)?.checked_add(len)?;
        let chunk = data.get(i..end)?;
        if !matches!(kind, b"tEXt" | b"zTXt" | b"iTXt" | b"eXIf" | b"tIME") {
            out.extend_from_slice(chunk);
        }
        if kind == b"IEND" {
            return Some(out);
        }
        i = end;
    }
}

fn strip_webp(data: &[u8]) -> Option<Vec<u8>> {
    let riff_end =
        8usize.checked_add(u32::from_le_bytes(data.get(4..8)?.try_into().ok()?) as usize)?;
    let body = data.get(12..riff_end.min(data.len()))?;
    let mut chunks = Vec::with_capacity(body.len());
    let mut i = 0;
    while i + 8 <= body.len() {
        let kind = &body[i..i + 4];
        let len = u32::from_le_bytes(body[i + 4..i + 8].try_into().ok()?) as usize;
        let end = (i + 8).checked_add(len + (len & 1))?;
        let chunk = body.get(i..end.min(body.len()))?;
        if kind != b"EXIF" && kind != b"XMP " {
            let start = chunks.len();
            chunks.extend_from_slice(chunk);
            if kind == b"VP8X" && chunk.len() > 8 {
                // Clear the EXIF (0x08) and XMP (0x04) flags.
                chunks[start + 8] &= !0x0C;
            }
        }
        i = end;
    }
    let mut out = Vec::with_capacity(12 + chunks.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&u32::try_from(4 + chunks.len()).ok()?.to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&chunks);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut s = vec![0xFF, marker];
        s.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        s.extend_from_slice(payload);
        s
    }

    /// Little-endian EXIF with a GPS-ish tag and orientation 6.
    fn exif(orientation: u16) -> Vec<u8> {
        let mut p = EXIF_HEADER.to_vec();
        p.extend_from_slice(b"II\x2a\x00\x08\x00\x00\x00");
        p.extend_from_slice(&2u16.to_le_bytes());
        // GPS IFD pointer (0x8825), LONG
        p.extend_from_slice(&[0x25, 0x88, 0x04, 0x00, 1, 0, 0, 0, 0x26, 0, 0, 0]);
        p.extend_from_slice(&[0x12, 0x01, 0x03, 0x00, 1, 0, 0, 0]);
        p.extend_from_slice(&orientation.to_le_bytes());
        p.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        p.extend_from_slice(b"GPS 52.5N 13.4E");
        p
    }

    fn jpeg(app1: &[u8]) -> Vec<u8> {
        let mut j = vec![0xFF, 0xD8];
        j.extend(segment(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0"));
        j.extend(segment(0xE1, app1));
        j.extend(segment(0xE2, b"ICC_PROFILE\0\x01\x01data"));
        j.extend(segment(0xE2, b"MPF\0secondary"));
        j.extend(segment(0xED, b"Photoshop 3.0\0IPTC"));
        j.extend(segment(0xFE, b"a comment"));
        j.extend(segment(0xDB, &[0; 65]));
        j.extend(segment(0xDA, &[1, 1, 0, 0, 63, 0]));
        // Entropy data with a stuffed byte and a restart marker
        j.extend_from_slice(&[0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD0, 0x56]);
        j.extend_from_slice(&[0xFF, 0xD9]);
        j.extend_from_slice(b"trailing depth map");
        j
    }

    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn strips_jpeg_and_keeps_orientation() {
        let out = strip(&jpeg(&exif(6))).unwrap();
        for gone in [&b"GPS"[..], b"MPF", b"Photoshop", b"a comment", b"trailing"] {
            assert!(!contains(&out, gone), "{}", String::from_utf8_lossy(gone));
        }
        for kept in [
            &b"JFIF"[..],
            b"ICC_PROFILE",
            &[0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD0, 0x56],
        ] {
            assert!(contains(&out, kept));
        }
        assert!(out.ends_with(&[0xFF, 0xD9]));
        let app1 = out.windows(2).position(|w| w == [0xFF, 0xE1]).unwrap();
        assert_eq!(exif_orientation(&out[app1 + 10..]), Some(6));
        // Already clean: nothing to do.
        assert_eq!(strip(&out), None);
    }

    #[test]
    fn drops_exif_without_orientation() {
        let out = strip(&jpeg(&exif(1))).unwrap();
        assert!(!contains(&out, b"Exif"));
        // XMP goes as well.
        let out = strip(&jpeg(b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>")).unwrap();
        assert!(!contains(&out, b"xmpmeta"));
    }

    #[test]
    fn decodes_real_jpeg_after_stripping() {
        let img =
            image::RgbImage::from_fn(16, 8, |x, y| image::Rgb([x as u8 * 10, y as u8 * 20, 7]));
        let mut plain = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut plain),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
        // Insert an EXIF segment after SOI.
        let mut with_exif = plain[..2].to_vec();
        with_exif.extend(segment(0xE1, &exif(6)));
        with_exif.extend_from_slice(&plain[2..]);
        let out = strip(&with_exif).unwrap();
        assert!(!contains(&out, b"GPS"));
        let decoded = image::load_from_memory(&out).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (16, 8));
    }

    fn png_chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
        let mut c = (data.len() as u32).to_be_bytes().to_vec();
        c.extend_from_slice(kind);
        c.extend_from_slice(data);
        c.extend_from_slice(&[0; 4]);
        c
    }

    #[test]
    fn strips_png_text_chunks() {
        let mut p = b"\x89PNG\r\n\x1a\n".to_vec();
        p.extend(png_chunk(b"IHDR", &[0; 13]));
        p.extend(png_chunk(b"tEXt", b"Author\0me"));
        p.extend(png_chunk(b"iTXt", b"XML:com.adobe.xmp\0\0\0\0\0<xmp/>"));
        p.extend(png_chunk(b"eXIf", b"MM\0*"));
        p.extend(png_chunk(b"IDAT", b"pixels"));
        p.extend(png_chunk(b"IEND", b""));
        p.extend_from_slice(b"junk");
        let out = strip(&p).unwrap();
        assert!(!contains(&out, b"Author") && !contains(&out, b"xmp") && !contains(&out, b"eXIf"));
        assert!(contains(&out, b"pixels"));
        assert!(out.ends_with(&png_chunk(b"IEND", b"")));
    }

    #[test]
    fn strips_webp_chunks() {
        let mut body = b"WEBP".to_vec();
        let mut vp8x = b"VP8X".to_vec();
        vp8x.extend_from_slice(&10u32.to_le_bytes());
        vp8x.extend_from_slice(&[0x0C, 0, 0, 0, 1, 0, 0, 1, 0, 0]);
        body.extend(vp8x);
        body.extend_from_slice(b"VP8L\x03\x00\x00\x00abc\x00");
        body.extend_from_slice(b"EXIF\x05\x00\x00\x00GPS!!\x00");
        body.extend_from_slice(b"XMP \x02\x00\x00\x00<>");
        let mut w = b"RIFF".to_vec();
        w.extend_from_slice(&(body.len() as u32).to_le_bytes());
        w.extend(body);
        let out = strip(&w).unwrap();
        assert!(!contains(&out, b"GPS") && !contains(&out, b"XMP "));
        assert_eq!(out[20], 0, "flags cleared");
        assert_eq!(
            u32::from_le_bytes(out[4..8].try_into().unwrap()) as usize,
            out.len() - 8
        );
        assert!(contains(&out, b"abc"));
    }

    #[test]
    fn ignores_other_and_broken_files() {
        assert_eq!(strip(b"GIF89a..."), None);
        assert_eq!(strip(&[0xFF, 0xD8, 0xFF, 0xE1, 0x00]), None);
        assert_eq!(strip(b"\x89PNG\r\n\x1a\n\0\0\0\x05IHDR"), None);
    }
}
