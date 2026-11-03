import { createRoot } from "react-dom/client";
import { App } from "./ui/App.js";
import { GraphWorkspace } from "./graph/GraphWorkspace.js";
import "./styles.css";

const root = document.getElementById("root");
if (!root) throw new Error("#root missing");
createRoot(root).render(
  window.location.pathname.startsWith("/legacy") ? <App /> : <GraphWorkspace />,
);
