#!/usr/bin/env python3
"""Listeners built from SOFA files, against the web app: the same file, room and settings in both,
then their four channels compared (limit -80 dB). `ash-sofa.py FILE.sofa...`, default those in the
ASH-Toolset repository. Nothing is downloaded: both get the datasets that tests/ash-golden.sh took
from it. Needs `cargo build --profile quick -p mac-app --bin ash-check`; MYBRIR_WEB as in tools/ui.py."""
import array, concurrent.futures as cf, functools, glob, http.server, math, os, subprocess, sys, threading

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WEB = os.path.abspath(os.environ.get("MYBRIR_WEB", os.path.join(ROOT, "../pubicBRIReq")))
TOOLSET = os.environ.get("ASH_TOOLSET", os.path.join(ROOT, "../ASH-Toolset"))
COMMIT = "8e36665b24880e4abd73f6dd924f1d839a2aab0e"
DATA = os.path.join(ROOT, "target/ash-data", COMMIT, "data")
OUT = os.path.join(ROOT, "target/run"); os.makedirs(OUT, exist_ok=True)
FILES = [os.path.abspath(f) for f in sys.argv[1:]] or sorted(glob.glob(f"{TOOLSET}/data/external/SOFA/*.sofa"))
RUN = r"""async () => {
  const set = (id, v) => { const e = document.getElementById(id); e.value = v; for (const t of ['change', 'input']) e.dispatchEvent(new Event(t, {bubbles: true})); };
  set('ashSpaceSelect', 'AS-043'); set('ashLfExtSelect', 'resp_i'); set('ashLfXoverSlider', '105'); set('ashSampleRateSelect', '44100');
  set('ashRoomTargetSelect', 'flat'); set('ashDriverEarSelect', 'oe'); set('ashLoudnessSelect', 'none'); set('advSpatialRes', '0'); set('advCalibMethod', 'Min. Phase FIR - Enhanced');
  set('ashDirectGainSlider', '3'); set('ashFlAzimSelect', '30'); set('ashFrAzimSelect', '330'); set('ashFlElevSelect', '0'); set('ashFrElevSelect', '0');
  document.getElementById('advGeneralFirLen').value = '4096'; document.getElementById('advZeroPhaseLfExt').checked = true; document.getElementById('ashHpRolloffCheck').checked = false;
  wantAshDatasets();
  const until = performance.now() + 40000;
  while (!String(ashState.loadedListenerSofa?.loadedListenerKey || '').startsWith('user|')) { if (performance.now() > until) throw new Error('no listener'); await new Promise(r => setTimeout(r, 100)); }
  await synthesizeAsh4chBrir();
  if (!ashState.loadedListenerSofa.loadedListenerKey.startsWith('user|')) throw new Error('another listener was used');
  return state.brirRawChannels.map(c => { let s = ''; const b = new Uint8Array(c.buffer, c.byteOffset, c.byteLength); for (let i = 0; i < b.length; i += 8192) s += String.fromCharCode(...b.subarray(i, i + 8192)); return btoa(s); });
}"""


def web():
    import base64
    from playwright.sync_api import sync_playwright
    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *a): pass
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=WEB))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_port}/"
    def route(r):
        u = r.request.url
        if u.startswith((base, "data:", "blob:")): return r.continue_()
        path = os.path.join(DATA, u.split(f"/{COMMIT}/data/")[1]) if f"/{COMMIT}/data/" in u else ""
        return r.fulfill(path=path, headers={"access-control-allow-origin": "*"}) if os.path.isfile(path) else r.abort()
    made = {}
    with sync_playwright() as p:
        b = p.chromium.launch()
        for f in FILES:
            page = b.new_page(service_workers="block"); page.route("**/*", route); page.goto(base)
            page.wait_for_function("window.state?.computed && typeof wantAshDatasets === 'function'", timeout=15000); page.wait_for_timeout(1000)
            page.evaluate("() => { const e = document.getElementById('ashListenerTypeSelect'); e.value = 'user_sofa'; e.dispatchEvent(new Event('change', {bubbles: true})); }"); page.set_input_files("#ashUserSofaInput", f)
            made[f] = [array.array("f", base64.b64decode(c)) for c in page.evaluate(RUN)]
            page.close()
        b.close()
    server.shutdown()
    return made


def native(f):
    out = f"{OUT}/sofa-{os.path.basename(f)}.f32"
    r = subprocess.run([f"{ROOT}/target/quick/ash-check", DATA, "--sofa", f, out], capture_output=True, text=True, timeout=60)
    if r.returncode: sys.exit(f"{f}: {r.stdout[-500:]}{r.stderr[-1500:]}")
    v = array.array("f", open(out, "rb").read()); n = len(v) // 4
    return [v[i * n:(i + 1) * n] for i in range(4)], r.stdout.strip().split("\n")[-1]


bad = 0
with cf.ThreadPoolExecutor() as pool:
    later = pool.submit(web); ours = [native(f) for f in FILES]; expected = later.result()
for f, (got, said) in zip(FILES, ours):
    want = expected[f]
    same = len(want) == 4 and all(len(a) == len(b) for a, b in zip(want, got))
    e = sum((a - b) ** 2 for x, y in zip(want, got) for a, b in zip(x, y)); w = sum(a * a for x in want for a in x)
    db = 10 * math.log10(max(e, 1e-30) / w) if w else 0
    ok = same and db <= -80
    bad += not ok
    print(f"{'ok  ' if ok else 'FAIL'} {os.path.basename(f)}: {db:.1f} dB from the web app, {len(want[0])} and {len(got[0])} frames; {said}")
sys.exit(bool(bad))
