# Re-renders the MiConnect Lite brand icon from the geometry in
# scripts/generate-app-icon.swift (macOS) so the Windows shell and the
# tray/exe icon carry the same mark: orange gradient squircle, white
# bidirectional transfer arrows, faint signal arcs in the bottom-right.
import math, sys
import numpy as np
from PIL import Image, ImageDraw, ImageFilter

out_png, out_ico = sys.argv[1], sys.argv[2]

def lerp(a, b, t):
    return tuple(int(round(a[i] + (b[i] - a[i]) * t)) for i in range(3))

def gradient(stops, x):
    """Piecewise-linear colour along t in [0,1]; stops = [(t, rgb), ...]."""
    out = np.zeros(x.shape + (3,), dtype=np.float64)
    for i in range(len(stops) - 1):
        t0, c0 = stops[i]; t1, c1 = stops[i + 1]
        u = np.clip((x - t0) / (t1 - t0), 0, 1)[..., None]
        out = out + (np.array(c0) * (1 - u) + np.array(c1) * u) * ((x >= t0) & (x <= t1))[..., None]
    return out

def render(pixels, inset_frac, shadow):
    s = pixels
    ss = 4  # supersampling
    S = s * ss
    inset = S * inset_frac
    tile = [inset, inset, S - inset, S - inset]  # x0, y0, x1, y1 (image coords, y down)
    w = tile[2] - tile[0]
    corner = w * 0.225
    radius = corner

    # --- tile mask (rounded rect) ---
    mask = Image.new('L', (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle(tile, radius=radius, fill=255)

    canvas = Image.new('RGBA', (S, S), (0, 0, 0, 0))

    # --- soft outer shadow (macOS icon look) ---
    if shadow:
        sh = Image.new('RGBA', (S, S), (0, 0, 0, 0))
        alpha = mask.filter(ImageFilter.GaussianBlur(S * 0.045))
        alpha = alpha.point(lambda v: int(v * 0.26))
        sh.putalpha(alpha)
        solid = Image.new('RGBA', (S, S), (0, 0, 0, 255))
        solid.putalpha(alpha)
        shifted = Image.new('RGBA', (S, S), (0, 0, 0, 0))
        dy = int(round(S * 0.022))
        shifted.paste(solid, (0, dy))
        canvas = Image.alpha_composite(canvas, shifted)

    # --- gradient fill clipped to the tile ---
    yy, xx = np.mgrid[0:S, 0:S]
    # CG: start (tile.minX, tile.maxY) = top-left on screen; end (tile.maxX, tile.minY) = bottom-right
    x0, y0, x1, y1 = tile
    dx, dy = (x1 - x0), (y1 - y0)
    t = ((xx - x0) * dx + (yy - y0) * dy) / (dx * dx + dy * dy)
    t = np.clip(t, 0, 1)
    rgb = gradient([(0.0, (255, 156, 56)), (0.52, (255, 94, 33)), (1.0, (217, 43, 23))], t)
    # radial sheen centred just above the tile's top edge
    cx, cy = (x0 + x1) / 2, y0 - w * 0.12
    d = np.sqrt((xx - cx) ** 2 + (yy - cy) ** 2) / (w * 0.72)
    sheen = np.clip(1 - d, 0, 1) * 0.26
    rgb = rgb * (1 - sheen[..., None]) + 255 * sheen[..., None]
    fill = Image.fromarray(np.dstack([rgb, np.full((S, S), 255)]).astype(np.uint8), 'RGBA')
    fill.putalpha(Image.composite(fill.getchannel('A'), Image.new('L', (S, S), 0), mask))
    canvas = Image.alpha_composite(canvas, fill)

    # --- inner rim highlight ---
    rim_w = max(1.0, S * 0.014)
    rim = Image.new('RGBA', (S, S), (0, 0, 0, 0))
    rim_box = [x0 + rim_w / 2, y0 + rim_w / 2, x1 - rim_w / 2, y1 - rim_w / 2]
    ImageDraw.Draw(rim).rounded_rectangle(rim_box, radius=corner - rim_w / 2, outline=(255, 255, 255, int(255 * 0.28)), width=int(round(rim_w)))
    rim.putalpha(Image.composite(rim.getchannel('A'), Image.new('L', (S, S), 0), mask))
    canvas = Image.alpha_composite(canvas, rim)

    # --- signal arcs in the bottom-right corner ---
    arcs = Image.new('RGBA', (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(arcs)
    acx, acy = x1 - w * 0.12, y1 - w * 0.12
    lw = max(1.0, S * 0.024)
    for factor in (0.22, 0.35):
        r = w * factor
        d.arc([acx - r, acy - r, acx + r, acy + r], start=189, end=261, fill=(255, 255, 255, int(255 * 0.16)), width=int(round(lw)))
        for ang in (189, 261):
            px, py = acx + r * math.cos(math.radians(ang)), acy + r * math.sin(math.radians(ang))
            d.ellipse([px - lw / 2, py - lw / 2, px + lw / 2, py + lw / 2], fill=(255, 255, 255, int(255 * 0.16)))
    arcs.putalpha(Image.composite(arcs.getchannel('A'), Image.new('L', (S, S), 0), mask))
    canvas = Image.alpha_composite(canvas, arcs)

    # --- bidirectional arrows ---
    arrows = Image.new('RGBA', (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(arrows)
    lw = max(1.8, w * 0.088)
    leftX, rightX = x0 + w * 0.24, x1 - w * 0.24
    midY = (y0 + y1) / 2
    upperY, lowerY = midY - w * 0.145, midY + w * 0.145  # y down: upper arrow has the smaller y
    headW, headH = w * 0.145, w * 0.125
    white = (255, 255, 255, int(255 * 0.98))
    d.line([(leftX, upperY), (rightX, upperY)], fill=white, width=int(round(lw)), joint='curve')
    d.line([(rightX - headW, upperY + headH), (rightX, upperY), (rightX - headW, upperY - headH)], fill=white, width=int(round(lw)), joint='curve')
    d.line([(rightX, lowerY), (leftX, lowerY)], fill=white, width=int(round(lw)), joint='curve')
    d.line([(leftX + headW, lowerY + headH), (leftX, lowerY), (leftX + headW, lowerY - headH)], fill=white, width=int(round(lw)), joint='curve')
    # round caps / joins
    caps = [(leftX, upperY), (rightX, upperY), (rightX - headW, upperY + headH), (rightX - headW, upperY - headH),
            (rightX, lowerY), (leftX, lowerY), (leftX + headW, lowerY + headH), (leftX + headW, lowerY - headH)]
    for px, py in caps:
        d.ellipse([px - lw / 2, py - lw / 2, px + lw / 2, py + lw / 2], fill=white)
    a = arrows.getchannel('A')
    sh_alpha = a.filter(ImageFilter.GaussianBlur(S * 0.025)).point(lambda v: int(v * 0.28))
    sh = Image.new('RGBA', (S, S), (115, 13, 0, 255))
    sh.putalpha(sh_alpha)
    shifted = Image.new('RGBA', (S, S), (0, 0, 0, 0))
    shifted.paste(sh, (0, int(round(S * 0.012))))
    canvas = Image.alpha_composite(canvas, shifted)
    canvas = Image.alpha_composite(canvas, arrows)
    return canvas.resize((s, s), Image.LANCZOS)

panel = render(256, 0.098, True)
panel.save(out_png, optimize=True)
app = render(256, 0.04, False)
app.save(out_ico, format='ICO', sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
# previews for eyeballing
panel.resize((64, 64), Image.LANCZOS).save(out_png.replace('.png', '-64.png'))
app.resize((32, 32), Image.LANCZOS).resize((128, 128), Image.NEAREST).save(out_png.replace('.png', '-tray32.png'))
print('ok')
