import "./legacyStorage";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import "./i18n";
import "@fontsource-variable/atkinson-hyperlegible-next";
import "./styles.css";
import { App } from "./App";
import { watchActivity } from "./store/presence";
import { startTheming } from "./store/theme";

startTheming();
watchActivity();

const root = document.getElementById("root");
if (!root) throw new Error("missing #root element");

createRoot(root).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
