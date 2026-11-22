// Applies the saved colour theme before first paint (no flash). A separate file because the hosted
// Content-Security-Policy forbids inline scripts. Keep the rule in step with src/lib/theme.ts.
/* global window, document, localStorage */
(function () {
  var stored = null;
  try {
    stored = localStorage.getItem("cboard.theme");
  } catch {
    /* storage blocked: follow the system */
  }
  var dark =
    stored === "dark" ||
    (stored !== "light" && window.matchMedia("(prefers-color-scheme: dark)").matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
  document.documentElement.style.colorScheme = dark ? "dark" : "light";
})();
