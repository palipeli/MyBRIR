#!/usr/bin/env python3
"""The native page against the web app: the same clicks in both, then the curves, the preset and
what every element with an ID shows. `mac-page-logic.py [ID...]` clicks these, default the factory
preset. Needs `cargo build --profile quick -p mac-app --bin page-run`; MYBRIR_WEB as in tools/ui.py."""
import concurrent.futures as cf, functools, http.server, json, os, subprocess, sys, threading

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WEB = os.path.abspath(os.environ.get("MYBRIR_WEB", os.path.join(ROOT, "../pubicBRIReq")))
OUT = os.path.join(ROOT, "target/run"); os.makedirs(OUT, exist_ok=True)
CLICKS = sys.argv[1:] or ["libFactoryBtn"]
W, H = 1440, 900
READ = """() => { const curves = {}; for (const [k, v] of Object.entries(state.computed || {})) curves[k] = v && v.length ? Array.from(v) : v;
  const shown = {}; for (const e of document.querySelectorAll('[id]')) { const r = e.getBoundingClientRect(), t = e.tagName;
    const own = ['INPUT','SELECT','TEXTAREA'].includes(t) ? (['checkbox','radio'].includes(e.type) ? e.checked : e.value) : e.childElementCount ? null : e.textContent.split(/\\s+/).filter(Boolean).join(' ');
    shown[e.id] = [own, e.getAttribute('class') || '', !!e.disabled, e.closest('details:not([open])') ? [0, 0, 0, 0] : [r.left, r.top, r.width, r.height]]; }
  return {computed: curves, preset: state.preset, shown}; }"""


# The Graph page has no bar here (owner, 2026-12-31): the web page is arranged the same way first, with the same styles,
# so that every place is still compared.
STYLES = open(os.path.join(ROOT, "crates/mac-app/ui/app.css")).read()
STYLES = STYLES[STYLES.index("/* The Graph page has no bar"):]
ARRANGE = """css => { const s = document.createElement('style'); s.textContent = css; document.head.append(s);
  const $ = id => document.getElementById(id), box = $('playerMeters').closest('.not-blind'), dsp = $('audioDspToggleBtn').closest('.not-blind');
  box.id = 'meterBox'; dsp.id = 'dspBox';
  const row = document.createElement('div'), by = document.createElement('div'); row.id = 'graphRow'; by.id = 'graphMeters';
  $('canvasWrapper').before(row); row.append($('canvasWrapper'), by); by.append(box); $('undoBtn').before(dsp);
  // Nor is there the upmix.
  for (const e of [$('sumSurroundInfo'), $('upmix71LiveToggleBtn'), ...document.querySelectorAll('[data-curve=surroundDf], [data-drawer=surround], [data-drawer-panel=surround]')]) e.remove();
  // Spatial's Details has no Levels.
  document.querySelector('.spatial-levels').closest('.lg-subcard').remove();
  document.querySelector('#bottomDrawer h2').textContent = 'Parametric EQ';
  document.querySelector('[data-drawer=peq][data-dock-target=bottom]').dataset.name = 'Parametric EQ';
  document.querySelector('[data-drawer=peq][data-dock-target=bottom] .rail-label').textContent = 'Parametric EQ';
  // The PNG button is written like the CSV button.
  $('exportPngBtn').classList.replace('font-medium', 'font-semibold');
  // The surround page's tab is our own; only its place counts.
  const sur = document.createElement('button'); sur.dataset.drawer = 'surround'; sur.dataset.dockTarget = 'bottom'; sur.innerHTML = '<svg class="rail-icon" viewBox="0 0 24 24"></svg><span class="rail-label">Surround</span>'; document.querySelector('[data-drawer=peq]').after(sur);
  // The third tab beside the graph is our own as well.
  const hp = document.createElement('button'); hp.dataset.drawer = 'headphones'; hp.dataset.dockTarget = 'side'; hp.innerHTML = '<svg class="rail-icon" viewBox="0 0 24 24"></svg><span class="rail-label">Headphones</span>'; document.querySelector('[data-drawer=room][data-tabs=analyze]').after(hp);
  // The settings' button above the logo.
  const set = document.createElement('button'); set.id = 'settingsBtn'; set.className = 'rail-btn'; set.append(document.createElement('span')); document.querySelector('.rail-logo').before(set);
  dispatchEvent(new Event('resize')); }"""


def web():
    from playwright.sync_api import sync_playwright
    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *a): pass
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=WEB))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_port}/"
    with sync_playwright() as p:
        b = p.chromium.launch(); page = b.new_page(service_workers="block", viewport={"width": W, "height": H}, device_scale_factor=2, color_scheme="dark")
        page.route("**/*", lambda r: r.continue_() if r.request.url.startswith((f"http://127.0.0.1:{server.server_port}", "data:", "blob:")) else r.abort())
        page.goto(base); page.wait_for_function("window.state?.computed && typeof loadFactoryPreset === 'function'", timeout=15000); page.wait_for_timeout(1200)
        page.evaluate(ARRANGE, STYLES); page.wait_for_timeout(500)
        for c in CLICKS:
            page.evaluate("id => document.getElementById(id).click()", c); page.wait_for_timeout(1000)
        page.wait_for_timeout(100)
        page.screenshot(path=f"{OUT}/web.png")
        d = page.evaluate(READ); b.close()
    server.shutdown()
    return d


