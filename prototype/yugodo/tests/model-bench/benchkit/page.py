"""The report pages, for a reader who is not reading code.

A page is read in layers (benchkit.digest): the verdict and the headline numbers come
first, each step is one line that opens to its numbers, and the charts, the checks and
the raw data are folded under their titles until asked for. A step where something is
over its budget, and checks that didn't pass, start open.

The numbers are told as the scenario's story, step by step (the spec's STEPS), then
what it all costs. Each number sits next to something to hold it against, and opens on
a click to show how it was worked out, the raw file and rows it came from, and the line
of code that measured it. Hashes and IDs stay out of the text; they are in the
click-open details, the technical-details fold, and summary.json.

Colors are Apple's system colors, light and dark following the system, with one accent:
the system's accent color where the browser knows it, else system blue.
"""
import html
import json
import os

from . import core, digest, words

STYLE = """
/* Apple's system colors (iOS / macOS semantic colors). Dark unless the spec's THEME says
   "light" or "auto" (follow the system's appearance). One accent for everything that can
   be pressed or is the main series: the system's own accent color where the browser knows
   it, else system blue. */
:root{color-scheme:dark;--bg:#000000;--card:#1c1c1e;--ink:#ffffff;--ink2:#aeaeb2;--ink3:#8e8e93;--line:#38383a;--grid:#2c2c2e;--tint:#2c2c2e;
--blue:#0a84ff;--s2:#ff9f0a;--good:#30db5b;--bad:#ff6961;--warn:#ffb340;--accent:var(--blue);--on-accent:#ffffff}
:root[data-theme="light"]{color-scheme:light;--bg:#f2f2f7;--card:#ffffff;--ink:#000000;--ink2:#6c6c70;--ink3:#8e8e93;--line:#c6c6c8;--grid:#e5e5ea;--tint:#f2f2f7;
--blue:#007aff;--s2:#ff9500;--good:#248a3d;--bad:#d70015;--warn:#c93400}
@media (prefers-color-scheme:light){:root[data-theme="auto"]{color-scheme:light;--bg:#f2f2f7;--card:#ffffff;--ink:#000000;--ink2:#6c6c70;--ink3:#8e8e93;--line:#c6c6c8;--grid:#e5e5ea;--tint:#f2f2f7;
--blue:#007aff;--s2:#ff9500;--good:#248a3d;--bad:#d70015;--warn:#c93400}}
@supports (color:AccentColor){:root{--accent:AccentColor;--on-accent:AccentColorText}}
:root{--s1:var(--accent);--chip:color-mix(in srgb,var(--accent) 13%,transparent)}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--ink);font:15px/1.6 -apple-system,BlinkMacSystemFont,"PingFang TC","Noto Sans TC",system-ui,sans-serif}
main{max-width:980px;margin:0 auto;padding:28px 16px 72px}
.kicker{font-size:13px;color:var(--ink2);margin:0;letter-spacing:.02em}
h1{font-size:28px;margin:2px 0 6px;letter-spacing:-.01em;line-height:1.25}
h2{font-size:19px;margin:44px 0 6px}
.lead{color:var(--ink2);margin:0 0 6px}
.meta{color:var(--ink2);font-size:14px;margin:2px 0}
.meta b{color:var(--ink);font-weight:600}
.banner{display:flex;gap:12px;align-items:flex-start;border:1px solid var(--line);border-left:4px solid var(--good);background:var(--card);border-radius:10px;padding:14px 16px;margin:20px 0 0}
.banner.bad{border-left-color:var(--bad)}
.banner .icon{font-size:18px;line-height:1.4;font-weight:700}
.banner p{margin:2px 0 0;color:var(--ink2)}
.hint{font-size:13.5px;color:var(--ink2);margin:14px 0 0}
.flow{display:flex;flex-wrap:wrap;gap:6px;align-items:center;margin:8px 0 4px;font-size:14px;color:var(--ink2)}
.flow span{background:var(--tint);border-radius:99px;padding:3px 12px;color:var(--ink)}
.step{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:18px 18px 10px;margin-top:14px}
.step h3{margin:0;font-size:17px;display:flex;align-items:center;gap:10px}
.step h3 .no{display:inline-grid;place-items:center;width:26px;height:26px;border-radius:50%;background:var(--accent);color:var(--on-accent);font-size:14px}
.step .about{color:var(--ink2);margin:6px 0 10px;font-size:14px}
.facts{display:grid;grid-template-columns:minmax(0,1fr) auto minmax(150px,230px);gap:0 16px;align-items:center}
.facts>div{padding:9px 0;border-top:1px solid var(--line)}
.facts .label{font-size:14.5px}
.facts .value{text-align:right}
.scale{display:flex;flex-direction:column;gap:3px;font-size:12px;color:var(--ink3)}
.gauge{height:6px;background:var(--grid);border-radius:3px;overflow:hidden}
.gauge i{display:block;height:100%;background:var(--s1);border-radius:3px}
button.n{font:inherit;-webkit-appearance:none;appearance:none;font-weight:650;font-size:16px;font-variant-numeric:tabular-nums;color:var(--ink);background:var(--chip);border:0;border-radius:6px;
padding:2px 8px;cursor:pointer;border-bottom:1.5px dashed var(--accent);white-space:nowrap}
button.n:hover,button.n[aria-expanded="true"]{outline:2px solid var(--accent)}
button.n.small{font-size:13px;font-weight:600;padding:1px 6px}
.empty{color:var(--ink2);font-size:14px;padding:6px 0 10px}
.parts{margin:6px 0 10px;padding:12px 0 0;border-top:1px solid var(--line)}
.parts h4{margin:0 0 2px;font-size:14.5px}
.parts p{margin:0 0 10px;font-size:13.5px;color:var(--ink2)}
.part{display:grid;grid-template-columns:minmax(110px,200px) 1fr;gap:4px 12px;align-items:center;padding:5px 0}
.part .name{font-size:14px}
.part .row{display:flex;flex-wrap:wrap;align-items:center;gap:6px 8px;min-width:0}
.part .bar{height:14px;background:var(--s1);border-radius:0 4px 4px 0;min-width:2px;flex:none}
.part .bar.other{background:var(--ink3)}
.part .more{font-size:12.5px;color:var(--ink2)}
.charts{display:grid;grid-template-columns:repeat(auto-fit,minmax(300px,1fr));gap:12px}
.card{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:16px}
.chart h3{font-size:15px;margin:0 0 2px}
.chart .sub{font-size:12.5px;color:var(--ink2);margin:0 0 6px}
.chart svg{display:block;width:100%;height:auto;overflow:visible}
.legend{display:flex;gap:14px;font-size:12.5px;color:var(--ink2);margin:2px 0 4px}
.legend i{display:inline-block;width:14px;height:3px;border-radius:2px;vertical-align:middle;margin-right:5px}
.tip{position:fixed;pointer-events:none;background:var(--card);border:1px solid var(--line);border-radius:8px;padding:6px 9px;font-size:12.5px;box-shadow:0 4px 14px rgba(0,0,0,.12);display:none;z-index:5;font-variant-numeric:tabular-nums}
.checks{list-style:none;padding:0;margin:8px 0 0}
.checks li{display:flex;gap:10px;padding:8px 0;border-top:1px solid var(--line)}
.checks li:first-child{border-top:0}
.checks .mark{font-weight:700;width:1.2em;flex:none}
.checks .ok{color:var(--good)}.checks .no{color:var(--bad)}.checks .wn{color:var(--warn)}
.checks small{display:block;color:var(--ink2)}
.files a,.pop a{color:var(--accent);text-decoration:none}.files a:hover,.pop a:hover{text-decoration:underline}
.files{font-size:14px}
pre{background:var(--tint);border-radius:8px;padding:10px 12px;overflow-x:auto;font-size:12.5px}
details.tech summary{cursor:pointer;color:var(--ink2);font-size:13.5px}
details.tech dl{font-size:13px}
.pop{position:absolute;z-index:10;width:min(420px,calc(100vw - 32px));background:var(--card);border:1px solid var(--line);border-radius:12px;
box-shadow:0 10px 30px rgba(0,0,0,.18);padding:14px 16px;display:none;font-size:13.5px}
.pop .head{display:flex;justify-content:space-between;gap:10px;align-items:baseline;margin-bottom:6px}
.pop .head b{font-size:15px}
.pop .head .v{font-size:18px;font-weight:700;font-variant-numeric:tabular-nums;margin-left:8px}
.pop .x{font:inherit;font-size:20px;line-height:1;border:0;background:none;color:var(--ink2);cursor:pointer;padding:0 2px}
.pop dl{margin:0;display:grid;grid-template-columns:auto 1fr;gap:6px 12px}
.pop dt{color:var(--ink2);white-space:nowrap}
.pop dd{margin:0;word-break:break-word}
.pop dd a{font-family:ui-monospace,Menlo,monospace;font-size:12px}
table.cmp{border-collapse:collapse;width:100%;font-size:14px}
table.cmp th,table.cmp td{text-align:left;padding:8px 6px;border-top:1px solid var(--line);vertical-align:middle}
table.cmp th{font-size:12.5px;color:var(--ink2);font-weight:600;border-top:0}
table.cmp td.v{text-align:right}
.range{display:block;font-size:11.5px;color:var(--ink3);margin-top:3px;white-space:nowrap}
.better{color:var(--good);font-weight:650}.worse{color:var(--bad);font-weight:650}.unsure{color:var(--warn);font-weight:650}.same{color:var(--ink2)}
.runs{display:grid;grid-template-columns:repeat(auto-fit,minmax(260px,1fr));gap:10px;margin-top:14px}
.runs .card p{margin:2px 0;font-size:14px;color:var(--ink2)}
.runs .card b{color:var(--ink)}
.tiles{display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:10px;margin-top:16px}
.tile{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:12px 14px;display:flex;flex-direction:column;align-items:flex-start;gap:5px}
.tile .label{font-size:13px;color:var(--ink2)}
.tile button.n{font-size:20px}
.tile .size{font-size:12px;color:var(--ink3);min-height:1em}
.findings{margin:14px 0 0;padding-left:1.25em;font-size:14.5px}
.findings li{margin:2px 0}
.tools{display:flex;justify-content:flex-end;margin-top:10px}
.headrow{display:flex;align-items:flex-end;justify-content:space-between;gap:12px}
.headrow button.all{margin-bottom:8px;flex:none}
.more{margin-top:40px}
button.all{font:inherit;font-size:13px;-webkit-appearance:none;appearance:none;color:var(--accent);background:none;border:1px solid var(--line);border-radius:99px;padding:3px 12px;cursor:pointer}
details.step,details.fold{padding:14px 18px}
details.step[open]{padding-bottom:10px}
details.fold{background:var(--card);border:1px solid var(--line);border-radius:12px;margin-top:14px}
details.step>summary,details.fold>summary{display:grid;grid-template-columns:minmax(0,1fr) auto auto;align-items:center;gap:6px 10px;cursor:pointer;list-style:none}
details.step>summary::-webkit-details-marker,details.fold>summary::-webkit-details-marker{display:none}
details.step>summary::after,details.fold>summary::after{content:"";grid-column:3;width:7px;height:7px;margin:0 4px 3px 6px;border-right:2px solid var(--ink3);border-bottom:2px solid var(--ink3);transform:rotate(45deg)}
details.step[open]>summary::after,details.fold[open]>summary::after{transform:rotate(-135deg);margin-bottom:-3px}
details.fold>summary h2{margin:0;font-size:17px}
details.fold>.lead{margin-top:8px}
details.fold .charts{margin-top:10px}
details.fold .card{background:var(--tint);border:0}
.key{font-weight:650;font-variant-numeric:tabular-nums;text-align:right}
.key small,.count{font-weight:400;font-size:13px;color:var(--ink2)}
.key small{margin-right:8px}
details.rest>summary{cursor:pointer;color:var(--ink2);font-size:13.5px;padding:8px 0 4px}
@media (max-width:640px){
 details.step>summary{grid-template-columns:minmax(0,1fr) auto}
 details.step>summary::after{grid-column:2;grid-row:1}
 .key{grid-column:1;grid-row:2;text-align:left;margin-left:36px}
 .facts{grid-template-columns:minmax(0,1fr) auto}
 .facts .scale{grid-column:1/-1;border-top:0;padding-top:0}
 .part{grid-template-columns:1fr}
 h1{font-size:23px}
 .pop{position:fixed;left:8px!important;right:8px;bottom:8px;top:auto!important;width:auto;max-height:70vh;overflow:auto}
}
"""

