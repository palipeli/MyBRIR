#!/usr/bin/env python3
"""Takes the design of the web app over into `crates/mac-app/ui`: its markup without scripts, its
styles, pictures and fonts. Run it again after changes of the web app (MYBRIR_WEB, default
../pubicBRIReq). What only the native app needs is in `ui/app.css`, which is not generated."""
import os, re, shutil, subprocess, sys, tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WEB = os.path.abspath(os.environ.get("MYBRIR_WEB", os.path.join(ROOT, "../pubicBRIReq")))
OUT = os.path.join(ROOT, "crates/mac-app/ui")


SPATIAL = 'fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"'


def styles(css):
    # Stylo as built here has no accent-color; our check marks take the text colour.
    return re.sub(r"\baccent-color:", "color:", css)


def icons(html):
    """The icons' lines are set by a class, which does not reach into an SVG here."""
    def one(m):
        before = html[:m.start()]
        group = before.rfind("rail-group") > before.rfind("</nav>") and 'data-drawer="surround"' not in before[before.rfind("<button"):]
        width = 2.2 if group or before.rfind("toolModeSeg") > before.rfind("</header>") else 1.8
        return f'{m.group(0)} fill="none" stroke="currentColor" stroke-width="{width}" stroke-linecap="round" stroke-linejoin="round"'
    html = re.sub(r'<svg class="rail-icon"', one, html)
    return re.sub(r'(<span class="rail-icon spatial-icon".*?</span>)', lambda m: m.group(1).replace("<svg ", f'<svg {SPATIAL} '), html, flags=re.S)


def without(html, start, tag):
    """The markup without the element of this tag that begins at `start`."""
    i = html.index(start)
    depth = 0
    for m in re.compile(rf"<(/?){tag}\b").finditer(html, i):
        depth += -1 if m.group(1) else 1
        if depth == 0:
            return html[:i] + html[html.index(">", m.start()) + 1:]
    raise ValueError(f"{start} does not end")


def players(html):
    """Two players only (owner, 2026-12-31): the bar has the one of its page, the blind test's or Spatial's. So no
    switch between them, and no second list of tracks."""
    html = without(html, '<div id="playerSourceSeg"', "div")
    fold = html.rindex("<details", 0, html.index('id="trackListInput"'))
    return without(html, html[fold:html.index('id="trackListInput"')], "details")


def direct(html):
    """No proxy for datasets (owner, 2026-12-31): only a web page needs one."""
    html = re.sub(r"Live input: the selected input before gain and effects,\s+with or without live input running\. Spatial player: its binaural sound before volume, EQ and effects; pauses\s+are left out\.", "Live input: what other apps play, before gain and effects; it has to run. Spatial player: its binaural sound before volume, EQ and effects; pauses are left out.", html)
    html = html.replace('title="Download the last recording again"', 'title="Save the last recording again"')
    html = html.replace("Tracks stay in this browser after a reload.", "Tracks stay on this Mac.")
    return without(html, html[html.rindex("<div>", 0, html.index('id="advCorsProxy"')):html.index('id="advCorsProxy"')], "div")


def levels(html):
    """One set of meters only (owner, 2026-12-31): the Surround tab's. Spatial's Details has no Levels."""
    return without(html, html[html.rindex('<div class="lg-subcard', 0, html.index('<div class="spatial-levels"')):html.index('<div class="spatial-levels"')], "div")


def names(html):
    """The tab under the graph says what kind of EQ it is (owner, 2026-12-31)."""
    for old, new in (('data-name="EQ"', 'data-name="Parametric EQ"'), ('<span class="rail-label">EQ</span></button>', '<span class="rail-label">Parametric EQ</span></button>'), ("<h2>EQ</h2>", "<h2>Parametric EQ</h2>")):
        at = html.index(old, html.index('<aside id="bottomDrawer"'))
        html = html[:at] + new + html[at + len(old):]
    return html


