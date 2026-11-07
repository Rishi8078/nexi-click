"""Builds the Nexi Click logo kit from code: symbol masters, lockups, colourways and app icons.

    python3 brand/source/build_owl.py            # SVGs + PNGs + icons into brand/
    python3 brand/source/build_owl.py --test     # also writes the small-size test matrix

Needs fontTools and skia-pathops (pip install fonttools skia-pathops) and Pillow. PNGs are rendered by a
render_png.py module with render(src, dst, width, height) -> bool; set LOGO_SCRIPTS to the folder that holds it.
"""
import os, sys
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from geo import *                                    # noqa: E402,F401  (P, union, minus, rr, circle, soft, d_of…)
from fontTools.ttLib import TTFont                   # noqa: E402

BRAND = os.path.dirname(HERE)
REPO = os.path.dirname(BRAND)
FONT = os.path.join(REPO, 'web', 'fonts', 'barlow-semi-condensed-700.woff2')
SCRIPTS = os.environ.get('LOGO_SCRIPTS', HERE)

NIGHT, SIGNAL, INK = '#10132b', '#4fe0d6', '#edf0ff'

# ---------------------------------------------------------------- the owl ----
# Built on a 256 grid: body 112 wide (x 72–184), eyes Ø42 on y 114, two rows of three buttons.
EYES = [(102, 114), (154, 114)]
LOOK = (4, -3)                                       # pupils look up and right, toward the screen

def owl(kind='master'):
    """master: full detail · reversed: for light-on-dark (holes +1, pupils −0.5, against irradiation)
    small: ≤48 px (no beak/buttons, pupils bigger) · tiny: ≤20 px (plain eye holes only)."""
    head = P('M72 124 C71 98 68 66 66 40 C88 52 112 62 128 82 C144 62 168 52 190 40 '
             'C188 66 185 98 184 124 L184 160 L72 160 Z')
    body = union(head, P(rr(72, 110, 112, 120, 44)), P(rr(72, 110, 112, 40)))
    eye_r, pupil_r, grow = {'master': (21, 9.5, 0), 'reversed': (22, 9, 1),
                            'small': (21, 11, 0), 'tiny': (19, 0, 0)}[kind]
    holes = [P(circle(x, y, eye_r)) for x, y in EYES]
    if kind in ('master', 'reversed'):
        hw, top = 9 + grow, 137 - grow / 2                    # beak: equilateral-angled (60°) point
        holes.append(soft([(128 - hw, top, 2.5), (128 + hw, top, 2.5), (128, top + hw * 3 ** 0.5, 3)]))
        holes += [P(circle(x, y, 6.5 + grow / 2)) for y in (182, 204) for x in (106, 128, 150)]
    o = minus(body, *holes)
    if pupil_r:
        o = union(o, *[P(circle(x + LOOK[0], y + LOOK[1], pupil_r)) for x, y in EYES])
    return o

def moved(path, k=1.0, dx=0.0, dy=0.0):
    o = pathops.Path(); path.draw(TransformPen(o.getPen(), (k, 0, 0, k, dx, dy))); return o

OWL_BOX = owl().bounds                               # same silhouette for every kind
OWL_W, OWL_H = OWL_BOX[2] - OWL_BOX[0], OWL_BOX[3] - OWL_BOX[1]
def owl_fit(kind, x, y, h):
    """The owl scaled to height h with its bbox top-left at (x, y)."""
    k = h / OWL_H
    return moved(owl(kind), k, x - OWL_BOX[0] * k, y - OWL_BOX[1] * k)

# ---------------------------------------------------------------- wordmark ----
font = TTFont(FONT); gs = font.getGlyphSet(); cmap = font.getBestCmap()
CAP_UNITS = font['OS/2'].sCapHeight
def wordmark(cap, x=0.0, baseline=0.0, text='Nexi Click', tracking=0.01):
    sc = cap / CAP_UNITS; pen_x = x; out = pathops.Path()
    for ch in text:
        g = gs[cmap[ord(ch)]]
        g.draw(TransformPen(out.getPen(), (sc, 0, 0, -sc, pen_x, baseline)))
        pen_x += g.width * sc + tracking * cap
    return pathops.op(out, pathops.Path(), pathops.PathOp.UNION, fix_winding=True)