SCRIPT = """
const SAY=JSON.parse(document.getElementById('words').textContent),tip=document.querySelector('.tip');
function niceMax(v){if(v<=0)return 1;const p=Math.pow(10,Math.floor(Math.log10(v)));for(const m of [1,1.2,1.5,2,2.5,3,4,5,6,8,10])if(m*p>=v)return m*p;return 10*p}
function tick(v){return String(Number(v.toFixed(2)))}
function fmt(v){return Math.abs(v)>=100?v.toFixed(0):Math.abs(v)>=10?v.toFixed(1):v.toFixed(2)}
document.querySelectorAll('.chart[data-chart]').forEach(el=>{
  const c=JSON.parse(el.dataset.chart),W=480,H=190,L=44,R=12,T=10,B=26,NS='http://www.w3.org/2000/svg';
  const xs=c.series.flatMap(s=>s.points.map(p=>p[0])),ys=c.series.flatMap(s=>s.points.map(p=>p[1]));
  if(!xs.length){el.insertAdjacentHTML('beforeend','<p class="sub">'+SAY.no_data+'</p>');return}
  const x1=Math.max(...xs,1),y1=niceMax(Math.max(...ys,c.ref||0)*1.05);
  const X=v=>L+(W-L-R)*v/x1,Y=v=>T+(H-T-B)*(1-v/y1);
  const svg=document.createElementNS(NS,'svg');svg.setAttribute('viewBox',`0 0 ${W} ${H}`);svg.setAttribute('role','img');svg.setAttribute('aria-label',c.title);
  let g='';
  for(let i=0;i<=4;i++){const v=y1*i/4;g+=`<line x1="${L}" x2="${W-R}" y1="${Y(v)}" y2="${Y(v)}" stroke="var(--grid)"/><text x="${L-6}" y="${Y(v)+4}" text-anchor="end" font-size="11" fill="var(--ink3)">${tick(v)}</text>`}
  const step=x1>40?10:5;for(let s=0;s<=x1;s+=step)g+=`<text x="${X(s)}" y="${H-8}" text-anchor="middle" font-size="11" fill="var(--ink3)">${SAY.seconds.replace('{s}',s)}</text>`;
  if(c.ref){g+=`<line x1="${L}" x2="${W-R}" y1="${Y(c.ref)}" y2="${Y(c.ref)}" stroke="var(--ink3)" stroke-dasharray="4 4"/><text x="${W-R}" y="${Y(c.ref)-5}" text-anchor="end" font-size="11" fill="var(--ink2)">${c.refLabel}</text>`}
  for(const s of c.series){const d=s.points.map((p,i)=>(i?'L':'M')+X(p[0]).toFixed(1)+' '+Y(p[1]).toFixed(1)).join('');g+=`<path d="${d}" fill="none" stroke="var(${s.color})" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/>`}
  g+=`<line class="cross" x1="0" x2="0" y1="${T}" y2="${H-B}" stroke="var(--ink3)" visibility="hidden"/>`;
  for(const s of c.series)g+=`<circle class="dot" r="4" fill="var(${s.color})" stroke="var(--card)" stroke-width="2" visibility="hidden"/>`;
  g+=`<rect x="${L}" y="${T}" width="${W-L-R}" height="${H-T-B}" fill="transparent"/>`;
  svg.innerHTML=g;el.appendChild(svg);
  const cross=svg.querySelector('.cross'),dots=[...svg.querySelectorAll('.dot')];
  const near=(pts,xv)=>pts.reduce((a,p)=>Math.abs(p[0]-xv)<Math.abs(a[0]-xv)?p:a);
  svg.addEventListener('pointermove',ev=>{const r=svg.getBoundingClientRect(),xv=((ev.clientX-r.left)*W/r.width-L)/(W-L-R)*x1;
    let rows=`<b>${SAY.at_second.replace('{s}',Math.floor(near(c.series[0].points,xv)[0]))}</b>`;
    c.series.forEach((s,i)=>{const p=near(s.points,xv);dots[i].setAttribute('cx',X(p[0]));dots[i].setAttribute('cy',Y(p[1]));dots[i].setAttribute('visibility','visible');
      cross.setAttribute('x1',X(p[0]));cross.setAttribute('x2',X(p[0]));rows+=`<br>${s.name}: <b>${fmt(p[1])}</b> ${c.unit}`});
    cross.setAttribute('visibility','visible');tip.innerHTML=rows;tip.style.display='block';
    tip.style.left=Math.min(ev.clientX+14,innerWidth-180)+'px';tip.style.top=(ev.clientY+14)+'px'});
  svg.addEventListener('pointerleave',()=>{tip.style.display='none';cross.setAttribute('visibility','hidden');dots.forEach(d=>d.setAttribute('visibility','hidden'))});
});
const D=JSON.parse(document.getElementById('details').textContent),pop=document.querySelector('.pop');let opened=null;
function closePop(){pop.style.display='none';if(opened){opened.setAttribute('aria-expanded','false');opened.focus({preventScroll:true});opened=null}}
function openPop(b){const d=D[b.dataset.k];if(!d)return;if(opened)opened.setAttribute('aria-expanded','false');
  pop.innerHTML=`<div class="head"><div><b>${d.name}</b><span class="v">${d.value}</span></div><button type="button" class="x" aria-label="${SAY.close}">×</button></div><dl>${d.rows}</dl>`;
  pop.style.display='block';const r=b.getBoundingClientRect();
  pop.style.top=(r.bottom+scrollY+8)+'px';pop.style.left=Math.max(16,Math.min(r.left+scrollX,scrollX+innerWidth-pop.offsetWidth-16))+'px';
  b.setAttribute('aria-expanded','true');opened=b;pop.querySelector('.x').focus({preventScroll:true})}
document.addEventListener('click',ev=>{const b=ev.target.closest('button.n');if(b){b===opened?closePop():openPop(b);return}
  if(ev.target.closest('.x')||!ev.target.closest('.pop'))closePop()});
document.addEventListener('keydown',ev=>{if(ev.key==='Escape')closePop()});
const folds=[...document.querySelectorAll('details.step,details.fold,details.rest')],all=document.querySelector('button.all');
function setAll(o){folds.forEach(d=>{d.open=o});if(all)all.textContent=o?SAY.close_all:SAY.open_all}
if(all)all.addEventListener('click',()=>setAll(!folds.every(d=>d.open)));
addEventListener('beforeprint',()=>setAll(true));
"""


