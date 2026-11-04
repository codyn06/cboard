import { lazy, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./ui/App.js";
import { GraphWorkspace } from "./graph/GraphWorkspace.js";
import { parseBoardRoute } from "./boards/route.js";
import "./styles.css";

// Board routes load Excalidraw; the graph and legacy pages never do.
const BoardsPage = lazy(() =>
  import("./boards/BoardsPage.js").then((m) => ({ default: m.BoardsPage })),
);

const root = document.getElementById("root");
if (!root) throw new Error("#root missing");
const boardRoute = parseBoardRoute(window.location.pathname);
createRoot(root).render(
  boardRoute ? (
    <Suspense fallback={null}>
      <BoardsPage initial={boardRoute} />
    </Suspense>
  ) : window.location.pathname.startsWith("/legacy") ? (
    <App />
  ) : (
    <GraphWorkspace />
  ),
);
