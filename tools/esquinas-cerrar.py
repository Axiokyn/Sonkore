#!/usr/bin/env python3
"""The close button of Windows' style, lit, against the window's corner.

    tools/esquinas-cerrar.py [--escalas 100,110,125,150,175,200]
                             [--radios 0,4,8,12,16,24] [--ventanas main,mini,…]
                             [--contorno line] [--fondo plain] [--interfaz 1.1]
                             [--app PATH]

For each window (main, mini, settings, equalizer, pitch) and each corner
radius it runs a ui-live scenario that captures the window's top-right corner
twice: with the pointer away and over the close button. Then, in the corner
(the rows of the lit button, from the window's right edge to its first solid
pixel), every visible pixel has to be the button's red (or the outline over
it), never mixed with the window's dark ground: two shapes with the same
smoothed edge let the lower one through, and the red had a dark ring along
the curve (the user's report, 2026-12-13). And its coverage has to be the
window's own: the lit corner no fainter, nor fuller, than the unlit one.

The scenarios go to target/esquinas-cerrar/ and run with tools/ui-live.py
(its captures in target/ui-live/<scenario>-<scale>/).
"""

import argparse
import subprocess
import sys
from pathlib import Path

from PIL import Image

REPO = Path(__file__).resolve().parent.parent
OUT = REPO / "target/esquinas-cerrar"
LIVE = REPO / "target/ui-live"

# Each window: how it is opened and its width (logical px; the close button
# is 39 x 27 in its top-right corner). A screen big enough at 200 % that no
# window is cut down to fit it.
WINDOWS = {
    "main": ([], 1320),
    "mini": (["tecla ctrl+m", "estado mini-on=true", "esperar 0.8"], None),
    # Ctrl+M with the pointer on the full view's close button: that button
    # goes without being left, and the mini kept its corner cleared.
    "mini-con-cerrar": (["mover 1300 13", "esperar 0.5", "tecla ctrl+m", "estado mini-on=true",
                         "esperar 0.8"], None),
    "settings": (["tecla ctrl+comma", "ventanas 2", "foco last", "esperar 0.8"], 920),
    "equalizer": (["tecla ctrl+e", "ventanas 2", "foco last", "esperar 0.8"], 1000),
    "pitch": (["dclic 900 113", "estado playing=true", "clic 738 795", "ventanas 2",
               "foco last", "esperar 0.8"], 580),
}
# The mini's width: what it opens at (ui/compactPlaylist=false keeps it
# 480 x 160, as in ui-tour's "mini" view).
MINI_WIDTH = 480

# Below this alpha a premultiplied 8-bit pixel says little of its colour.
MIN_ALPHA = 0x20
# Coverage: lit and unlit may differ by this much at any pixel of the edge.
MAX_COVERAGE_GAP = 0x30


def scenario(window, radius, outline, backdrop):
    opens, width = WINDOWS[window]
    width = MINI_WIDTH if window.startswith("mini") else width
    lines = [
        f"# {window}, esquinas de {radius} px: generado por tools/esquinas-cerrar.py",
        "pantalla 4200 2700",
        "ajuste appearance/windowButtons=windows",
        f"ajuste appearance/windowOutline={outline}",
        f"ajuste appearance/backdrop={backdrop}",
        f"ajuste appearance/windowRadius={radius}",
        "ajuste ui/compactPlaylist=false",
        *opens,
        f"mover {width // 2} 300",
        "esperar 0.5",
        "captura apagado",
        f"mover {width - 20} 13",
        "esperar 0.5",
        "captura encendido",
    ]
    return "\n".join(lines) + "\n"


def unpremultiply(p):
    r, g, b, a = p
    return tuple(min(255, round(c * 255 / a)) for c in (r, g, b)) if a else (0, 0, 0)


def reddish(rgb):
    r, g, b = rgb
    return r >= 0xc0 and r - max(g, b) >= 0x80