# ---------------------------------------------------------------- files ----
def write_svg(path, parts, title, pad=0.0, box=None):
    """parts: [(pathops.Path, fill)]. viewBox is the tight union bbox plus `pad` on every side."""
    if box is None:
        bs = [p.bounds for p, _ in parts]
        box = (min(b[0] for b in bs), min(b[1] for b in bs), max(b[2] for b in bs), max(b[3] for b in bs))
    x0, y0, x1, y1 = box
    vb = f'{f(x0 - pad)} {f(y0 - pad)} {f(x1 - x0 + 2 * pad)} {f(y1 - y0 + 2 * pad)}'
    body = ''.join(f'<path fill="{c}" d="{d_of(p)}"/>' for p, c in parts)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    open(path, 'w').write(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{vb}" role="img">'
                          f'<title>{title}</title>{body}</svg>\n')
    return path

def lockups(kind_on_light='master'):
    """Horizontal and stacked geometry in cap-height units (cap = 100)."""
    cap = 100.0
    # horizontal: owl 1.8 caps tall, gap 0.55 cap, caps centred on the owl
    h = 1.8 * cap
    o_h = owl_fit('master', 0, 0, h); o_hr = owl_fit('reversed', 0, 0, h)
    w_h = wordmark(cap, OWL_W * h / OWL_H + 0.55 * cap, h / 2 + cap / 2)
    # stacked: owl 2.8 caps tall, centred over the wordmark, gap 0.5 cap
    ws = wordmark(cap, 0, 0)
    wb = ws.bounds; ww = wb[2] - wb[0]
    hs = 2.8 * cap; ow = OWL_W * hs / OWL_H
    ox = wb[0] + (ww - ow) / 2
    o_s = owl_fit('master', ox, -cap - 0.5 * cap - hs, hs); o_sr = owl_fit('reversed', ox, -cap - 0.5 * cap - hs, hs)
    return {'horizontal': (o_h, o_hr, w_h), 'stacked': (o_s, o_sr, ws)}

def build():
    svg_dir = os.path.join(BRAND, 'logo', 'svg')
    out = []
    # symbol
    sym = owl_fit('master', 0, 0, OWL_H); sym_r = owl_fit('reversed', 0, 0, OWL_H)
    out += [write_svg(f'{svg_dir}/nexi-click-symbol-black.svg', [(sym, '#000000')], 'Nexi Click'),
            write_svg(f'{svg_dir}/nexi-click-symbol-night.svg', [(sym, NIGHT)], 'Nexi Click'),
            write_svg(f'{svg_dir}/nexi-click-symbol-signal.svg', [(sym_r, SIGNAL)], 'Nexi Click'),
            write_svg(f'{svg_dir}/nexi-click-symbol-white.svg', [(sym_r, '#ffffff')], 'Nexi Click'),
            write_svg(f'{svg_dir}/nexi-click-symbol-small-black.svg', [(owl_fit('small', 0, 0, OWL_H), '#000000')], 'Nexi Click'),
            write_svg(f'{svg_dir}/nexi-click-symbol-tiny-black.svg', [(owl_fit('tiny', 0, 0, OWL_H), '#000000')], 'Nexi Click')]
    # lockups
    for name, (o, o_r, w) in lockups().items():
        out += [write_svg(f'{svg_dir}/nexi-click-{name}-black.svg', [(o, '#000000'), (w, '#000000')], 'Nexi Click'),
                write_svg(f'{svg_dir}/nexi-click-{name}-night.svg', [(o, NIGHT), (w, NIGHT)], 'Nexi Click'),
                write_svg(f'{svg_dir}/nexi-click-{name}-on-dark.svg', [(o_r, SIGNAL), (w, INK)], 'Nexi Click'),
                write_svg(f'{svg_dir}/nexi-click-{name}-white.svg', [(o_r, '#ffffff'), (w, '#ffffff')], 'Nexi Click')]
    wm = wordmark(100)
    out += [write_svg(f'{svg_dir}/nexi-click-wordmark-{c}.svg', [(wm, v)], 'Nexi Click')
            for c, v in (('black', '#000000'), ('night', NIGHT), ('ink', INK), ('white', '#ffffff'))]
    return out

