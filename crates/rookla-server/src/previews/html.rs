//! Minimal extraction of page metadata (OpenGraph, Twitter cards, `<title>`,
//! meta description) from the start of an HTML document. Deliberately not a
//! full HTML parser: it scans `<meta>` and `<title>` tags in the head and
//! never executes or follows anything.

/// Metadata found in a page; all fields are plain text.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PageMeta {
    pub title: Option<String>,
    pub description: Option<String>,
    pub site_name: Option<String>,
    /// As written in the page (may be relative).
    pub image: Option<String>,
}

const TITLE_MAX: usize = 300;
const DESCRIPTION_MAX: usize = 500;
const SITE_NAME_MAX: usize = 100;

/// Decodes the common HTML character references.
pub fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // By bytes: the text may not be cut inside a character.
        let Some(end) = rest.bytes().take(12).position(|b| b == b';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Collapses whitespace, drops control characters (incl. bidi overrides)
/// and shortens to `max` characters.
pub fn clean_text(s: &str, max: usize) -> Option<String> {
    let mut out = String::new();
    let mut space = false;
    for c in decode_entities(s).chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if c.is_control() || is_bidi_control(c) {
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
    }
    if out.is_empty() {
        return None;
    }
    if out.chars().count() > max {
        out = out.chars().take(max - 1).collect::<String>();
        out.push('…');
    }
    Some(out)
}

pub fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Attributes of a tag, from just after the tag name to `>`.
fn attributes(tag: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = tag.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if start == i {
            i += 1;
            continue;
        }
        let name = tag[start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let value = if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let vstart = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let v = &tag[vstart..i];
                i += 1;
                v
            } else {
                let vstart = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                &tag[vstart..i]
            };
            out.push((name, value.to_owned()));
        } else {
            out.push((name, String::new()));
        }
    }
    out
}

/// Finds `needle` (ASCII, lowercase) case-insensitively from `from`.
fn find_ci(haystack: &str, needle: &str, from: usize) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if from >= h.len() || n.len() > h.len() {
        return None;
    }
    (from..=h.len() - n.len()).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// Extracts metadata from (the head of) an HTML document.
pub fn extract(html: &str) -> PageMeta {
    // Everything we need is in the head; stop at the body.
    let end = find_ci(html, "<body", 0).unwrap_or(html.len());
    let head = &html[..end];

    let mut og = PageMeta::default();
    let mut twitter = PageMeta::default();
    let mut plain = PageMeta::default();

    let mut pos = 0;
    while let Some(start) = find_ci(head, "<meta", pos) {
        let Some(close) = head[start..].find('>') else {
            break;
        };
        let tag = &head[start + 5..start + close];
        pos = start + close + 1;
        let attrs = attributes(tag);
        let get = |name: &str| {
            attrs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        };
        let Some(content) = get("content") else {
            continue;
        };
        let key = get("property")
            .or_else(|| get("name"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        let slot = match key.as_str() {
            "og:title" => &mut og.title,
            "og:description" => &mut og.description,
            "og:site_name" => &mut og.site_name,
            "og:image" | "og:image:url" | "og:image:secure_url" => &mut og.image,
            "twitter:title" => &mut twitter.title,
            "twitter:description" => &mut twitter.description,
            "twitter:image" | "twitter:image:src" => &mut twitter.image,
            "description" => &mut plain.description,
            _ => continue,
        };
        if slot.is_none() && !content.trim().is_empty() {
            *slot = Some(content.to_owned());
        }
    }
    if let Some(start) = find_ci(head, "<title", 0) {
        if let Some(open_end) = head[start..].find('>') {
            let body = start + open_end + 1;
            let close = find_ci(head, "</title", body).unwrap_or(head.len());
            plain.title = Some(head[body..close].to_owned());
        }
    }

    PageMeta {
        title: og
            .title
            .or(twitter.title)
            .or(plain.title)
            .and_then(|t| clean_text(&t, TITLE_MAX)),
        description: og
            .description
            .or(twitter.description)
            .or(plain.description)
            .and_then(|d| clean_text(&d, DESCRIPTION_MAX)),
        site_name: og.site_name.and_then(|s| clean_text(&s, SITE_NAME_MAX)),
        image: og
            .image
            .or(twitter.image)
            .map(|i| decode_entities(i.trim())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_opengraph() {
        let html = r#"<!doctype html><html><head>
            <title>Plain &amp; simple</title>
            <meta name="description" content="plain description">
            <META property="og:title" content="OG &quot;title&quot;" />
            <meta content='OG description' property='og:description'>
            <meta property="og:site_name" content="Example">
            <meta property="og:image" content="/img/a.png?x=1&amp;y=2">
            </head><body><meta property="og:title" content="ignored"></body></html>"#;
        let meta = extract(html);
        assert_eq!(meta.title.as_deref(), Some("OG \"title\""));
        assert_eq!(meta.description.as_deref(), Some("OG description"));
        assert_eq!(meta.site_name.as_deref(), Some("Example"));
        assert_eq!(meta.image.as_deref(), Some("/img/a.png?x=1&y=2"));
    }

    #[test]
    fn falls_back_to_title_and_description() {
        let html =
            "<head><title>\n  Hello\n  world </title><meta name=description content=short></head>";
        let meta = extract(html);
        assert_eq!(meta.title.as_deref(), Some("Hello world"));
        assert_eq!(meta.description.as_deref(), Some("short"));
        assert_eq!(meta.image, None);
        assert_eq!(extract("no html at all"), PageMeta::default());
    }

    #[test]
    fn cleans_text() {
        assert_eq!(
            clean_text("a\u{202E}b\u{0007}c", 10).as_deref(),
            Some("abc")
        );
        assert_eq!(clean_text("&#65;&#x42;&lt;", 10).as_deref(), Some("AB<"));
        assert_eq!(
            clean_text("Q&amp;abcdefé &abcdefghijé", 40).as_deref(),
            Some("Q&abcdefé &abcdefghijé")
        );
        assert_eq!(clean_text("abcdef", 4).as_deref(), Some("abc…"));
        assert_eq!(clean_text("  \n ", 4), None);
        assert_eq!(decode_entities("&unknown; & &amp"), "&unknown; & &amp");
    }
}
