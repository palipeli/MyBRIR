import http.server,threading,functools,json,os,sys,re
from playwright.sync_api import sync_playwright
class Q(http.server.SimpleHTTPRequestHandler):
    def log_message(*a): pass
s=http.server.ThreadingHTTPServer(("127.0.0.1",0),functools.partial(Q,directory=os.environ.get("MYBRIR_WEB",os.path.join(os.path.dirname(os.path.abspath(__file__)),"../../../pubicBRIReq")))); threading.Thread(target=s.serve_forever,daemon=True).start()
out=sys.argv[1]
with sync_playwright() as p:
    b=p.chromium.launch(); g=b.new_context(viewport={"width":1440,"height":900},device_scale_factor=2,color_scheme=sys.argv[2]).new_page(); g.goto("http://127.0.0.1:%d/index.html"%s.server_port); g.wait_for_function("typeof loadFactoryPreset==='function'"); g.wait_for_timeout(1500); g.evaluate("loadFactoryPreset()"); g.wait_for_timeout(6000)
    g.screenshot(path=out+'.png')
    r=g.evaluate("""()=>{let n=0;const o={};for(const e of document.querySelectorAll('body, body *')){e.setAttribute('data-n',n);const b=e.getBoundingClientRect();const c=getComputedStyle(e);o[n]=[b.x,b.y,b.width,b.height,e.tagName,e.id||String(e.getAttribute('class')||'').slice(0,50),c.display!=='none'&&e.checkVisibility()?1:0,c.color,c.backgroundColor,!!e.closest('svg')&&e.tagName!=='svg'];n++}
      for(const e of document.querySelectorAll('input')){if(['checkbox','radio'].includes(e.type)){e.toggleAttribute('checked',e.checked)}else e.setAttribute('value',e.type==='number'&&(1.5).toLocaleString().includes(',')?e.value.replace('.',','):e.value)}
      for(const e of document.querySelectorAll('select'))e.setAttribute('data-value',e.selectedOptions[0]?.textContent??'');
      const css=[...document.styleSheets].map(s=>[...s.cssRules].map(r=>r.cssText).join('\\n')).join('\\n');
      for(const e of document.querySelectorAll('script,link,head style'))e.remove();return [o,document.documentElement.outerHTML,css]}""")
    json.dump(r[0],open(out+'.json','w')); open(out+'.html','w').write('<!DOCTYPE html>'+r[1]); open(out+'.css','w').write(r[2]); print(len(r[0]),len(r[1]),len(r[2]))
