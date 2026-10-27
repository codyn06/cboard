import { chromium } from '@playwright/test';
import { createServer } from 'vite';
import { writeFileSync } from 'node:fs';
const results=[];
for(const frozen of [false,true]) {
 const events=[];
 const server=await createServer({root:'prototypes/excalidraw',server:{port:5295,strictPort:true,...(frozen?{watch:null,hmr:false}:{})}});
 await server.listen();
 const browser=await chromium.launch();
 const page=await browser.newPage();
 page.on('framenavigated',f=>{if(f===page.mainFrame())events.push({kind:'navigation',url:f.url(),at:new Date().toISOString()});});
 page.on('console',m=>{if(m.text().includes('[vite]'))events.push({kind:'console',text:m.text(),at:new Date().toISOString()});});
 await page.goto('http://localhost:5295/?test=1');
 await page.waitForFunction(()=>window.__ink!==undefined);
 await page.evaluate(()=>window.__ink.ready());
 const evaluation=page.evaluate(()=>new Promise(resolve=>setTimeout(()=>resolve('completed'),1500))).then(value=>({value}),error=>({error:error.message}));
 await new Promise(resolve=>setTimeout(resolve,300));
 events.push({kind:'controlled-vite-full-reload-sent',at:new Date().toISOString()});
 server.ws.send({type:'full-reload'});
 const outcome=await evaluation;
 results.push({frozen,outcome,events});
 await page.close();
 await browser.close();
 await server.close();
}
writeFileSync('docs/decisions/evidence/d5-dense-diagnosis-2026-10-27-run01/hmr-experiment.json',JSON.stringify({recorded_at:new Date().toISOString(),results},null,2));
process.exit(0);