def native():
    env = {**os.environ, "DUMP": f"{OUT}/native.json"}
    r = subprocess.run([f"{ROOT}/target/quick/page-run", str(W), str(H), "dark", "1.2", f"{OUT}/native.rgba", *CLICKS], env=env, capture_output=True, text=True, timeout=60)
    print(r.stdout[-300:] if r.returncode else "", r.stderr[-1500:])
    if r.returncode: sys.exit(1)
    from PIL import Image
    im = Image.frombytes("RGBA", (W * 2, H * 2), open(f"{OUT}/native.rgba", "rb").read())
    bg = Image.new("RGBA", im.size, (8, 12, 24, 255)); bg.alpha_composite(im); bg.convert("RGB").save(f"{OUT}/native.png")
    return json.load(open(f"{OUT}/native.json"))


with cf.ThreadPoolExecutor() as pool:
    a, b = [f.result() for f in (pool.submit(web), pool.submit(native))]
bad = 0
def check(ok, text):
    global bad
    bad += not ok
    print(("ok   " if ok else "FAIL ") + text)

def far(x, y):
    if isinstance(x, dict) and isinstance(y, dict): return max([far(x[k], y.get(k)) for k in x] or [0])
    if isinstance(x, list) and isinstance(y, list): return max([far(p, q) for p, q in zip(x, y)] or [0]) if len(x) == len(y) else float("inf")
    if isinstance(x, (int, float)) and isinstance(y, (int, float)): return abs(x - y)
    return 0 if x == y else float("inf")

for k, v in a["computed"].items():
    d = far(v, b["computed"].get(k))
    check(d < 1e-6, f"curve {k}: within {d:.1e} dB")
check(far(a["preset"], b["preset"]) == 0, "the preset is the same")
# Two players only (owner, 2026-12-31): no switch, no second list of tracks, and the bar shows the player of its page.
# The web page's upmix.
UPMIX = lambda k: k.startswith(("upmix71", "sumSurround"))
GONE = {"playerSourceSeg", "playerSourceTracksBtn", "playerSourceTracksDot", "playerSourceSpatialBtn", "playerSourceSpatialDot", "trackListInput", "trackList", "advCorsProxy"}
# The web app's Live page routed a microphone or BlackHole; ours is another one: the capture of other apps, and the recorder (owner, 2027-01-01).
LIVE = {"liveInputDb", "liveInputSelect", "liveInputRefreshBtn", "liveOutputNote", "liveCtxSampleRateSelect", "liveCtxReloadNote", "liveDetailInput", "liveDetailOutput", "liveSuspendIdleCheck"}
GONE |= LIVE
CAPTURE = lambda k: k.startswith(("live", "rec", "cap"))
BAR = {"audioPlayPauseBtn", "iconPlay", "iconPause", "audioRestartBtn", "audioLoopBtn", "audioFileInput", "audioTrackDot", "audioTrackName", "audioTrackSelect", "unloadAudioBtn",
       "audioCurrentTime", "audioScrubFill", "audioScrubber", "audioDuration", "audioMuteBtn", "iconVolOn", "iconVolMute", "audioOutputVolSlider", "audioOutputVolLabel",
       "playerMeters", "audioClipLed", "audioDspToggleBtn", "audioDspToggleDot", "audioDspToggleLabel", "audioLimiterBtn"}
check(not GONE & set(b["shown"]), "the player switch, the list of tracks and the proxy are gone")
missing = [k for k in a["shown"] if k not in b["shown"] and k not in GONE]; more = [k for k in b["shown"] if k not in a["shown"] and not k.startswith(("settings", "data", "effectAdd", "effectsReset", "snapshot", "backup", "surround", "hp", "headphone", "autoEq")) and not CAPTURE(k)]
check(not missing, f"elements missing here: {len(missing)} {missing[:12]}"); check(not more, f"elements only here: {len(more)} {more[:12]}")
# The display rate is smooth by default here: the window server moves the meters.
SMOOTH = {"graphRateSelect", "liveMeterRateSelect"}
check(all(b["shown"][k][0] == "60" for k in SMOOTH & set(b["shown"])), "the display rate is smooth by default")
both = [k for k in a["shown"] if k in b["shown"] and k not in SMOOTH and not CAPTURE(k)]
for i, what in ((0, "text or value"), (1, "classes"), (2, "disabled")):
    norm = (lambda x: sorted(x.split())) if i == 1 else (lambda x: x)
    d = [k for k in both if norm(a["shown"][k][i]) != norm(b["shown"][k][i])]
    d = [k for k in d if k not in {"effetunePopover", "utilityPipelineList"}]  # the Effects menu is our own
    d = [k for k in d if k not in {"audioDspChainSummary", "audioCtxRateBadge", "spatialStorageLine"}]  # from the audio engine, which page-run has not; not a browser
    check(not d, f"{what}: {len(both) - len(d)} of {len(both)} the same")
    for k in d[:14]: print(f"       {k}: {str(a['shown'][k][i])[:90]!r} here {str(b['shown'][k][i])[:90]!r}")
d = [(max(abs(x - y) for x, y in zip(a["shown"][k][3], b["shown"][k][3])), k) for k in both if k not in BAR]
off = sorted([x for x in d if x[0] > 1.01], reverse=True)
# The look may leave the web app's (owner, 2027-01-01): places and sizes are told, no longer a gate.
print(f"note places: {len(d) - len(off)} of {len(d)} within 1 px")
for x, k in off[:14]: print(f"       {k}: {[round(v) for v in a['shown'][k][3]]} here {[round(v) for v in b['shown'][k][3]]}")
sys.exit(bool(bad))
