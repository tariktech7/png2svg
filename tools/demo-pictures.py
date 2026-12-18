# Draws the demo pictures for screenshots: balloon.png (a flat badge) and
# lake.jpg (a photo-like landscape). Both are made here from nothing, so the
# screenshots show no picture of anyone else.
# python tools\demo-pictures.py <output folder>
import numpy as np, sys
from PIL import Image, ImageDraw, ImageFont, ImageFilter
out=sys.argv[1]
# ---- badge: own design, 4 flat colours, no club, no flag
S=2048; k=S/512
W=(255,255,255); NAVY=(29,53,87); SKY=(142,202,230); ORA=(244,140,46)
im=Image.new("RGB",(S,S),W); d=ImageDraw.Draw(im)
c=S/2
def circ(r,f): d.ellipse([c-r,c-r,c+r,c+r],fill=f)
circ(240*k,NAVY); circ(222*k,W); circ(210*k,SKY)
# clouds
for cx,cy,r in [(150,300,26),(178,292,32),(206,302,24),(330,215,20),(352,208,26),(374,216,19)]:
    circ_=lambda x,y,rr: d.ellipse([(x-rr)*k,(y-rr)*k,(x+rr)*k,(y+rr)*k],fill=W)
    circ_(cx,cy,r)
d.rectangle([126*k,300*k,230*k,326*k],fill=W); d.rectangle([310*k,214*k,393*k,234*k],fill=W)
# balloon
bx,by,br=256,168,74
d.ellipse([(bx-br)*k,(by-br)*k,(bx+br)*k,(by+br)*k],fill=ORA)
d.polygon([((bx-71)*k,(by+20)*k),((bx+71)*k,(by+20)*k),((bx+20)*k,(by+120)*k),((bx-20)*k,(by+120)*k)],fill=ORA)
for off in (-40,0,40):
    d.ellipse([(bx+off-13)*k,(by-br+2)*k,(bx+off+13)*k,(by+105)*k],fill=W) if off==0 else None
d.ellipse([(bx-30)*k,(by-br+4)*k,(bx+30)*k,(by+110)*k],outline=W,width=int(9*k))
d.line([((bx-18)*k,(by+120)*k),((bx-12)*k,(by+140)*k)],fill=NAVY,width=int(4*k))
d.line([((bx+18)*k,(by+120)*k),((bx+12)*k,(by+140)*k)],fill=NAVY,width=int(4*k))
d.rounded_rectangle([(bx-16)*k,(by+138)*k,(bx+16)*k,(by+160)*k],radius=int(4*k),fill=NAVY)
f1=ImageFont.truetype(r"C:\Windows\Fonts\arialbd.ttf",int(72*k)); f2=ImageFont.truetype(r"C:\Windows\Fonts\arial.ttf",int(26*k))
d.text((c,388*k),"png2svg",font=f1,fill=NAVY,anchor="mm")
im.resize((512,512),Image.BOX).save(out+r"\balloon.png")
# ---- photo-like landscape, generated here (no outside picture)
rng=np.random.default_rng(7); H,Wd=1000,1600
def fbm(h,w,oct=6,seed=0):
    g=np.random.default_rng(seed); acc=np.zeros((h,w)); amp=1; tot=0
    for o in range(oct):
        n=2**(o+2); small=g.random((n,int(n*w/h)+2))
        acc+=amp*np.asarray(Image.fromarray((small*255).astype(np.uint8)).resize((w,h),Image.BICUBIC),dtype=float)/255
        tot+=amp; amp*=0.5
    return acc/tot
y=np.linspace(0,1,H)[:,None]; x=np.linspace(0,1,Wd)[None,:]
top=np.array([58,96,160]); hor=np.array([250,196,150])
t=np.clip(y/0.55,0,1)**0.8
sky=top*(1-t[...,None])+hor*t[...,None]; sky=np.broadcast_to(sky,(H,Wd,3)).copy()
cl=fbm(H,Wd,6,3); cl=np.clip((cl-0.52)*3.2,0,1)*(1-t)**0.6
sky=sky*(1-cl[...,None]*0.75)+np.array([250,240,235])*cl[...,None]*0.75
sun=np.exp(-(((x-0.68)*1.6)**2+((y-0.5))**2)/0.004)
sky+=np.array([255,220,170])*sun[...,None]*0.6
img=sky
def ridge(base,amp,seed,col,haze,blur):
    global img
    g=np.random.default_rng(seed); xs=np.linspace(0,1,Wd); r=np.zeros(Wd)
    for f in (1.3,2.7,5.1,9.7,19,37,71,140):
        r+=np.sin(2*np.pi*(f*xs+g.random()))/f**0.9*(0.7+0.6*g.random())
    r=(r-r.min())/(r.max()-r.min())
    yl=(base-amp*r)*H
    mask=(np.arange(H)[:,None]>yl[None,:]).astype(float)
    m=Image.fromarray((mask*255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(blur))
    mask=np.asarray(m,dtype=float)/255
    tex=fbm(H,Wd,6,seed+10)
    shade=np.array(col)*(0.8+0.4*tex[...,None])
    shade=shade*(1-haze)+hor*haze
    img=img*(1-mask[...,None])+shade*mask[...,None]
ridge(0.60,0.20,11,(110,100,140),0.45,3)
ridge(0.68,0.16,21,(70,80,90),0.25,2)
ridge(0.75,0.10,31,(40,62,48),0.1,1.2)
# lake: reflect above the shore line
shore=int(0.78*H); lake=img[shore-(H-shore):shore][::-1].copy()
wave=fbm(H-shore,Wd,5,41)
lake=lake*0.72+np.array([20,40,60])*0.28
lake*=0.9+0.2*wave[...,None]
img[shore:]=lake
img[shore-2:shore+2]=img[shore-2:shore+2]*0.6
img+=rng.normal(0,5,img.shape)
Image.fromarray(np.clip(img,0,255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(0.6)).save(out+r"\lake.jpg",quality=90)