def e(text):
    return html.escape(str(text))


# MARK: What a number opens to

class Details:
    """Collects what each number opens to; `chip` gives the number as a button."""

    def __init__(self, spec, repo, page_folder):
        self.spec, self.repo, self.page_folder = spec, repo, page_folder
        self.w = words.of(spec)
        self.items = {}
        self.metric_by_key = {m["key"]: m for m in spec.METRICS}

    def code(self, run, probe):
        """Links to the lines of code a probe is at; nothing for a probe that isn't in
        the program's code (a receiver, a system tool)."""
        sites = []
        for p in run["meta"].get("probes", []):
            if p["id"] == probe:
                sites = p["sites"]
        out = []
        for site in sites:
            path = site.rsplit(":", 1)[0] if ":" in site else site
            href = os.path.relpath(os.path.join(self.repo, path), self.page_folder)
            out.append(f'<a href="{e(href)}">{e(site)}</a>')
        return "<br>".join(out)

    def where(self, run, probe):
        """A probe's sentence and, under it, where it is in the code when it is in the code."""
        return "<br>".join(x for x in (e(self.spec.PROBES.get(probe, "")), self.code(run, probe)) if x) or "—"

    def raw(self, run, text):
        text = e(text)
        for name in sorted(run["tables"], key=len, reverse=True):
            file = name + ".csv"
            href = os.path.relpath(os.path.join(run["folder"], file), self.page_folder)
            text = text.replace(file, f'<a href="{e(href)}">{file}</a>')
        return text

    def metric(self, key, run, summary, prefix="", label=None, small=False):
        m, w = self.metric_by_key[key], self.w
        value = summary["metrics"].get(key)
        trace = summary["trace"].get(key, {})
        rows = [(w("what_it_is"), e(m.get("explain", ""))), (w("how_worked_out"), e(m.get("formula", ""))),
                (w("raw_data"), f'{self.raw(run, m.get("source", trace.get("file", "")))}<br>{e(trace.get("rows", ""))}'),
                (w("measured_at"), self.where(run, m.get("probe")))]
        return self.chip(prefix + key, label or m["name"], core.fmt(value, m), rows, "small" if small else "")

    def chip(self, key, name, value, rows, cls=""):
        self.items[key] = {"name": name, "value": value, "rows": "".join(f"<dt>{e(k)}</dt><dd>{v}</dd>" for k, v in rows)}
        classes = f"n {cls}".strip()
        return f'<button type="button" class="{classes}" data-k="{e(key)}" aria-haspopup="dialog">{e(value)}</button>'

    def script(self):
        w = self.w
        said = {"no_data": w("js_no_data"), "seconds": w("js_seconds"), "at_second": w("js_at_second"), "close": w("js_close"),
                "open_all": w("open_all"), "close_all": w("close_all")}
        return "".join(f'<script type="application/json" id="{name}">{json.dumps(data, ensure_ascii=False).replace("</", "<" + chr(92) + "/")}</script>'
                       for name, data in (("details", self.items), ("words", said)))


