import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";

// Strict Content-Security-Policy for production builds. Not applied in dev,
// because the React refresh runtime needs an inline script there.
const CSP = [
  "default-src 'self'",
  "connect-src 'self' http: https: ws: wss:",
  "img-src 'self' data:",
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
    name: "opencom-csp",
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
  server: { port: 5173, strictPort: true },
});
