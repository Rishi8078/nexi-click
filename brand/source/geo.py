"""Path helpers for the Nexi Click logo build: skia-pathops booleans, filleted polygons, arcs."""
import math, sys
import pathops
from fontTools.svgLib.path import parse_path
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen

f = lambda v: f'{v:.2f}'.rstrip('0').rstrip('.')
def P(d):
    p = pathops.Path(); parse_path(d, p.getPen()); return p
def op(a, b, k): return pathops.op(a, b, k, fix_winding=True)
def union(*ps):
    acc = ps[0]
    for p in ps[1:]: acc = op(acc, p, pathops.PathOp.UNION)
    return acc
def minus(a, *ps):
    for p in ps: a = op(a, p, pathops.PathOp.DIFFERENCE)
    return a
def d_of(path):
    pen = SVGPathPen(None, ntos=f); path.draw(pen); return pen.getCommands()
def centred(path, size=256):
    x0, y0, x1, y1 = path.bounds
    sc = min(1.0, 216 / max(x1 - x0, y1 - y0))
    m = (sc, 0, 0, sc, size / 2 - sc * (x0 + x1) / 2, size / 2 - sc * (y0 + y1) / 2)
    o = pathops.Path(); path.draw(TransformPen(o.getPen(), m)); return o
def rr(x, y, w, h, r=0):
    r = min(r, w / 2, h / 2)
    return (f'M{f(x+r)} {f(y)} H{f(x+w-r)} A{f(r)} {f(r)} 0 0 1 {f(x+w)} {f(y+r)} V{f(y+h-r)} '
            f'A{f(r)} {f(r)} 0 0 1 {f(x+w-r)} {f(y+h)} H{f(x+r)} A{f(r)} {f(r)} 0 0 1 {f(x)} {f(y+h-r)} '
            f'V{f(y+r)} A{f(r)} {f(r)} 0 0 1 {f(x+r)} {f(y)} Z') if r else f'M{f(x)} {f(y)} h{f(w)} v{f(h)} h{f(-w)} Z'
def circle(cx, cy, r): return f'M{f(cx-r)} {f(cy)} a{f(r)} {f(r)} 0 1 0 {f(2*r)} 0 a{f(r)} {f(r)} 0 1 0 {f(-2*r)} 0 Z'
def ellipse(cx, cy, rx, ry): return f'M{f(cx-rx)} {f(cy)} a{f(rx)} {f(ry)} 0 1 0 {f(2*rx)} 0 a{f(rx)} {f(ry)} 0 1 0 {f(-2*rx)} 0 Z'
def sector(cx, cy, ri, ro, a0, a1):
    """Ring sector between screen angles a0→a1 (degrees, clockwise on screen)."""
    A0, A1 = math.radians(a0), math.radians(a1); big = 1 if a1 - a0 > 180 else 0
    pt = lambda r, a: (cx + r * math.cos(a), cy + r * math.sin(a))
    (x1, y1), (x2, y2), (x3, y3), (x4, y4) = pt(ro, A0), pt(ro, A1), pt(ri, A1), pt(ri, A0)
    return (f'M{f(x1)} {f(y1)} A{f(ro)} {f(ro)} 0 {big} 1 {f(x2)} {f(y2)} L{f(x3)} {f(y3)} '
            f'A{f(ri)} {f(ri)} 0 {big} 0 {f(x4)} {f(y4)} Z')
def soft(pts):
    n, segs = len(pts), []
    for i, (x, y, r) in enumerate(pts):
        ax, ay, _ = pts[i - 1]; bx, by, _ = pts[(i + 1) % n]
        if not r: segs.append(((x, y), None, (x, y))); continue
        l1, l2 = math.hypot(ax - x, ay - y), math.hypot(bx - x, by - y)
        u1, u2 = ((ax - x) / l1, (ay - y) / l1), ((bx - x) / l2, (by - y) / l2)
        phi = math.acos(max(-1, min(1, u1[0] * u2[0] + u1[1] * u2[1])))
        d = r / math.tan(phi / 2)
        sweep = 1 if (x - ax) * (by - y) - (y - ay) * (bx - x) > 0 else 0
        segs.append(((x + u1[0] * d, y + u1[1] * d), (r, sweep), (x + u2[0] * d, y + u2[1] * d)))
    s = f'M{f(segs[0][0][0])} {f(segs[0][0][1])} '
    for i, (t1, arc, t2) in enumerate(segs):
        if arc: s += f'A{f(arc[0])} {f(arc[0])} 0 0 {arc[1]} {f(t2[0])} {f(t2[1])} '
        nxt = segs[(i + 1) % n][0]; s += f'L{f(nxt[0])} {f(nxt[1])} '
    return P(s + 'Z')
