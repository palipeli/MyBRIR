#!/usr/bin/env python3
"""Captures parts of the web UI for the native macOS app: for every part and state a
picture (the reference) and a scene, the boxes, gradients, shadows, texts and icons with
their computed values, which `mac-app` draws again. See AGENTS.md, "Native macOS app".

Usage: python3 tests/mac-ui-capture.py OUTDIR [--theme dark|light]
"""
import argparse, json, os, subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = os.path.abspath(os.environ.get("MYBRIR_WEB", os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../pubicBRIReq")))  # the web app
PORT = 8174

SCENE = r"""(root) => {
  const items = [], num = (x) => parseFloat(x) || 0;
  const color = (s) => { const m = s.match(/rgba?\(([^)]+)\)/); if (m) { const v = m[1].split(/[ ,\/]+/).map(Number); return [v[0]/255, v[1]/255, v[2]/255, v[3] ?? 1]; }
    const c = s.match(/color\(srgb ([^)]+)\)/); if (c) { const v = c[1].split(/[ \/]+/).map(Number); return [v[0], v[1], v[2], v[3] ?? 1]; } return [0,0,0,0]; };
  const split = (s) => { const out = []; let depth = 0, cur = ''; for (const ch of s) { if (ch === '(') depth++; if (ch === ')') depth--; if (ch === ',' && !depth) { out.push(cur.trim()); cur = ''; } else cur += ch; } if (cur.trim()) out.push(cur.trim()); return out; };
  const COLOR = /(rgba?\([^)]*\)|color\([^)]*\))/;
  const gradient = (g) => { const m = g.match(/^linear-gradient\((.*)\)$/s); if (!m) return null; const p = split(m[1]); let angle = 180;
    if (!COLOR.test(p[0])) { const a = p.shift(); const d = a.match(/([\d.]+)deg/); angle = d ? +d[1] : { 'to right': 90, 'to left': 270, 'to top': 0 }[a] ?? 180; }
    const stops = p.map((s) => { const at = s.replace(COLOR, '').match(/([-\d.]+)%/); return { color: color(s), at: at ? at[1] / 100 : null }; });
    stops.forEach((s, i) => { if (s.at == null) s.at = i / Math.max(1, stops.length - 1); }); return { angle, stops }; };
  const shadows = (s) => s === 'none' ? [] : split(s).map((x) => { const c = color(x), v = x.replace(COLOR, '').match(/-?[\d.]+(?:e-?\d+)?px/g).map(num); return { color: c, x: v[0], y: v[1], blur: v[2] || 0, spread: v[3] || 0, inset: /inset/.test(x) }; });
  const canvas = document.createElement('canvas').getContext('2d');
  const box = (r) => [r.x, r.y, r.width, r.height];
  const textItem = (cs, text, x, top, clip, alpha) => { canvas.font = `${cs.fontStyle} ${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`; const m = canvas.measureText('x');
    items.push({ kind: 'text', text, x, baseline: top + m.fontBoundingBoxAscent, size: num(cs.fontSize), weight: +cs.fontWeight, family: cs.fontFamily, spacing: num(cs.letterSpacing), color: color(cs.color), clip, alpha }); };
  const visit = (el, clip, alpha) => {
    const cs = getComputedStyle(el), r = el.getBoundingClientRect();
    if (cs.display === 'none' || cs.visibility === 'hidden' || (cs.display !== 'contents' && !el.checkVisibility())) return;
    alpha *= +cs.opacity; if (!alpha) return;
    if (el instanceof SVGElement) {
      if (el.tagName === 'svg') { for (const s of el.querySelectorAll('path,circle,line,rect,polyline,polygon,ellipse')) {
        const c = getComputedStyle(s), g = (n) => num(s.getAttribute(n)), m = s.getScreenCTM(); let d = s.getAttribute('d');
        if (s.tagName === 'circle' || s.tagName === 'ellipse') { const rx = g('r') || g('rx'), ry = g('r') || g('ry'); d = `M${g('cx')-rx} ${g('cy')}a${rx} ${ry} 0 1 0 ${2*rx} 0a${rx} ${ry} 0 1 0 ${-2*rx} 0Z`; }
        if (s.tagName === 'line') d = `M${g('x1')} ${g('y1')}L${g('x2')} ${g('y2')}`;
        if (s.tagName === 'rect') { const q = Math.min(g('rx'), g('width')/2); d = q ? `M${g('x')+q} ${g('y')}h${g('width')-2*q}a${q} ${q} 0 0 1 ${q} ${q}v${g('height')-2*q}a${q} ${q} 0 0 1 ${-q} ${q}h${2*q-g('width')}a${q} ${q} 0 0 1 ${-q} ${-q}v${2*q-g('height')}a${q} ${q} 0 0 1 ${q} ${-q}Z` : `M${g('x')} ${g('y')}h${g('width')}v${g('height')}h${-g('width')}Z`; }
        if (s.tagName.startsWith('poly')) d = 'M' + s.getAttribute('points').trim() + (s.tagName === 'polygon' ? 'Z' : '');
        items.push({ kind: 'path', d, matrix: [m.a, m.b, m.c, m.d, m.e, m.f], fill: c.fill === 'none' ? null : color(c.fill), stroke: c.stroke === 'none' ? null : color(c.stroke), width: num(c.strokeWidth), cap: c.strokeLinecap, join: c.strokeLinejoin, clip, alpha: alpha * +c.opacity }); } }
      return; }
    const radius = Math.min(num(cs.borderTopLeftRadius), r.width / 2, r.height / 2);
    const paint = { kind: 'box', id: el.id || el.className, rect: box(r), radius, fill: color(cs.backgroundColor), gradients: cs.backgroundImage === 'none' ? [] : split(cs.backgroundImage).map(gradient).filter(Boolean),
      border: ['Top', 'Right', 'Bottom', 'Left'].map((s) => ({ width: cs[`border${s}Style`] === 'none' ? 0 : num(cs[`border${s}Width`]), color: color(cs[`border${s}Color`]) })), shadows: shadows(cs.boxShadow), clip, alpha };
    if (el.tagName === 'INPUT' && el.type === 'range') { items.push(paint); items.push({ kind: 'range', rect: box(r), at: (el.value - el.min) / (el.max - el.min || 1), id: el.id, off: el.disabled, cls: el.className, clip, alpha }); return; }
    if (paint.fill[3] || paint.gradients.length || paint.shadows.length || paint.border.some((b) => b.width && b.color[3])) items.push(paint);
    if (el.tagName === 'CANVAS') { items.push({ kind: 'image', rect: box(r), data: el.toDataURL(), clip, alpha }); return; }
    const pad = (s) => num(cs[`padding${s}`]) + num(cs[`border${s}Width`]);
    if (cs.overflowX !== 'visible') { const c = [r.x, r.y, r.width, r.height, radius]; clip = clip ? [...clip, c] : [c]; }
    if (el.tagName === 'SELECT' || (el.tagName === 'INPUT' && !['checkbox', 'radio'].includes(el.type))) {
      canvas.font = `${cs.fontStyle} ${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`; const m = canvas.measureText('x'), h = m.fontBoundingBoxAscent + m.fontBoundingBoxDescent;
      const comma = (1.5).toLocaleString().includes(','), text = el.tagName === 'SELECT' ? el.selectedOptions[0]?.textContent ?? '' : el.type === 'number' && comma ? el.value.replace('.', ',') : el.value;
      if (el.type === 'number') items.push({ kind: 'arrows', rect: [r.right - pad('Right') - 11, r.y + r.height / 2 - 8, 11, 16], clip, alpha });
      textItem(cs, text, r.x + pad('Left'), r.y + pad('Top') + (r.height - pad('Top') - pad('Bottom') - h) / 2, clip, alpha);
      if (el.tagName === 'SELECT' && cs.backgroundImage.includes('svg')) items.push({ kind: 'path', d: 'm6 9 6 6 6-6', matrix: [14/24, 0, 0, 14/24, r.right - num(cs.borderRightWidth) - 0.6 * num(getComputedStyle(document.documentElement).fontSize) - 14, r.y + r.height / 2 - 7], fill: null, stroke: color(document.documentElement.dataset.theme === 'light' ? 'rgb(91,102,117)' : 'rgb(148,163,184)'), width: 2.5, cap: 'round', join: 'round', clip, alpha });
      return; }
    if (el.tagName === 'INPUT') { items.push({ kind: 'check', rect: box(r), on: el.checked, off: el.disabled, accent: color(cs.accentColor), clip, alpha }); return; }
    const kids = [...el.childNodes].sort((a, b) => (a.nodeType === 1 ? num(getComputedStyle(a).zIndex) : 0) - (b.nodeType === 1 ? num(getComputedStyle(b).zIndex) : 0));
    for (const k of kids) {
      if (k.nodeType === 1) { visit(k, clip, alpha); continue; }
      if (k.nodeType !== 3 || !k.data.trim()) continue;
      const lines = [], range = document.createRange();
      for (let i = 0; i < k.data.length; i++) { range.setStart(k, i); range.setEnd(k, i + 1); const q = range.getClientRects()[0]; if (!q || !q.width) continue;
        const last = lines.at(-1); if (last && Math.abs(last.top - q.top) < 2) { last.text += k.data[i]; last.right = q.right; } else lines.push({ text: k.data[i], x: q.left, top: q.top, right: q.right }); }
      for (const l of lines) { let t = l.text.replace(/\s/g, ' '); if (cs.textTransform === 'uppercase') t = t.toUpperCase();
        if (cs.textOverflow === 'ellipsis' && l.right > r.right + 0.5) { canvas.font = `${cs.fontStyle} ${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`; while (t && canvas.measureText(t + '…').width > r.right - l.x) t = t.slice(0, -1); t += '…'; }
        textItem(cs, t, l.x, l.top, clip, alpha); } } };
  visit(root, null, 1); const r = root.getBoundingClientRect(); return { rect: box(r), items }; }"""



def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    ap.add_argument("--theme", default="dark")
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"], cwd=ROOT,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(0.6)
        with sync_playwright() as p:
            page = p.chromium.launch(channel="chromium").new_context(viewport={"width": 1440, "height": 900}, device_scale_factor=2,
                                                                     color_scheme=args.theme).new_page()
            page.goto(f"http://127.0.0.1:{PORT}/index.html")
            page.wait_for_function("typeof loadFactoryPreset === 'function'")
            page.wait_for_timeout(1500)
            page.evaluate("loadFactoryPreset()")
            page.wait_for_timeout(6500)  # rows built, toasts gone
            page.evaluate("document.fonts.ready")

            def take(name, handle, tag):
                scene = handle.evaluate(SCENE)
                x, y, w, h = scene["rect"]
                clip = {"x": x, "y": y, "width": w, "height": min(h, (900 if name == "player" else 843) - y)}  # the player bar covers the rest
                scene["rect"][3] = clip["height"]
                page.screenshot(path=f"{args.out}/{name}-{tag}.png", clip=clip)
                with open(f"{args.out}/{name}-{tag}.json", "w") as f:
                    json.dump(scene, f, ensure_ascii=False)
                handle.evaluate("e => e.style.setProperty('visibility', 'hidden', 'important')")
                hide = page.add_style_tag(content="[data-cap] *{visibility:hidden!important}")
                handle.evaluate("e => e.dataset.cap = 1")
                page.screenshot(path=f"{args.out}/{name}-{tag}-back.png", clip=clip)
                handle.evaluate("e => { e.style.removeProperty('visibility'); delete e.dataset.cap }")
                hide.evaluate("e => e.remove()")
                print(name, tag, [round(v, 2) for v in scene["rect"]], len(scene["items"]), "items")

            bar = page.query_selector("#audioPlayerSection")
            take("player", bar, "rest")
            play = page.locator("#audioPlayPauseBtn").bounding_box()
            page.mouse.move(play["x"] + 20, play["y"] + 20); page.wait_for_timeout(600)
            take("player", bar, "hover")
            page.mouse.down(); page.wait_for_timeout(600)
            take("player", bar, "press")
            page.mouse.move(700, 300); page.mouse.up(); page.wait_for_timeout(400)
            card = page.wait_for_selector(".lg-subcard[data-stage]")
            card.evaluate("e => e.scrollIntoView({block:'start'})"); page.wait_for_timeout(800)
            print("card:", card.evaluate("e => e.tagName + '#' + e.id + '.' + e.className"))
            take("eq-card", card, "rest")
    finally:
        server.terminate()


if __name__ == "__main__":
    main()