def meters(html):
    """On the Graph page there is no bar (owner, 2026-12-31): its meters stand at the right of the graph, DSP and Limiter
    before undo and redo. `controls::place_meters` moves them; here they get names, and the graph a place for them."""
    box = html.rindex('<div class="not-blind', 0, html.index('id="playerMeters"'))
    html = html[:box] + '<div id="meterBox"' + html[box + 4:]
    dsp = html.rindex('<div class="not-blind', 0, html.index('id="audioDspToggleBtn"'))
    html = html[:dsp] + '<div id="dspBox"' + html[dsp + 4:]
    at = html.index('<div id="canvasWrapper"')
    end = len(html) - len(without(html, '<div id="canvasWrapper"', "div")) + at
    return html[:at] + '<div id="graphRow">' + html[at:end] + '<div id="graphMeters"></div></div>' + html[end:]


def upmix(html):
    """The web app's stereo upmix ("Virtual Surround") is not here (owner, 2026-12-31); it needs WebAssembly. Object-based
    surround files play on the Spatial page. What describes the page to search engines goes as well."""
    html = without(html, '<div id="sumSurroundInfo"', "div")
    html = without(html, '<button id="upmix71LiveToggleBtn"', "button")
    html = without(html, '<button data-curve="surroundDf"', "button")
    html = without(html, '<button type="button" data-drawer="surround"', "button")
    html = without(html, '<div data-drawer-panel="surround"', "div")
    html = html.replace("for the WASM engine", "of the engine")
    return re.sub(r'  <meta (?:name="(?:description|twitter:[^"]*)"|property="og:[^"]*")[^>]*>\n', "", html)


def ours(html):
    """What only the Mac app has: `tools/parts`."""
    part = lambda name: open(f"{ROOT}/tools/parts/{name}.html").read()
    at = html.index('<div class="rail-logo"')
    at = html.rindex("\n", 0, at) + 1
    html = html[:at] + part("settings-button") + html[at:]
    # The logo has one picture per theme: app.css shows one of them (`[data-theme]`). The dark one keeps its alt text.
    dark = re.search(r'<img\s+src="media/favicon\.png"[^>]*>', html)
    assert dark and html.count("media/favicon.png") == 1, "the logo is not where it was"
    light_tag = '<img class="logo-light" src="media/favicon-light.png" alt="" width="40" height="40">'
    html = html.replace(dark.group(0), dark.group(0).replace("<img", '<img class="logo-dark"', 1) + light_tag, 1)
    settings = part("settings")
    at = settings.index('      <div id="settingsAbout"')
    settings = settings[:at] + part("settings-data") + settings[at:] + part("data-ask")
    # Over everything, like the page's own dialogs, which come first.
    at = html.rindex("\n", 0, html.index('<div id="pasteModal"')) + 1
    settings = section(settings, "backup", "Backup", part("settings-backup"))
    return html[:at] + settings + html[at:]


def section(html, value, name, body):
    """One more section of the settings, before the last one, "Licence and contributing": its tab, and what it shows."""
    tab = html.index('<button type="button"', html.rindex("</button>", 0, html.index('data-value="about"')))
    button = html[tab:html.index("</button>", tab)].rsplit(">", 1)[0].replace('"about"', f'"{value}"')
    html = f'{html[:tab]}{button}>{name}</button>{html[tab:]}'
    at = html.rindex("\n", 0, html.index('<div id="settingsAbout"')) + 1
    return html[:at] + body + html[at:]


def surround(html):
    """The surround page (owner, 2026-12-31): a strip for each speaker and the room, a tab under the graph; `spatial/strips.rs`."""
    part = lambda name: open(f"{ROOT}/tools/parts/{name}.html").read()
    before = lambda html, at, name: html[:html.rindex("\n", 0, at) + 1] + part(name) + html[html.rindex("\n", 0, at) + 1:]
    group = html.index('data-drawer="peq"')
    html = before(html, html.index("</div>", group), "surround-tab")
    return before(html, html.index('<div data-drawer-panel="spatial-details"'), "surround")