# MARK: The page's pieces

def page(title, body, details):
    theme = core.opt(details.spec, "THEME", "dark")
    if theme not in ("dark", "light", "auto"):
        raise ValueError(f'THEME must be "dark", "light" or "auto", not {theme!r}')
    return f"""<!doctype html>
<html lang="{details.w.lang}" data-theme="{theme}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{e(title)}</title><style>{STYLE}</style></head>
<body><main>{body}</main><div class="tip"></div><div class="pop" role="dialog" aria-label="{e(details.w("pop_label"))}"></div>
{details.script()}<script>{SCRIPT}</script></body></html>
"""


def scale(value, ref, w):
    """Something to hold a number against, so it has a size: out of a most, a share of a
    budget, or how many of some unit it comes to."""
    if not ref or value is None:
        return '<div class="scale"></div>'
    note = e(core.size_words(value, ref, w))
    if ref[0] == "times":
        return f'<div class="scale"><span>{note}</span></div>'
    share = max(0.0, min(value / ref[1], 1.0))
    return f'<div class="scale"><div class="gauge"><i style="width:{100 * share:.1f}%"></i></div><span>{note}</span></div>'


def about(step, key, scenario):
    text = step.get("about", "")
    if callable(text):
        return text(key, scenario)
    if isinstance(text, dict):
        return text.get(key, text.get(None, ""))
    return text


