import json,sys,os
from PIL import Image,ImageDraw,ImageFont
out=sys.argv[1]; tags=sys.argv[2].split(','); dest=sys.argv[3]
font=ImageFont.truetype('msjh.ttc',22); small=ImageFont.truetype('msjh.ttc',17)
ZH={'wood':'木地板','wood_dark':'深色木','fabric':'布','leather':'皮','metal_painted':'烤漆金屬','concrete':'混凝土','plaster':'牆（塗裝）','marble':'大理石','rubber':'橡膠','carpet':'地毯'}
rows=[json.load(open(os.path.join(out,t,'bands.json'),encoding='utf-8')) for t in tags]
only=sys.argv[4].split(',') if len(sys.argv)>4 else None
mats=[r['material'] for r in rows[-1] if not only or r['material'] in only]
S=320; G=12; head=40; lab=56
cols=len(tags)+2
W=cols*(S+G)+G; H=head+len(mats)*(S+lab+G)+G
img=Image.new('RGB',(W,H),(250,250,248)); d=ImageDraw.Draw(img)
names={'before':'修改前','after':'修改後','now':'現在'}
heads=[names.get(t,t) for t in tags]+['真實掃描 1','真實掃描 2']
for i,h in enumerate(heads): d.text((G+i*(S+G),8),h,fill=(20,20,20),font=font)
for j,m in enumerate(mats):
  y=head+j*(S+lab+G)
  for i,t in enumerate(tags):
    r=[x for x in rows[i] if x['material']==m]
    if not r: continue
    r=r[0]; img.paste(Image.open(os.path.join(out,t,m+'.png')).convert('RGB'),(G+i*(S+G),y+lab))
    g=r['grade'] or '—'; c={'優秀':(20,130,60),'合格':(180,120,0),'不合格':(190,30,30)}.get(g,(80,80,80))
    d.text((G+i*(S+G),y+4),f"{ZH.get(m,m)}  {g}",fill=c,font=font)
    d.text((G+i*(S+G),y+32),f"畫面寬 {r['swatch_mm']/10:.0f} cm（最近 {r['nearest_m']:.1f} m）",fill=(90,90,90),font=small)
  r=[x for x in rows[-1] if x['material']==m][0]
  for k,n in enumerate(r['scans'][:2]):
    x=G+(len(tags)+k)*(S+G)
    img.paste(Image.open(os.path.join(out,'scan',f"{m}__{n}.png")).convert('RGB'),(x,y+lab))
    d.text((x,y+8),n,fill=(60,60,60),font=small)
img.save(dest); print(dest,img.size)
