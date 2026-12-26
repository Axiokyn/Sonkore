#!/usr/bin/env python3
"""Compares two folders of PAM/PNG pictures with the same names: how many
pixels differ, by how much, and in which boxes. gui-diff.py <a> <b> [name part]
[--out folder] saves a, b and the difference side by side."""
import os
import sys

from PIL import Image, ImageChops

CELL = 12


def read(p):
    if p.endswith('.png'):
        return Image.open(p).convert('RGBA')
    with open(p, 'rb') as f:
        head, body = f.read().split(b'ENDHDR\n', 1)
    v = dict(l.split(' ', 1) for l in head.decode().split('\n')[1:] if ' ' in l)
    return Image.frombytes('RGBA', (int(v['WIDTH']), int(v['HEIGHT'])), body)


def boxes(d):
    """The areas that differ, joined when they are close."""
    w, h = d.size
    cells = set()
    for y in range(0, h, CELL):
        row = d.crop((0, y, w, min(y + CELL, h)))
        if row.getbbox():
            cells |= {(x // CELL, y // CELL) for x in range(0, w, CELL)
                      if row.crop((x, 0, min(x + CELL, w), row.size[1])).getbbox()}
    out = []
    while cells:
        todo, group = [cells.pop()], []
        while todo:
            x, y = todo.pop()
            group.append((x, y))
            for n in [(x + i, y + j) for i in (-1, 0, 1) for j in (-1, 0, 1)]:
                if n in cells:
                    cells.remove(n)
                    todo.append(n)
        x0, y0 = min(g[0] for g in group) * CELL, min(g[1] for g in group) * CELL
        x1, y1 = max(g[0] for g in group) * CELL + CELL, max(g[1] for g in group) * CELL + CELL
        part = d.crop((x0, y0, min(x1, w), min(y1, h)))
        b = part.getbbox()
        s = part.histogram()
        out.append((sum(s[1:]), (x0 + b[0], y0 + b[1], x0 + b[2], y0 + b[3]), part.getextrema()[1]))
    return sorted(out, reverse=True)


def main():
    args = sys.argv[1:]
    out = None
    if '--out' in args:
        i = args.index('--out')
        out = args[i + 1]
        del args[i:i + 2]
        os.makedirs(out, exist_ok=True)
    a, b = args[:2]
    part = args[2] if len(args) > 2 else ''
    bad = 0
    for n in sorted(os.listdir(a)):
        if part not in n or not n.endswith(('.pam', '.png')):
            continue
        if not os.path.exists(f'{b}/{n}'):
            print(f'{n}: missing')
            bad += 1
            continue
        x, y = read(f'{a}/{n}'), read(f'{b}/{n}')
        if x.size != y.size:
            print(f'{n}: sizes {x.size} {y.size}')
            bad += 1
            continue
        c = ImageChops.difference(x, y).split()
        d = c[0]
        for e in c[1:]:
            d = ImageChops.lighter(d, e)
        if not d.getbbox():
            print(f'{n}: the same')
            continue
        bad += 1
        s = d.histogram()
        all_ = sum(s[1:])
        print(f'{n}: {all_} pixels differ ({all_ / sum(s) * 100:.2f} %), up to {d.getextrema()[1]}; {sum(s[9:])} by more than 8')
        for k, box, m in boxes(d)[:12]:
            print(f'   x {box[0]}-{box[2]} y {box[1]}-{box[3]}: {k} pixels, up to {m}')
        if out:
            side = Image.new('RGB', (x.size[0] * 3, x.size[1]))
            for i, p in enumerate((x, y, d.point(lambda v: min(255, v * 8)))):
                side.paste(p.convert('RGB'), (i * x.size[0], 0))
            side.save(f'{out}/{n[:-4]}.png')
    sys.exit(bad > 0)


main()
