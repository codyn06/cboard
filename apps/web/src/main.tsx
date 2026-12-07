import { createRoot } from "react-dom/client";
import { AppShell } from "./shell/AppShell.js";
import { initTheme } from "./lib/theme.js";
import "./shell/tokens.css";

initTheme();

const root = document.getElementById("root");
if (!root) throw new Error("#root missing");
createRoot(root).render(<AppShell />);
