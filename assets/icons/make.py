"""Kelp icon (variant 6): stem + chevron, the same stroke weight. Writes every size for Android and Windows."""
import math
from PIL import Image, ImageDraw
MINT=(0x98,0xEB,0xC8); W=(255,255,255); B=(0,0,0)
H=46; RUN=15.5; HW=13.5                    # height, how far an arm leans, its horizontal width
T=HW*(H/2)/math.hypot(RUN,H/2)             # real thickness of an arm
STEM=T*0.98; GAP=4.6; R=1.8                # a vertical looks a touch heavier than a diagonal
x=STEM+GAP
STEM_P=[(0,0),(STEM,0),(STEM,H),(0,H)]
CHEV=[(x,H/2),(x+RUN,0),(x+RUN+HW,0),(x+HW,H/2),(x+RUN+HW,H),(x+RUN,H)]
TOTAL=x+RUN+HW
def inset(p,r):
    out=[]; n=len(p)
    for i in range(n):
        a,b,c=p[i-1],p[i],p[(i+1)%n]
        def line(u,v):
            dx,dy=v[0]-u[0],v[1]-u[1]; l=math.hypot(dx,dy); nx,ny=-dy/l,dx/l
            return (u[0]+nx*r,u[1]+ny*r,dx,dy)
        x1,y1,dx1,dy1=line(a,b); x2,y2,dx2,dy2=line(b,c); d=dx1*dy2-dy1*dx2
        t=((x2-x1)*dy2-(y2-y1)*dx2)/d; out.append((x1+dx1*t,y1+dy1*t))
    return out
SHAPES=[inset(STEM_P,R),inset(CHEV,R)]
def render(n,h,color,bg=None,S=8):
    N=n*S; k=h*N/H; ox=(N-TOTAL*k)/2; oy=(N-H*k)/2; a=Image.new('L',(N,N),0); d=ImageDraw.Draw(a)
    for p in SHAPES:
        q=[(ox+X*k,oy+Y*k) for X,Y in p]; d.polygon(q,fill=255); r=R*k
        for i in range(len(q)):
            d.line([q[i-1],q[i]],fill=255,width=max(1,round(2*r))); X,Y=q[i]; d.ellipse((X-r,Y-r,X+r,Y+r),fill=255)
    a=a.resize((n,n),Image.LANCZOS)
    if bg is None: im=Image.new('RGBA',(n,n),color+(0,)); im.putalpha(a); return im
    im=Image.new('RGB',(n,n),bg); im.paste(Image.new('RGB',(n,n),color),(0,0),a); return im
if __name__=='__main__':
    res='apps/android/app/src/main/res'
    for d,k in {'mdpi':1,'hdpi':1.5,'xhdpi':2,'xxhdpi':3,'xxxhdpi':4}.items():
        render(int(108*k),.34,MINT,B).save(f'{res}/mipmap-{d}/ic_launcher_fg.png'); render(int(108*k),.34,W).save(f'{res}/mipmap-{d}/ic_launcher_mono.png'); render(int(24*k),.75,W).save(f'{res}/drawable-{d}/ic_notif.png')
    render(1024,.5,MINT,B,4).save('assets/kelp-icon-1024.png'); render(256,.56,MINT,B).save('crates/desktop/ui/icon.png')
    ims=[render(s,.6,MINT,B) for s in (16,24,32,48,64,128,256)]; ims[-1].save('crates/desktop/kelp.ico',sizes=[i.size for i in ims],append_images=ims[:-1])
    s=Image.new('RGB',(760,330),(60,60,64)); s.paste(render(300,.5,MINT,B),(15,15)); n=render(96,.75,W); s.paste(n,(340,20),n)
    for X,z in ((340,128),(490,64),(580,32),(640,16)): s.paste(render(z,.56,MINT,B),(X,150))
    s.save('assets/icons/final.png'); print('stem',round(STEM,2),'arm',round(T,2))