def chart(c):
    colors = ["--s1", "--s2"]
    data = {"title": c["title"], "unit": c.get("unit", ""), "ref": c.get("ref"), "refLabel": c.get("ref_label", ""),
            "series": [{**s, "color": colors[i % len(colors)]} for i, s in enumerate(c["series"])]}
    legend = "" if len(c["series"]) < 2 else '<div class="legend">' + "".join(
        f'<span><i style="background:var({colors[i % 2]})"></i>{e(s["name"])}</span>' for i, s in enumerate(c["series"])) + "</div>"
    return f'<div class="card chart" data-chart="{e(json.dumps(data))}"><h3>{e(c["title"])}</h3><p class="sub">{e(c.get("sub", ""))}</p>{legend}</div>'


def breakdown(run, summary, details, step):
    b = summary["breakdowns"].get(step["title"])
    if not b:
        return ""
    w = details.w
    spec_b = step["breakdown"]
    unit = spec_b.get("unit", "")
    top = max((p["mean"] for p in b["parts"]), default=1) or 1
    title = spec_b.get("title", w("parts_title")).format(total=f"{b['total']:.2f} {unit}")
    out = [f'<div class="parts"><h4>{e(title)}</h4><p>{e(spec_b.get("about", w("parts_about")))}</p>']
    for p in b["parts"]:
        other = p.get("other")
        mean = details.chip(f"part:{step['title']}:{p['label']}", p["label"], f"{p['mean']:.2f} {unit}", [
            (w("what_it_is"), e(details.spec.PROBES.get(p["probe"], ""))),
            (w("how_worked_out"), e(w("formula_other" if other else "formula_part"))),
            (w("share_of_whole"), f"{100 * p['mean'] / (b['total'] or 1):.0f}%"),
            (w("raw_data"), f'{details.raw(run, b["file"])}: {e(p["column"])}<br>{e(b["rows"])}'),
            (w("measured_at"), details.code(run, p["probe"]) or "—"),
        ], cls="small")
        more = ""
        if p.get("metrics"):
            said = p.get("metric_words", [w("typical"), w("slowest5")])
            more = '<span class="more">' + e(w("sep")).join(
                f'{e(x)} {details.metric(k, run, summary, small=True, label=w("paren", label=p["label"], words=x))}' for x, k in zip(said, p["metrics"])) + "</span>"
        width = 55 * p["mean"] / top
        out.append(f'<div class="part"><div class="name">{e(p["label"])}</div><div class="row"><div class="bar{" other" if other else ""}" '
                   f'style="width:{width:.2f}%"></div>{mean}{more}</div></div>')
    out.append("</div>")
    return "".join(out)


