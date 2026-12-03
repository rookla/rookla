import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// The window's Content-Security-Policy is set by Tauri (tauri.conf.json).
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 5174, strictPort: true },
});
