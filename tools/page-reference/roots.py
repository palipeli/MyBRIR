import json,re,collections
from html.parser import HTMLParser
a=json.load(open('page.json'));b=json.load(open('blitz.json')); par={}; st=[]
VOID={'input','br','img','col','hr','meta','link','path','circle','line','rect','polyline'}
class P(HTMLParser):
    def handle_starttag(s,t,at):
        n=dict(at).get('data-n'); 
        if n is not None: par[n]=next((x for _,x in reversed(st) if x is not None),None)
        if t not in VOID: st.append((t,n))
    def handle_endtag(s,t):
        for i in range(len(st)-1,-1,-1):
            if st[i][0]==t: del st[i:]; break
P().feed(open('page.html').read())
vis=[k for k,v in a.items() if v[6] and not v[9] and v[2] and v[3] and v[4] not in('OPTION','OPTGROUP') and k in b]
size={k:(abs(a[k][2]-b[k][2])>1 or abs(a[k][3]-b[k][3])>1) for k in vis}
kids=collections.defaultdict(list); [kids[par.get(k)].append(k) for k in vis]
leaf=[k for k in vis if size[k] and not any(size[c] for c in kids[k])]
print(len(vis),'visible, wrong size:',sum(size.values()),', of these the cause itself:',len(leaf))
c=collections.Counter((a[k][4],a[k][5][:44],f"{a[k][2]:.0f}x{a[k][3]:.0f}->{b[k][2]:.0f}x{b[k][3]:.0f}") for k in leaf)
for x,n in c.most_common(45): print(n,*x)
print('missing',collections.Counter((v[4],v[5][:40]) for k,v in a.items() if v[6] and not v[9] and v[2] and v[3] and v[4] not in('OPTION','OPTGROUP') and k not in b).most_common(12))