def checks_list(summary, w):
    items = []
    for c in summary["checks"]:
        if c["ok"]:
            mark, cls = "✓", "ok"
        elif c["severity"] == "fail":
            mark, cls = "✕", "no"
        else:
            mark, cls = "!", "wn"
        found = w("check_found", need=w("required" if c["severity"] == "fail" else "note"), detail=c["detail"])
        items.append(f'<li><span class="mark {cls}" aria-hidden="true">{mark}</span><div>{e(c["what"])}<small>{e(found)}</small></div></li>')
    return '<ul class="checks">' + "".join(items) + "</ul>"


def version_line(run, repo, spec):
    """Which code was measured: the commit's message. For a program that isn't built from
    this repository (measured from outside), its name and version; nothing when the run
    says neither."""
    w = words.of(spec)
    git = run["host"].get("git", {})
    if git.get("sha") or git.get("subject"):
        return e(w("version", subject=core.commit_subject(run, repo, w)) + (w("version_dirty") if git.get("dirty") else ""))
    name = core.subject(run, spec)
    return e(w("measured_subject", subject=name)) if name else ""


def device_line(run, spec):
    if hasattr(spec, "describe_device"):
        return spec.describe_device(run)
    device = run["meta"].get("device", {})
    return words.of(spec)("sep").join(str(v) for v in (device.get("name"), device.get("os")) if v) or "?"


def default_files(w):
    return {"meta.json": w("file_meta"), "host.json": w("file_host"), "summary.json": w("file_summary"),
            "console.log": w("file_console"), "source.patch": w("file_patch")}


def is_report(name):
    """The page and its short text, in any language: what a run folder's file list leaves out."""
    return name.startswith("report") and name.endswith((".html", ".md"))


def fold(title, count, body, opened=False):
    """A section under its title, shut until asked for (or open when it has something to say)."""
    return (f'<details class="fold"{" open" if opened else ""}><summary><h2>{e(title)}</h2><span class="count">{e(count)}</span></summary>'
            f'{body}</details>')


def all_button(w):
    return f'<button type="button" class="all">{e(w("open_all"))}</button>'


# MARK: One run

