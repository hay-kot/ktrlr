"""Draws the many-machines diagram on the landing page as isometric SVG.

Usage: python3 site/diagrams/machines.py > site/overrides/diagrams/machines.svg
The styles live in docs/assets/stylesheets/home.css under .iso.
"""
import math
C=math.cos(math.radians(30)); S=0.5
def P(x,y,z=0): return ((x-y)*C, (x+y)*S - z)
def pts(ps): return " ".join(f"{a:.1f},{b:.1f}" for a,b in ps)
out=[]; allp=[]; label_right=[]
def poly(ps, cls):
    allp.extend(ps); out.append(f'<polygon class="{cls}" points="{pts(ps)}"/>')
def line(a,b,cls):
    allp.extend([a,b]); out.append(f'<line class="{cls}" x1="{a[0]:.1f}" y1="{a[1]:.1f}" x2="{b[0]:.1f}" y2="{b[1]:.1f}"/>')
def box(x,y,z,w,d,h,kind="slab"):
    top=[P(x,y,z+h),P(x+w,y,z+h),P(x+w,y+d,z+h),P(x,y+d,z+h)]
    left=[P(x,y+d,z),P(x+w,y+d,z),P(x+w,y+d,z+h),P(x,y+d,z+h)]
    right=[P(x+w,y,z),P(x+w,y+d,z),P(x+w,y+d,z+h),P(x+w,y,z+h)]
    poly(left,f"{kind}-l"); poly(right,f"{kind}-r"); poly(top,f"{kind}-t")
def stripes(x,y,z,w,n=2,gap=7):
    for i in range(n):
        line(P(x,y+i*gap,z),P(x+w,y+i*gap,z),"stripe")
# Phones draw the labels at 20px (.iso .lbl in home.css) so they stay readable
# when the diagram shrinks; the viewBox must hold them at that size, or they
# are cut off at the right edge. Geist Mono advances 0.6em per character.
LABEL_PX=20; MONO_ADVANCE=0.6
def text(x,y,z,s,cls="lbl",dx=0,dy=0):
    a,b=P(x,y,z); out.append(f'<text class="{cls}" x="{a+dx:.1f}" y="{b+dy:.1f}">{s}</text>')
    label_right.append(a+dx+len(s)*LABEL_PX*MONO_ADVANCE)
def card(x,y,z,w,d,lines=2,cls="card"):
    box(x,y,z,w,d,2,cls)
    for i in range(lines):
        line(P(x+8,y+8+i*8,z+2),P(x+w-10-i*12,y+8+i*8,z+2),"ink")
def flow(a,b,cls="flow"):
    allp.extend([a,b]); out.append(f'<path class="{cls}" d="M{a[0]:.1f},{a[1]:.1f} L{b[0]:.1f},{b[1]:.1f}"/>')
def key(x,y,z,s=26,h=12):
    box(x,y,z,s,s,h,"key")
    return P(x+s/2,y+s/2,z+h)

# local machine: laptop slab with the app window card and the hub daemon
box(0,0,0,200,150,10)
stripes(20,128,10,60)
card(20,20,22,110,80,3,"app")
text(20,20,24,"ktrlr app",dx=-6,dy=-10)
hub=key(150,95,10)
text(200,150,0,"local · app + ktrl daemon",dx=-150,dy=26)
appc=P(75,60,24)
flow(appc,hub,"flow short")

# remote machines: server stacks with their own daemon and sessions above
remotes=[("box",330,-210),("vps",430,70)]
for name,x,y in remotes:
    for i in range(3): box(x,y,i*14,120,90,11,"srv")
    stripes(x+12,y+70,42,40)
    k=key(x+80,y+20,42)
    flow(hub,k)
    mx=((hub[0]+k[0])/2,(hub[1]+k[1])/2); out.append(f'<text class="lbl ssh" x="{mx[0]:.1f}" y="{mx[1]-6:.1f}">ssh</text>')
    card(x+10,y+10,72,70,50,2,"card")
    card(x+10,y+10,92,70,50,2,"card")
    text(x+80,y+10,96,f"sessions + chats",dx=10,dy=-4)
    text(x+120,y,14,f"{name} · ktrl daemon",dx=12,dy=4)

xs=[p[0] for p in allp]; ys=[p[1] for p in allp]
pad=30
left=min(xs)-pad-40; right=max(max(xs),*label_right)+pad
vb=(left,min(ys)-pad-10,right-left,max(ys)-min(ys)+2*pad+40)
print(f'<svg class="iso" viewBox="{vb[0]:.0f} {vb[1]:.0f} {vb[2]:.0f} {vb[3]:.0f}" role="img" aria-label="The ktrlr app talks to the ktrl daemon on your machine, which links the daemons on box and vps over SSH. Each daemon runs its own sessions and chats.">')
for o in out: print(o)
print("</svg>")