def headphones(html):
    """AutoEq's measurements (owner, 2027-01-01): the third tab of the Graph page's side drawer, after Files and Room; `app/headphones.rs`."""
    part = lambda name: open(f"{ROOT}/tools/parts/{name}.html").read()
    before = lambda html, at, text: html[:html.rindex("\n", 0, at) + 1] + text + html[html.rindex("\n", 0, at) + 1:]
    html = before(html, html.index("</div>", html.index('data-drawer="room"')), part("headphones-tab"))
    html = before(html, html.index('<div data-drawer-panel="setup"'), part("headphones"))
    html = before(html, html.index('<div data-drawer-panel="setup" class="drawer-foot"'), part("headphones-foot"))
    # Who made them, with the others.
    at = html.index("<p>Thanks to everyone who measured, published and shared", html.index('<div id="siteFooter"'))
    return before(html, at, part("headphones-credits"))


def auto_eq(html):
    """Strength and range of Auto EQ (owner, 2027-01-01), above the cards of the Parametric EQ panel; `app/auto_eq.rs`."""
    at = html.rindex("\n", 0, html.index('<div id="effeTuneWorkbenchContainer"')) + 1
    return html[:at] + open(f"{ROOT}/tools/parts/auto-eq.html").read() + html[at:]


def effects(html):
    """The Effects menu can add, remove, change and move (owner, 2026-12-31): its buttons are made by `app/pipeline.rs`."""
    html = html.replace('<div id="effetunePopover" class="hidden w-[380px]', '<div id="effetunePopover" class="fx-pop hidden w-[380px]', 1)
    html = re.sub(r'(<div id="utilityPipelineList" class=")[^"]*"', r'\1fx-list"', html, count=1)
    at = html.index('<span class="text-[10px] font-mono text-slate-400">+ stage:</span>')
    row = html[html.rindex("<div", 0, at):at]
    i = html.rindex("<div", 0, at)
    return html[:i] + '<div class="fx-add"><span>Add</span><div id="effectAddList"></div></div><div class="fx-end"><button type="button" id="effectsReset" class="lg-btn" title="Back to the flat template: volume, room, main and channel corrections. Your BRIR stays, and Undo brings the effects back">Reset</button></div>' + without(html[i:], row, "div")


def png(html):
    """The PNG button's icon and weight are like the CSV button's (owner, 2026-12-31): white in the dark theme, black in the
    light one, not always light blue."""
    at = html.index('<button id="exportPngBtn"')
    end = html.index("</button>", at)
    button = html[at:end]
    for old, new in (("font-medium", "font-semibold"), ("w-3.5 h-3.5 text-sky-300", "w-3.5 h-3.5")):
        if button.count(old) != 1:
            raise ValueError(f"the PNG button has no single {old}")
        button = button.replace(old, new)
    return html[:at] + button + html[end:]


def native(html):
    """Words of a browser's sound engine and of its memory in the words of a Mac app (owner, 2027-01-01)."""
    words = [
        (r">Context</span><span id=\"liveDetailCtx\"", '>Sound engine</span><span id="liveDetailCtx"'),
        (r">Input\s+track</span>", ">Input</span>"), (r">Output\s+sink</span>", ">Output device</span>"), (r">DSP\s+graph</span>", ">Effects</span>"),
        (r">DSP\s+engine</span>", ">Processing</span>"), (r">JS\s+heap</span>", ">Memory</span>"), (r">Meter\s+loop</span>", ">Display rate</span>"),
        (r'font-mono text-slate-300/80">Context</span>', 'font-mono text-slate-300/80">Format</span>'), (r">Context not\s+created yet", ">Not started yet"), (r"AudioCtx: Standby", "Standby"),
        (r"Playback output device \(AudioContext\.setSinkId\)", "Follows the output chosen in macOS"),
        (r"AudioContext sample rate \(applies on reload\)", "Sample rate of the output device"), (r"AudioContext latencyHint \(applies on reload\)", "How much sound is handed over at once"),
        (r"On battery \(when the Battery API reports discharging\): cap meter rate at 5 fps and slow detail updates", "On battery the meters move five times a second at most"),
        (r"Request a screen wake lock while live input is active", "Keeps the display on while live input runs"),
    ]
    for old, new in words:
        html, n = re.subn(old, new, html)
        if not n:
            raise ValueError(f"not in the page any more: {old}")
    # Ours are smooth by default: the window server moves the meters between their readings.
    html = html.replace('<option value="60">60 fps</option>', '<option value="60" selected>Smooth</option>').replace('<option value="10" selected>10 fps</option>', '<option value="10">10 fps</option>')
    return html


