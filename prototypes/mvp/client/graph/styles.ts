export const CSS = `
.gp{--bg:#fff;--bg2:#f5f6f8;--fg:#1c2230;--mut:#5b6475;--bd:#d5d9e0;--acc:#2f5fd0;--ok:#1a7f37;--okbg:#e3f5e8;--warn:#8a5a00;--warnbg:#fdf0d2;--bad:#c62828;
 position:relative;display:flex;flex-direction:column;height:100%;min-height:0;min-width:0;width:100%;background:var(--bg);color:var(--fg);font:14px/1.45 system-ui,sans-serif;overflow:hidden;box-sizing:border-box}
@media (prefers-color-scheme:dark){.gp{--bg:#161a22;--bg2:#1f2530;--fg:#e6e9ef;--mut:#9aa4b5;--bd:#333b4a;--acc:#7da2ff;--ok:#6fd08c;--okbg:#17321f;--warn:#f0c060;--warnbg:#3a2d10;--bad:#ff7b7b}}
.gp *{box-sizing:border-box}
.gp button,.gp select,.gp input[type=search]{font:inherit;color:inherit;background:var(--bg2);border:1px solid var(--bd);border-radius:6px;padding:4px 8px;min-height:32px}
.gp button{cursor:pointer}.gp button:hover{border-color:var(--acc)}
.gp :focus-visible{outline:2px solid var(--acc);outline-offset:1px}
.gp-note{padding:6px 12px;font-size:12px;color:var(--mut);border-bottom:1px solid var(--bd);background:var(--bg2)}
.gp-bar{display:flex;flex-wrap:wrap;gap:8px;align-items:center;padding:8px 12px;border-bottom:1px solid var(--bd)}
.gp-bar input[type=search]{flex:1 1 140px;min-width:0}
.gp-body{position:relative;flex:1;min-height:0;display:flex}
.gp-side{width:250px;flex:none;overflow:auto;padding:10px 12px;border-right:1px solid var(--bd);background:var(--bg)}
.gp-side.overlay{position:absolute;z-index:5;left:0;top:0;bottom:0;width:min(300px,86%);box-shadow:4px 0 16px rgba(0,0,0,.25)}
.gp-side h4{margin:10px 0 4px;font-size:12px;text-transform:uppercase;letter-spacing:.04em;color:var(--mut)}
.gp-side label{display:flex;gap:6px;align-items:center;min-height:24px;cursor:pointer}
.gp-side .layer{font-weight:600}.gp-side .typ{margin-left:18px}
.gp-canvas{position:relative;flex:1;min-width:0;min-height:0}
.gp-cy{position:absolute;inset:0;touch-action:none;background:var(--bg)}
.gp-badge{position:absolute;left:8px;bottom:8px;z-index:2;background:var(--warnbg);color:var(--warn);padding:2px 8px;border-radius:6px;font-size:12px}
.gp-empty{position:absolute;inset:0;display:flex;align-items:center;justify-content:center;color:var(--mut);padding:24px;text-align:center;pointer-events:none}
.gp-drawer{position:absolute;z-index:4;right:0;top:0;bottom:0;width:min(340px,100%);overflow:auto;background:var(--bg);border-left:1px solid var(--bd);box-shadow:-4px 0 16px rgba(0,0,0,.2);padding:12px}
.gp-drawer.sheet{top:auto;left:0;width:100%;max-height:62%;border-left:0;border-top:1px solid var(--bd);border-radius:12px 12px 0 0}
.gp-drawer h3{margin:4px 0 6px;font-size:16px;overflow-wrap:anywhere}
.gp-drawer dl{display:grid;grid-template-columns:auto 1fr;gap:2px 10px;margin:8px 0}
.gp-drawer dt{color:var(--mut)}.gp-drawer dd{margin:0;overflow-wrap:anywhere}
.gp-drawer h5{margin:12px 0 4px;font-size:12px;text-transform:uppercase;letter-spacing:.04em;color:var(--mut)}
.gp-drawer ul{padding-left:18px;margin:4px 0}
.gp-drawer .x{float:right}
.gp-md p{margin:6px 0}.gp-md h1,.gp-md h2,.gp-md h3,.gp-md h4,.gp-md h5,.gp-md h6{font-size:14px;margin:8px 0 4px;text-transform:none;color:inherit;letter-spacing:0}
.gp-md code{background:var(--bg2);padding:0 4px;border-radius:3px}.gp-md a{color:var(--acc)}
.gp .gp-link{background:none;border:0;padding:0;min-height:0;color:var(--acc);text-align:left;text-decoration:underline;cursor:pointer}
.gp-chip{display:inline-block;padding:1px 8px;border-radius:10px;font-size:12px;font-weight:600;border:1px solid transparent}
.gp-chip.applied{background:var(--okbg);color:var(--ok)}.gp-chip.returned{background:var(--warnbg);color:var(--warn)}
.gp-chip.status{background:var(--bg2);border-color:var(--bd);color:var(--mut)}
.gp-legend{display:grid;gap:2px}.gp-legend span{display:flex;gap:6px;align-items:center;font-size:12px}
.gp-scroll{flex:1;min-height:0;overflow:auto;padding:12px;-webkit-overflow-scrolling:touch}
.gp-card{border:1px solid var(--bd);border-radius:8px;padding:10px 12px;margin-bottom:10px;background:var(--bg)}
.gp-card h3,.gp-card h4{margin:0 0 4px;font-size:15px;overflow-wrap:anywhere}
.gp-row{display:flex;flex-wrap:wrap;gap:6px 10px;align-items:center;color:var(--mut);font-size:12px}
.gp-msg{padding:24px;text-align:center;color:var(--mut)}
.gp-err{color:var(--bad)}
.gp-tabs{display:flex;gap:6px;flex-wrap:wrap}
.gp-tabs button[aria-pressed=true]{background:var(--acc);color:#fff;border-color:var(--acc)}
@media (max-width:700px){.gp-bar{padding:6px 8px}.gp-scroll{padding:8px}}
`;
