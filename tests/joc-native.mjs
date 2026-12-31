// The native E-AC-3 JOC decoder against the web app's WASM one, sound and object positions.
// `node tests/joc-native.mjs [FILE.ec3...]` after `cargo build --release -p mac-core --example joc_dump`.
// The WASM is taken from the web app next to this folder (MYBRIR_WEB). At most -100 dB.
import fs from "node:fs";
import { execFileSync } from "node:child_process";
const root = new URL("..", import.meta.url).pathname, web = process.env.MYBRIR_WEB ?? root + "../pubicBRIReq";
const files = process.argv.length > 2 ? process.argv.slice(2) : ["joc.ec3", "joc.lifecycle.ec3"].map((f) => root + "tests/joc/" + f);
const P = "openjoc_wasm_decoder_", module = await WebAssembly.compile(fs.readFileSync(web + "/vendor/openjoc/openjoc.wasm"));
// dialnorm, layout, DRC, boost, cut, validation, OAMD trim: 7.1.4 as the player starts, then others of each.
const configs = ["0,3,0,100,100,0,0", "1,3,1,100,100,0,0", "0,0,2,100,100,0,0", "0,1,3,50,30,0,0", "0,5,0,100,100,2,0", "0,7,1,100,100,0,9"];
fs.mkdirSync(root + "target/run", { recursive: true });
let bad = 0;
for (const file of files) for (const config of configs) {
  const { exports: x } = await WebAssembly.instantiate(module, { env: { openjoc_wasm_clock_now_ms: () => performance.now() } });
  const h = x[P + "create_with_speaker_config"](...config.split(",").map(Number)), b = fs.readFileSync(file);
  x[P + "reset"](h); x[P + "enable_object_positions"](h);
  const pcm = [], pos = [], begun = performance.now();
  const drain = () => {
    while (x[P + "receive_pcm"](h) === 1) { pcm.push(new Float32Array(x.memory.buffer, x[P + "pcm_ptr"](h), x[P + "pcm_len"](h)).slice()); x[P + "consume_pcm"](h); }
    const n = x[P + "object_positions_len"](h);
    if (n) pos.push(new Float64Array(x.memory.buffer, x[P + "object_positions_ptr"](h), n).slice());
    x[P + "clear_object_positions"](h);
  };
  for (let at = 0, i = 0; at + 6 <= b.length; i++) {
    // A unit is an independent frame and the dependent ones after it.
    const frame = (o) => (((b[o + 2] & 7) << 8 | b[o + 3]) + 1) * 2;
    let end = at + frame(at);
    while (end + 6 <= b.length && b[end + 2] >> 6 === 1) end += frame(end);
    if (end > b.length) break;
    const u = b.subarray(at, end), p = x.openjoc_wasm_alloc(u.length); at = end;
    new Uint8Array(x.memory.buffer, p, u.length).set(u);
    if (x[P + "push_packet"](h, p, u.length, -(2n ** 63n), i ? 0 : 3) === -1) throw new Error("the WASM decoder failed at unit " + i);
    x.openjoc_wasm_dealloc(p, u.length); drain();
  }
  for (let i = 0; i < 64; i++) { const s = x[P + "flush"](h); if (s === -1) throw new Error("flush"); drain(); if (s === 3) break; }
  const wasm = performance.now() - begun, out = root + "target/run/joc";
  const native = +execFileSync(root + "target/release/examples/joc_dump", [file, out, config]).toString();
  const a = Float32Array.from(pcm.flatMap((v) => [...v])), q = Float64Array.from(pos.flatMap((v) => [...v]));
  const read = (e, T) => { const d = fs.readFileSync(out + e); return new T(d.buffer.slice(d.byteOffset, d.byteOffset + d.length)); };
  const c = read(".pcm", Float32Array), r = read(".pos", Float64Array);
  let e = 0, w = 0, far = 0;
  a.forEach((v, i) => { e += (v - c[i]) ** 2; w += v * v; });
  q.forEach((v, i) => { far = Math.max(far, Math.abs(v - r[i])); });
  const db = 10 * Math.log10(Math.max(e, 1e-30) / w), ok = a.length === c.length && q.length === r.length && w > 0 && db <= -100 && far < 1e-9;
  bad += !ok;
  console.log(`${ok ? "ok  " : "FAIL"} ${file.split("/").pop()} ${config}: ${db.toFixed(1)} dB, ${a.length} and ${c.length} samples; ${q.length / 8} and ${r.length / 8} positions, ${far.toExponential(1)} apart; ${wasm.toFixed(0)} ms, native ${native.toFixed(0)}`);
}
process.exit(bad ? 1 : 0);
