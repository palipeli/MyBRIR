// The native cores (NEON) for the gates: `core("briq")`, `core("ash")` or `core("app")` gives a new one with its functions and
// `memory`, as numbers and one buffer. Build them first: cargo build --release -p core-gates
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const lib = path.join(path.dirname(fileURLToPath(import.meta.url)), "../target/release/libcore_gates.dylib");
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "core-gates-"));
process.on("exit", () => fs.rmSync(dir, { recursive: true, force: true }));
let made = 0;

function addon() {
  // The cores keep their state in statics: each loads a copy of its own.
  const file = path.join(dir, `${made++}.node`);
  fs.copyFileSync(lib, file);
  const module = { exports: {} };
  process.dlopen(module, file);
  return module.exports;
}

export function core(name) {
  const native = addon(), all = native.names(name).split(" ").filter(Boolean);
  if (!all.length) throw new Error(`no core ${name}`);
  const exports = { memory: { buffer: native.memory } };
  for (const f of all) exports[f] = native.bind(`${name}.${f}`);
  return exports;
}

/** Cycles (0) or instructions (1) of this process so far. */
export const { cycles } = addon();