def check(lit_path, unlit_path, radius):
    """The problems in one window's corner (empty: all well)."""
    lit = Image.open(lit_path).convert("RGBA")
    unlit = Image.open(unlit_path).convert("RGBA")
    if lit.size != unlit.size:
        return [f"la ventana cambió de tamaño: {unlit.size} → {lit.size}"]
    w, h = lit.size
    problems = []
    rows = 0
    for y in range(h):
        # The row's first solid pixel from the right edge.
        x = w - 1
        while x >= 0 and lit.getpixel((x, y))[3] < 255:
            x -= 1
        if x < 0:
            continue
        if not reddish(unpremultiply(lit.getpixel((x - 3, y)))):
            if rows:
                break  # below the button
            continue  # above it (the outline's first rows)
        rows += 1
        for xe in range(x + 1, w):
            p = lit.getpixel((xe, y))
            q = unlit.getpixel((xe, y))
            if abs(p[3] - q[3]) > MAX_COVERAGE_GAP:
                problems.append(f"({xe},{y}): alfa {p[3]:02x} encendido, {q[3]:02x} apagado")
            if p[3] >= MIN_ALPHA and not reddish(unpremultiply(p)):
                c = unpremultiply(p)
                problems.append(f"({xe},{y}): #{c[0]:02x}{c[1]:02x}{c[2]:02x} al {p[3] * 100 // 255} %, no es el rojo")
    if not rows:
        problems.append("no se ve el botón rojo en la esquina")
    elif radius == 0 and any(lit.getpixel((w - 1, y))[3] < 255 for y in range(rows)):
        problems.append("esquina recta con píxeles transparentes")
    return problems


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--escalas", default="100,110,125,150,175,200")
    ap.add_argument("--radios", default="0,4,8,12,16,24")
    ap.add_argument("--ventanas", default=",".join(WINDOWS))
    # line or off: the others draw grey, black or green over the red's edge,
    # which this takes for the ground. The outline goes over everything and
    # plays no part here; with off, the red alone shows the ground is gone.
    ap.add_argument("--contorno", default="line", choices=["line", "off"])
    ap.add_argument("--fondo", default="plain", help="plain, aurora, gradient, glow")
    ap.add_argument("--interfaz", help="Settings › Interface scale (ui-live's --interfaz)")
    ap.add_argument("--app")
    args = ap.parse_args()
    radii = [int(r) for r in args.radios.split(",")]
    windows = args.ventanas.split(",")
    scales = args.escalas.split(",")

    OUT.mkdir(parents=True, exist_ok=True)
    for old in OUT.glob("*.txt"):
        old.unlink()
    files = []
    for win in windows:
        for r in radii:
            f = OUT / f"cerrar-{win}-{r}.txt"
            f.write_text(scenario(win, r, args.contorno, args.fondo))
            files.append(f)
    cmd = [str(REPO / "tools/ui-live.py"), "--escalas", ",".join(scales)]
    if args.app:
        cmd += ["--app", args.app]
    if args.interfaz:
        cmd += ["--interfaz", args.interfaz]
    run = subprocess.run(cmd + [str(f) for f in files], capture_output=True, text=True)
    if run.returncode:
        print(run.stdout[-3000:], run.stderr[-3000:], sep="\n")
        print("ui-live falló: sin capturas que medir")
        return 1

    bad = 0
    for win in windows:
        for r in radii:
            for s in scales:
                d = LIVE / f"cerrar-{win}-{r}-{s}"
                # The window under test: the last surface (1 is the main one).
                lit = sorted(d.glob("encendido-*.png"))[-1]
                unlit = d / lit.name.replace("encendido", "apagado")
                problems = check(lit, unlit, r)
                if problems:
                    bad += 1
                    print(f"MAL  {win:9} radio {r:2} a {s} %: {len(problems)} píxeles — {lit}")
                    for p in problems[:4]:
                        print(f"       {p}")
    total = len(windows) * len(radii) * len(scales)
    print(f"{total - bad} de {total} esquinas bien")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
