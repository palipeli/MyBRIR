// Runs a gate on the native cores (NEON) instead of the WASM ones:
//   cargo build --release -p core-gates 
//   node --import ./tests/native-core.mjs tests/briq.mjs --relaxed
// Every instance of a briq or ash-core binary becomes a native one with the same
// exports. NATIVE_EVERY=2 leaves the first of each two instances as it is, to compare
// both (tests/briq-edits.mjs), 0 leaves all.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const lib = path.join(path.dirname(fileURLToPath(import.meta.url)), "../target/release/libcore_gates.dylib");
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "core-gates-"));
process.on("exit", () => fs.rmSync(dir, { recursive: true, force: true }));
const every = Number(process.env.NATIVE_EVERY ?? 1);
let made = 0, seen = 0;

function addon() {
  // The cores keep their state in statics: each instance loads a copy of its own.
  const file = path.join(dir, `${made++}.node`);
  fs.copyFileSync(lib, file);
  const module = { exports: {} };
  process.dlopen(module, file);
  return module.exports;
}

const original = WebAssembly.instantiate;
WebAssembly.instantiate = async (source, imports) => {
  const module = source instanceof WebAssembly.Module ? source : new WebAssembly.Module(source);
  const names = WebAssembly.Module.exports(module).map((e) => e.name);
  const core = names.includes("engine_prepare") ? "ash" : names.includes("load_program") ? "briq" : null;
  if (!core || !every || ++seen % every) return original(source, imports);
  const native = addon();
  const exports = { memory: { buffer: native.memory } };
  for (const name of names) {
    const f = native.bind(`${core}.${name}`);
    if (f) exports[name] = f;
  }
  console.log(`native ${core}: ${Object.keys(exports).length - 1} of ${names.length} exports`);
  return source instanceof WebAssembly.Module ? { exports } : { module, instance: { exports } };
};

const { cycles } = addon();
/** Cycles (0) or instructions (1) of this process so far. */
globalThis.processCycles = cycles;