def version(html):
    """Our own, not the web app's."""
    ours = open(f"{ROOT}/VERSION").read().strip()
    return re.sub(r'data-name="MyBRIR [^"]*" data-desc="[^"]*"', f'data-name="MyBRIR {ours}" data-desc="For macOS"', html, count=1)


def zero_width(path):
    """Gives a font the zero-width space of our own styles. Without it macOS looks for one in all of its fonts and keeps
    their tables: 1.2 MB, and a tenth of a second at the start."""
    from fontTools.ttLib import TTFont
    from fontTools.ttLib.tables._g_l_y_f import Glyph
    font = TTFont(path)
    if 0x200B in font.getBestCmap():
        return
    font.setGlyphOrder(font.getGlyphOrder() + ["zerowidthspace"])
    font["glyf"]["zerowidthspace"] = Glyph()
    font["hmtx"]["zerowidthspace"] = (0, 0)
    for table in font["cmap"].tables:
        if table.isUnicode() and table.format != 14:
            table.cmap[0x200B] = "zerowidthspace"
    font.save(path)


def main():
    page = open(f"{WEB}/index.html").read()
    css = "".join(open(f"{WEB}/{m}").read() + "\n" for m in re.findall(r'<link[^>]*rel="stylesheet"[^>]*href="([^"?]+)', page))
    css += "\n".join(re.findall(r"<style[^>]*>(.*?)</style>", page, re.S))
    html = re.sub(r"<script\b.*?</script>|<style\b.*?</style>|<link\b[^>]*>|<!--.*?-->|<noscript\b.*?</noscript>", "", page, flags=re.S)
    os.makedirs(f"{OUT}/media", exist_ok=True); os.makedirs(f"{OUT}/fonts", exist_ok=True)
    open(f"{OUT}/index.html", "w").write(ours(native(version(auto_eq(headphones(surround(names(effects(upmix(meters(levels(direct(players(png(icons(html))))))))))))))))
    open(f"{OUT}/style.css", "w").write(styles(css))
    for name in ("bg-dark.webp", "bg-light.webp"):
        shutil.copy(f"{WEB}/media/{name}", f"{OUT}/media/")
    # Shown with 40 pixels a side at most: the original would be 1 MB in memory.
    subprocess.run(["sips", "-z", "128", "128", f"{WEB}/media/favicon.png", "--out", f"{OUT}/media/favicon.png"], check=True, stdout=subprocess.DEVNULL)
    # The light theme's logo: the same waves on a near-white tile (`tools/logo_light.py`).
    from logo_light import light
    light(f"{WEB}/media/favicon.png", f"{OUT}/media/favicon-light.png", 128)
    with tempfile.TemporaryDirectory() as t:
        subprocess.run(["swiftc", f"{ROOT}/tools/unpack-font.swift", "-o", f"{t}/unpack"], check=True)
        for name in ("regular", "bold"):
            subprocess.run([f"{t}/unpack", f"{WEB}/fonts/meslo-lgs-nf-{name}.woff2", f"{OUT}/fonts/meslo-{name}.ttf"], check=True, stdout=subprocess.DEVNULL)
            zero_width(f"{OUT}/fonts/meslo-{name}.ttf")
    commit = subprocess.run(["git", "-C", WEB, "rev-parse", "--short", "HEAD"], capture_output=True, text=True).stdout.strip()
    open(f"{OUT}/FROM", "w").write(commit + "\n")
    print(f"from {commit}: {len(html)} characters of markup, {len(css)} of styles")


if __name__ == "__main__":
    main()