def run_page(run, summary, spec, repo, layers=None):
    """One run's page. `layers` is digest.digest's result for it (worked out here when not given)."""
    layers = layers or digest.digest(run, summary, spec, repo)
    meta, host = run["meta"], run["host"]
    folder = run["folder"]
    details = Details(spec, repo, folder)
    w = details.w
    key = summary["scenario"]
    scenario = spec.SCENARIOS.get(key, {"title": key, "about": ""})
    m = summary["metrics"]
    failed = [c for c in summary["checks"] if not c["ok"] and c["severity"] == "fail"]
    warned = [c for c in summary["checks"] if not c["ok"] and c["severity"] == "warn"]
    seconds = meta.get("measure_s", 0)
    version = version_line(run, repo, spec)

    # First: can it be trusted, the headline numbers, what stands out.
    out = [f"""<p class="kicker">{e(core.opt(spec, 'TITLE', w('report_title')))}</p><h1>{e(scenario['title'])}</h1>
<p class="lead">{e(scenario.get('about', ''))}</p>
<p class="meta"><b>{e(core.when(run, w))}</b>{e(w('sep'))}{e(device_line(run, spec))}{e(w('sep'))}{e(w('measured_line', s=seconds, w=meta.get('warmup_s', 0)))}</p>
{f'<p class="meta">{version}</p>' if version else ''}"""]
    if failed:
        out.append(f'<div class="banner bad"><span class="icon" aria-hidden="true">✕</span><div><b>{e(w("bad_title"))}</b>'
                   f'<p>{e(w("join").join(w("bad_item", what=c["what"], detail=c["detail"]) for c in failed) + w("bad_tail"))}</p></div></div>')
    else:
        note = w("join").join(c["detail"] for c in warned)
        out.append(f'<div class="banner"><span class="icon" aria-hidden="true">✓</span><div><b>{e(w("good_title"))}</b>'
                   f'<p>{e(w("good_text") + (w("good_note", note=note) if note else ""))}</p></div></div>')
    out.append('<div class="tiles">' + "".join(
        f'<div class="tile"><span class="label">{e(n["label"])}</span>{details.metric(n["key"], run, summary, label=n["label"])}'
        f'<span class="size">{e(n["size"])}</span></div>' for n in layers["headline"]) + "</div>")
    if layers["findings"]:
        out.append('<ul class="findings">' + "".join(f"<li>{e(f)}</li>" for f in layers["findings"]) + "</ul>")
    out.append(f'<p class="hint">{e(w("hint_run"))}{e(w("hint_steps"))}</p>')

    # Then the story, a line a step; a step opens to its numbers.
    out.append(f'<div class="headrow"><h2>{e(w("story_title", s=seconds))}</h2>{all_button(w)}</div>'
               f'<p class="lead">{e(core.opt(spec, "STORY_INTRO", w("story_intro")))}</p>')
    for step, layer in zip(spec.STEPS, layers["steps"]):
        if step.get("cost"):
            out.append(f"<h2>{e(step.get('heading', w('cost_heading')))}</h2>")
        first = layer["facts"][0] if layer["facts"] else None
        shown = f'<span class="key"><small>{e(first["label"])}</small>{e(first["value"])}</span>' if first else ""
        out.append(f'<details class="step"{" open" if layer["over"] else ""}><summary><h3><span class="no">{layer["n"]}</span>{e(step["title"])}</h3>{shown}</summary>'
                   f'<p class="about">{e(about(step, key, scenario))}</p>')
        if step.get("skip") and step["skip"](key, scenario):
            out.append("</details>")
            continue
        out.append('<div class="facts">')
        for label, mkey, ref in step["facts"]:
            if m.get(mkey) is None and summary["trace"].get(mkey) is None:
                continue
            out.append(f'<div class="label">{e(label)}</div><div class="value">{details.metric(mkey, run, summary, label=label)}</div>{scale(m.get(mkey), ref, w)}')
        out.append("</div>")
        if step.get("breakdown"):
            out.append(breakdown(run, summary, details, step))
        out.append("</details>")

    # Then what is there for whoever wants it: charts, the checks, the conditions and raw files.
    out.append('<div class="more">')
    if summary["series"]:
        out.append(fold(w("charts_title"), w("n_charts", n=len(summary["series"])),
                        f'<p class="lead">{e(w("charts_lead"))}</p><div class="charts">' + "".join(chart(c) for c in summary["series"]) + "</div>"))
    unmet = len(failed) + len(warned)
    count = w("checks_some", bad=unmet, n=len(summary["checks"])) if unmet else w("checks_all_ok", n=len(summary["checks"]))
    out.append(fold(w("trust_title"), count, f'<p class="lead">{e(w("trust_lead"))}</p>{checks_list(summary, w)}', opened=bool(unmet)))

    explain = {**default_files(w), **core.opt(spec, "FILES", {})}
    files = [f for f in sorted(os.listdir(folder)) if not is_report(f) and not f.startswith(".")]
    conditions = spec.conditions(run) if hasattr(spec, "conditions") else []
    git = host.get("git", {})
    rel = os.path.relpath(folder, repo)
    commit = f"<dt>commit</dt><dd>{e(git['sha'])}{e(w('plus_patch')) if git.get('dirty') else ''}</dd>" if git.get("sha") else ""
    out.append(fold(w("conditions_title"), w("n_files", n=len(files)), f"""<div class="charts"><div class="card files"><h3 style="margin:0 0 6px;font-size:15px">{e(w('conditions'))}</h3>
<p>{'<br>'.join(e(c) for c in conditions) or '—'}</p></div>
<div class="card files"><h3 style="margin:0 0 6px;font-size:15px">{e(w('raw_beside'))}</h3>
<p>{'<br>'.join(f'<a href="{e(f)}">{e(f)}</a>　<span style="color:var(--ink2)">{e(explain.get(f, ""))}</span>' for f in files)}</p></div></div>
<details class="tech" style="margin-top:12px"><summary>{e(w('tech_summary'))}</summary>
<p class="files">{e(w('regenerate'))}</p><pre>{e(core.opt(spec, 'REPORT_COMMAND', 'python3 -I <bench.py> report {run}').format(run=rel))}</pre>
<dl>{commit}
<dt>{e(w('standard_version'))}</dt><dd>{e(summary['spec'])} (bench_spec.py sha256 {e(summary['spec_sha256'])})</dd>
<dt>{e(w('window'))}</dt><dd>{e(w('window_value', a=summary['window']['start_ms'], b=summary['window']['end_ms']))}</dd>
<dt>{e(w('settings'))}</dt><dd>{e(json.dumps(meta.get('settings', {}), ensure_ascii=False))}</dd></dl></details>"""))
    out.append("</div>")
    return page(f"{scenario['title']}{w('sep')}{core.when(run, w)}", "".join(out), details)


# MARK: Two sides

def tolerance_words(metric, repeated, w):
    rel, ab = metric.get("tol_rel", 0), metric.get("tol_abs", 0)
    parts = []
    if rel:
        parts.append(f"{rel * 100:.0f}%")
    if ab:
        parts.append(f"{ab:g} {metric.get('unit', '')}".strip())
    said = w("tolerance", way=w("lower_better" if metric.get("better") == "lower" else "higher_better"), parts=w("and").join(parts) or "0")
    return said + (w("tolerance_repeated") if repeated else "")


