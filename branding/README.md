# Rookla logo

Three rooks peek out of their nests and share one speech bubble: a rookery,
many servers, one conversation.

| File | Use |
|------|-----|
| `rookla-icon.svg` | Main logo: the yellow tile. App icons, favicons, dark backgrounds. |
| `rookla-mark.svg` | The mark without a tile, for light backgrounds. |
| `android-foreground.svg`, `android-background.svg` | Layers of the Android adaptive icon. |
| `icon-manifest.json` | Input for `tauri icon`. |
| `social-preview.png` | GitHub social preview (1280×640), uploaded in the repository settings. |

Colours: ink `#1e1e2a`, rook yellow `#ffc53d`, nest cream `#fff4dc`.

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
