import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";

import pkg from "./package.json" with { type: "json" };

// Strict Content-Security-Policy for production builds. Not applied in dev,
// because the React refresh runtime needs an inline script there.
const CSP = [
  "default-src 'self'",
  "connect-src 'self' http: https: ws: wss:",
  // Attachments, avatars and link previews are loaded with the access token
  // and shown as blob: URLs; media also streams from the (other) server.
  "img-src 'self' data: blob:",
  "media-src 'self' blob: mediastream: http: https:",
  "style-src 'self'",
  // WebAssembly (end-to-end encryption) needs 'wasm-unsafe-eval'; it does
  // not allow eval() of JavaScript.
  "script-src 'self' 'wasm-unsafe-eval'",
  "object-src 'none'",
  "base-uri 'none'",
  "form-action 'self'",
].join("; ");

function cspPlugin(): Plugin {
  return {
    name: "rookla-csp",
    apply: "build",
    transformIndexHtml: () => [
      {
        tag: "meta",
        attrs: { "http-equiv": "Content-Security-Policy", content: CSP },
        injectTo: "head-prepend",
      },
    ],
  };
}

export default defineConfig({
  plugins: [react(), cspPlugin()],
  // The app's version (scripts/version.mjs keeps package.json current).
  define: { __APP_VERSION__: JSON.stringify(pkg.version) },
  server: { port: 5173, strictPort: true },
});
