// F276 bed: rewrites the site build's wasm-bindgen glue (`index.js`, wasm-bindgen 0.2.130, worker 0.8.7) in place.
// Always: logs each export that leaves the instance terminated (`s`) and each new instance (`G`), with its caller.
// INJECT=1: the `setTimeout` import throws once when the site script's `/f276throw?n=1` armed it, as any import
// without `catch` that throws inside wasm would (`worker::Delay::poll` unwraps it: a panic, then `unreachable`).
// FIX=1: `o()`, which every export runs first, refuses the call that found the instance terminated or a reinit
// scheduled once it has made the new instance, instead of running that call's old pointers against it; and every new instance bumps the shim's `instanceId`, so
// its proxy builds each Durable Object's Rust object again (before, only the shim's own reinit, `_e`, bumped it, and a
// reinit through `o()` left the object stale).
//   node tests/f276bed/glue.mjs <build dir>
import { readFileSync, writeFileSync, existsSync, copyFileSync } from "node:fs";

const dir = process.argv[2];
const orig = `${dir}/index.orig.js`;
if (!existsSync(orig)) copyFileSync(`${dir}/index.js`, orig);
let s = readFileSync(orig, "utf8");
const rep = (a, b) => {
  if (!s.includes(a)) throw new Error(`glue changed: ${a.slice(0, 60)}`);
  s = s.replace(a, b);
};
// The minifier's names change with the build, so `s` and `o` are found by their bodies.
const sRe = /function s\(r\)\{throw r instanceof WebAssembly\.Exception&&r\.is\((\w+)\)/;
if (!sRe.test(s)) throw new Error("glue changed: s");
// Each terminating error (not wasm-bindgen's own rethrow tag) with its stack, the Wasm memory size, and the object
// entries still in flight with their age (the proxy wrapper below keeps them in `__f276_in`).
s = s.replace(sRe, (m, tag) => m.replace("{throw", `{if(!(r instanceof WebAssembly.Exception&&r.is(${tag}))){let n=Date.now();console.log("F276 terminated by",String(r&&r.stack||r).split("\\n").slice(0,8).join(" | "),"| memMB",i&&i.memory?(i.memory.buffer.byteLength/1048576).toFixed(1):"?","| in flight",JSON.stringify([...(globalThis.__f276_in||new Map()).values()].map(([k,t])=>k+" "+(n-t)+"ms")))}throw`));
{
  // The shim's proxy wraps each object method (`fetch`, `alarm`) as a plain function returning the export's promise.
  const ap = "new Proxy(d,{apply(l,p,y){re();try{return l.apply(p,y)}catch(C){throw ie(C),C}}})";
  rep(ap, "new Proxy(d,{apply(l,p,y){re();let F=globalThis.__f276_in??=new Map(),id=Symbol(),D=()=>F.delete(id);F.set(id,[String(a)+(y&&y[0]&&y[0].url?\" \"+new URL(y[0].url).pathname:\"\"),Date.now()]);try{let R=l.apply(p,y);R&&R.then?R.then(D,D):D();return R}catch(C){throw D(),ie(C),C}}})");
}
rep("function G(){c++,", "function G(){console.log(\"F276 new instance\",c+1,new Error().stack.split(\"\\n\").slice(2,4).join(\" |\"));c++,");
if (process.env.INJECT) {
  // INJECT=setTimeout: a `catch` import whose error `Delay::poll` unwraps (a logged panic). INJECT=getTime: an import
  // without `catch` (`worker::Date::now`), whose error unwinds through wasm with no panic and no log.
  const name = process.env.INJECT === "getTime" ? "getTime" : "setTimeout";
  const st = new RegExp(`__wbg_${name}_[0-9a-f]{16}:function\\([^)]*\\)\\{return [^}]*\\}`);
  if (!st.test(s)) throw new Error(`glue changed: ${name}`);
  s = s.replace(st, (m) => m.replace("{return", `{if(globalThis.__f276_throw>0){globalThis.__f276_throw--;throw new Error("F276 injected: ${name} threw inside wasm")}return`));
}
// HANDLER=log|crit: what the abort handler does instead of `schedule_reinit`, as the site's own handler would.
// log: nothing more, so the instance stays terminated. crit: also sets the shim's `criticalError`, so its proxy makes the
// new instance at the next object entry (`_e`) and rebuilds every object there, never inside a call.
if (process.env.HANDLER) {
  const crit = process.env.HANDLER === "crit" ? "globalThis.__worker_init_state.criticalError=true;" : "";
  s = s.replace(/__wbg___wbindgen_reinit_[0-9a-f]{16}:function\(\)\{K=!0\}/, (m) => {
    if (!m) throw new Error("glue changed: reinit");
    return m.replace("{K=!0}", `{console.error("F276 handler: instance terminated");${crit}}`);
  });
  if (!s.includes("F276 handler")) throw new Error("glue changed: reinit");
}
if (process.env.FIX) {
  const refuse = "throw new Error(\"F276: the Wasm instance was reset; this call of the old one is refused\")";
  const oRe = /if\((\w+)\|\|(\w+)\(\),K\)\{G\(\);return\}throw new Error\("Module terminated"\)\}else K&&G\(\)\}/;
  if (!oRe.test(s)) throw new Error("glue changed: o");
  s = s.replace(oRe, (_, te, je) => `if(${te}||${je}(),K){G();${refuse}}throw new Error("Module terminated")}else if(K){G();${refuse}}}`);
  const gRe = /(\w+)=new WebAssembly\.Instance\((\w+),(\w+)\(\)\),i=\1\.exports,i\.__wbindgen_start\(\)\}/;
  if (!gRe.test(s)) throw new Error("glue changed: G");
  s = s.replace(gRe, (m) => m.slice(0, -1) + ",globalThis.__worker_init_state.instanceId++}");
}
writeFileSync(`${dir}/index.js`, s);
console.log(`glue rewritten${process.env.INJECT ? " +inject" : ""}${process.env.FIX ? " +fix" : ""}`);