# ---------------------------------------------------------------- icons ----
def tile_svg(path, size, kind, owl_frac, radius_frac, bg=NIGHT, fg=SIGNAL, nudge=-0.02):
    """Owl (owl_frac of the tile height) centred on a tile; nudged up 2 % because the tufts' tips are light."""
    h = size * owl_frac; w = OWL_W * h / OWL_H
    o = owl_fit(kind, (size - w) / 2, (size - h) / 2 + nudge * size, h)
    r = size * radius_frac
    tile = P(rr(0, 0, size, size, r)) if r else P(rr(0, 0, size, size))
    write_svg(path, [(tile, bg), (o, fg)], 'Nexi Click', box=(0, 0, size, size))
    return path

def icons(render):
    from PIL import Image
    web = os.path.join(BRAND, 'app-icons', 'web'); win = os.path.join(BRAND, 'app-icons', 'windows')
    tmp = os.path.join(BRAND, 'app-icons', '.svg'); os.makedirs(tmp, exist_ok=True)
    def kind_for(px): return 'tiny' if px <= 20 else 'small' if px <= 48 else 'reversed'
    def make(name, px, *, frac, radius, folder=web):
        s = tile_svg(f'{tmp}/{name}.svg', 256, kind_for(px), frac, radius)
        dst = os.path.join(folder, name); os.makedirs(folder, exist_ok=True)
        render(s, dst, px, px); return dst
    # drop-in replacements for web/icons/ (same names as the app uses)
    for px in (16, 32):
        make(f'favicon-{px}.png', px, frac=0.82, radius=0.22)
    for px in (72, 96, 128, 144, 152, 192, 384, 512):
        make(f'icon-{px}.png', px, frac=0.66, radius=0.225)
    for px in (192, 512):
        make(f'icon-maskable-{px}.png', px, frac=0.56, radius=0)      # inside the 80 % safe circle
    make('apple-touch-icon.png', 180, frac=0.62, radius=0)              # iOS rounds the corners itself
    # favicon.svg + favicon.ico
    s = tile_svg(f'{tmp}/favicon.svg', 256, 'small', 0.82, 0.22)
    open(os.path.join(web, 'favicon.svg'), 'w').write(open(s).read())
    ico = lambda name, sizes, folder: _ico(render, Image, tmp, name, sizes, folder)
    ico('favicon.ico', (16, 32, 48), web)
    ico('icon.ico', (16, 20, 24, 32, 40, 48, 64, 128, 256), win)          # Windows exe + tray (resource id 1)

def _ico(render, Image, tmp, name, sizes, folder):
    pngs = []
    for px in sizes:
        kind = 'tiny' if px <= 20 else 'small' if px <= 48 else 'reversed'
        frac = 0.82 if px <= 48 else 0.66
        s = tile_svg(f'{tmp}/{name}-{px}.svg', 256, kind, frac, 0.22)
        p = f'{tmp}/{name}-{px}.png'; render(s, p, px, px); pngs.append(Image.open(p).convert('RGBA'))
    os.makedirs(folder, exist_ok=True)
    pngs[-1].save(os.path.join(folder, name), sizes=[(p.width, p.height) for p in pngs], append_images=pngs[:-1])

def pngs(render):
    png_dir = os.path.join(BRAND, 'logo', 'png'); os.makedirs(png_dir, exist_ok=True)
    svg_dir = os.path.join(BRAND, 'logo', 'svg')
    import re
    for fn in sorted(os.listdir(svg_dir)):
        vb = [float(v) for v in re.search(r'viewBox="([^"]+)"', open(f'{svg_dir}/{fn}').read()).group(1).split()]
        long_side = 1024 if 'symbol' in fn else 2400
        k = long_side / max(vb[2], vb[3])
        render(f'{svg_dir}/{fn}', f'{png_dir}/{fn[:-4]}.png', round(vb[2] * k), round(vb[3] * k))

if __name__ == '__main__':
    sys.path.insert(0, SCRIPTS)
    import render_png
    def render(src, dst, w, h):
        if not render_png.render(src, dst, w, h):
            sys.exit(f'could not render {src}: no backend (see render_png.py --which)')
    files = build()
    pngs(render)
    icons(render)
    print(f'{len(files)} SVG masters, PNGs and icons written under {BRAND}')