def side_value(details, key, side, value, span, prefix, label):
    """A side's number as a button: the run's own when the side is one run; else the
    middle one of its runs with the lowest and highest under it, opening to each run's
    number and report."""
    if len(side) == 1:
        return details.metric(key, side[0][0], side[0][1], prefix=prefix, label=label)
    metric, w = details.metric_by_key[key], details.w
    each = []
    for i, (run, summary) in enumerate(side):
        report = os.path.relpath(os.path.join(run["folder"], core.report_name(details.spec)), details.page_folder)
        each.append(w("nth_value", link=f'<a href="{e(report)}">{e(w("nth", n=i + 1))}</a>', when=e(core.when(run, w)),
                      value=e(core.fmt(summary["metrics"].get(key), metric))))
    rows = [(w("what_it_is"), e(metric.get("explain", ""))),
            (w("how_worked_out"), e(w("median_how", n=len(side), formula=metric.get("formula", "")))),
            (w("each_run"), "<br>".join(each))]
    lo, hi = (core.fmt(x, metric) for x in span) if span else ("", "")
    spread = f'<span class="range">{e(w("range", lo=lo, hi=hi))}</span>' if lo != hi else ""
    return details.chip(prefix + key, label, core.fmt(value, metric), rows) + spread


def compare_page(result, spec, repo, page_folder):
    """The page for core.compare's result: before and after, or one thing against another."""
    details = Details(spec, repo, page_folder)
    w = details.w
    label_a, label_b = result["labels"]
    versus = result["versus"]
    repeated = len(result["a"]) > 1 or len(result["b"]) > 1
    out = [f'<p class="kicker">{e(core.opt(spec, "TITLE", w("report_title")))}</p><h1>{e(core.compare_title(result, spec))}</h1><div class="runs">']
    for label, side in ((label_a, result["a"]), (label_b, result["b"])):
        first = side[0][0]
        links = []
        for i, (run, summary) in enumerate(side):
            report = os.path.relpath(os.path.join(run["folder"], core.report_name(spec)), page_folder)
            links.append(f'<a href="{e(report)}" style="color:var(--accent)">{e(w("full_report") if len(side) == 1 else w("nth_report", n=i + 1))}</a>')
        times = w("n_runs", n=len(side)) if len(side) > 1 else ""
        version = version_line(first, repo, spec)
        out.append(f'<div class="card"><p><b>{e(label)}</b>{e(w("sep"))}{e(core.when(first, w))}{e(times)}</p><p>{e(device_line(first, spec))}</p>'
                   f'{f"<p>{version}</p>" if version else ""}<p>{"　".join(links)}</p></div>')
    out.append("</div>")

    if result["ok"]:
        how = w("how_repeated") if repeated else w("vs_how_single" if versus else "how_single")
        out.append(f'<div class="banner"><span class="icon" aria-hidden="true">✓</span><div><b>{e(w("can_compare", counts=core.result_words(result, spec)))}</b>'
                   f'<p>{e(how)}</p></div></div>')
    else:
        out.append(f'<div class="banner bad"><span class="icon" aria-hidden="true">✕</span><div><b>{e(w("cannot_compare"))}</b>'
                   f'<p>{e(w("join").join(result["why"]) + w("only_reference"))}</p></div></div>')
    if result["left_out"]:
        left = w("list_sep").join(w("left_item", label=label, when=core.when(run, w)) for label, run in result["left_out"])
        out.append(f'<p class="hint">{e(w("left_out", runs=left))}</p>')
    out.append(f'<p class="hint">{e(w("hint_compare"))}</p><div class="tools">{all_button(w)}</div>')

    verdict_head = w("vs_change", a=label_a, b=label_b) if versus else w("change")

    def table(rows):
        """Rows of one step as a table; nothing for no rows."""
        if not rows:
            return ""
        lines = [f'<table class="cmp"><thead><tr><th>{e(w("item"))}</th><th style="text-align:right">{e(label_a)}</th>'
                 f'<th style="text-align:right">{e(label_b)}</th><th>{e(verdict_head)}</th></tr></thead><tbody>']
        for row in rows:
            key, label = row["key"], row["label"]
            metric = details.metric_by_key[key]
            name = w("vs_change_of", label=label, a=label_a, b=label_b) if versus else w("change_of", label=label)
            verdict = e(row["words"]) if not metric.get("better") else details.chip(
                f"chg:{key}", name, row["words"], [(w("how_judged"), e(tolerance_words(metric, repeated, w)))], cls="small")
            cells = [side_value(details, key, result[x], row[x], row[x + "_range"], x + ":", w("side_label", side=said, label=label))
                     for x, said in (("a", label_a), ("b", label_b))]
            lines.append(f'<tr><td>{e(label)}</td><td class="v">{cells[0]}</td><td class="v">{cells[1]}</td><td class="{row["cls"]}">{verdict}</td></tr>')
        return "".join(lines) + "</tbody></table>"

    # What moved is shown; what stayed about the same waits under one line.
    for i, step in enumerate(result["steps"]):
        moved = [row for row in step["rows"] if row["cls"] != "same"]
        rest = [row for row in step["rows"] if row["cls"] == "same"]
        out.append(f'<section class="step"><h3><span class="no">{i + 1}</span>{e(step["title"])}</h3>{table(moved)}')
        if rest:
            out.append(f'<details class="rest"><summary>{e(w("rest_rows", n=len(rest)))}</summary>{table(rest)}</details>')
        out.append("</section>")
    return page(core.compare_title(result, spec), "".join(out), details)
