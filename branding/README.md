# Rookla brand guide

Three rooks peek out of their nests and share one speech bubble: a rookery,
many servers, one conversation.

## Files

| File | Use |
|------|-----|
| `rookla-icon.svg` | Main logo: the yellow tile. App icons, favicons, avatars, dark backgrounds. |
| `rookla-mark.svg` | The mark without a tile, for light backgrounds only. |
| `android-foreground.svg`, `android-background.svg` | Layers of the Android adaptive icon. |
| `icon-manifest.json` | Input for `tauri icon`. |
| `social-preview.png` | GitHub social preview (1280×640), uploaded in the repository settings. |

## Logo

- **The tile is the default.** It works on any background, light or dark,
  and stays recognizable down to 16 px (favicon, tray).
- **The mark without a tile** is for light backgrounds (white, cream) where
  the tile would feel heavy, e.g. a document header. Don't use it on dark
  backgrounds: the ink bubble and heads disappear. Use it from 32 px up.
- **Clear space:** keep at least 1/8 of the logo's width free around it.
- **Next to the name:** tile, then "Rookla" in the brand font, weight 700–800,
  ink (or light text on dark backgrounds). The tile is about as tall as the
  cap height plus descender, roughly 1.6× the font size.
- **Don't** recolour, stretch, rotate, outline or add effects (a soft drop
  shadow on light backgrounds, as on the website, is the one exception),
  and don't rearrange the birds or the bubble.

## Colours

### Core

| Name | Hex | Use |
|------|-----|-----|
| Ink | `#1e1e2a` | Rooks, bubble, text on light backgrounds, text on yellow |
| Rook yellow | `#ffc53d` | Tile, primary buttons, highlights, accents |
| Nest cream | `#fff4dc` | Nests, eyes and beaks; soft fills (e.g. code backgrounds) |

### Website palette

| Role | Light | Dark |
|------|-------|------|
| Background | `#faf6ec` | `#16161f` |
| Surface (cards) | `#ffffff` | `#1f1f2b` |
| Text | `#1e1e2a` | `#f4f1e8` |
| Muted text | `#5d5a66` | `#aaa6b3` |
| Border | `#ebe4d3` | `#2e2e3c` |
| Link | `#1e1e2a`, yellow underline | `#ffd772`, underline yellow at 45 % |
| Highlight marker | `#ffc53d` | yellow at 38 % |
| Code background | `#fff4dc` | `#2a2a38` |
| Primary button | yellow, ink text | yellow, ink text |

The source of truth is `website/style.css`.

### Contrast

| Pair | Ratio | |
|------|-------|-|
| Ink on yellow | 10.4 : 1 | text OK |
| Ink on light background | 15.3 : 1 | text OK |
| Muted on light background | 6.2 : 1 | text OK |
| Text on dark background | 15.9 : 1 | text OK |
| Muted on dark background | 7.5 : 1 | text OK |
| Yellow on dark background | 11.4 : 1 | text OK |
| **Yellow on white** | **1.6 : 1** | **never for text or thin lines**, only for large fills with ink on top |

## Typography

[Atkinson Hyperlegible Next](https://github.com/googlefonts/atkinson-hyperlegible-next)
(SIL Open Font License 1.1), the same font as in the apps. The website
self-hosts it from `website/fonts/`; the client bundles it through
`@fontsource-variable/atkinson-hyperlegible-next`. Don't load it from Google
Fonts.

- Headings: weight 800, letter spacing −0.01 to −0.02 em.
- Body: weight 400, line height 1.55.
- Buttons and labels: weight 700.

## Shapes

Rounded, like the speech bubble: pill-shaped buttons, cards with a 20 px
radius, the tile with a corner radius of 22 % of its size. Small markers can
repeat the bubble's three dots (as on the website's cards).

## Regenerating the app icons

```sh
cd client && npx tauri icon ../branding/icon-manifest.json
rm -rf src-tauri/icons/ios                       # no iOS app
cp ../branding/rookla-icon.svg src-tauri/icons/icon.svg
cp ../branding/rookla-icon.svg public/favicon.svg

cd ../server-app && npx tauri icon ../branding/icon-manifest.json
rm -rf src-tauri/icons/ios src-tauri/icons/android
cp ../branding/rookla-icon.svg src-tauri/icons/icon.svg
cp ../branding/rookla-icon.svg public/icon.svg

cd ../website && cp ../branding/rookla-icon.svg logo.svg && cp ../branding/rookla-icon.svg favicon.svg
```

`website/favicon.png` is `client/src-tauri/icons/icon.png` scaled to 64×64.

## Apps

The web client, desktop and Android apps (`client/src/styles.css`, defaults
in `client/src/store/theme.ts`) and the server app (`server-app/src/styles.css`)
use the same palette:

| Variable | Light | Dark | Use |
|----------|-------|------|-----|
| `--accent` | `#ffc53d` | `#ffc53d` | Fills: buttons, selected community, own mentions |
| `--accent-text` | `#1e1e2a` | `#1e1e2a` | Text on accent fills |
| `--accent-fg` | `#7a4f00` | `#ffc53d` | Accent as text or line: links, mentions, focus rings, selection bars |
| `--bg` / `--surface` / `--surface-2` / `--rail` | `#fbf8f1` / `#f5f1e7` / `#ece6d9` / `#e4ddcd` | `#1e1e28` / `#191922` / `#262632` / `#121218` | Backgrounds |
| `--text` / `--muted` | `#1e1e2a` / `#5d5a66` | `#f0ede5` / `#a6a2ae` | Text |
| `--warn` | `#b35300` | `#ff9f43` | Warnings: orange, so they stay apart from the yellow accent |

Never use `--accent` for text or thin lines in light themes; that is what
`--accent-fg` is for. Colour themes that set an accent but no `accent-fg`
use their accent for both.
