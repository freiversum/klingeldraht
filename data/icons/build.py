#!/usr/bin/env python3
"""Writes the app icon and its symbolic version. Run after changing a shape."""
import math
import pathlib

HERE = pathlib.Path(__file__).parent / "hicolor"
APP = "de.linuxundich.Klingeldraht"
HANDSET = ("M-38,5C-38,-13 -20,-19 0,-19C20,-19 38,-13 38,5V11a5,5 0 0 1 -5,5H19a5,5 0 0 1 -5,-5V4"
           "C14,0 6,-2 0,-2C-6,-2 -14,0 -14,4V11a5,5 0 0 1 -5,5H-33a5,5 0 0 1 -5,-5Z")


def wave(x, y, radius, width, half=42, turn=45):
    """An arc with round ends as an outline; symbolic icons take no strokes."""
    a, b = (math.radians(turn - 90 + s * half) for s in (-1, 1))
    outer, inner, cap = radius + width / 2, radius - width / 2, width / 2
    p = lambda r, w: f"{x + r * math.cos(w):.3f},{y + r * math.sin(w):.3f}"
    return (f"M{p(outer, a)}A{outer},{outer} 0 0 1 {p(outer, b)}A{cap},{cap} 0 0 1 {p(inner, b)}"
            f"A{inner},{inner} 0 0 0 {p(inner, a)}A{cap},{cap} 0 0 1 {p(outer, a)}Z")


def write(path, size, body):
    (HERE / path).write_text(
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}">{body}</svg>\n')


write(f"scalable/apps/{APP}.svg", 128,
      '<defs><linearGradient id="a" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#ed333b"/>'
      '<stop offset="1" stop-color="#c01c28"/></linearGradient></defs>'
      '<rect x="12" y="14" width="104" height="106" rx="22" fill="#a51d2d"/>'
      '<rect x="12" y="8" width="104" height="106" rx="22" fill="url(#a)"/>'
      f'<g fill="#fff"><path d="{HANDSET}" transform="translate(57,69) rotate(225) scale(.98)"/>'
      f'<path d="{wave(66, 57, 16, 7)}{wave(66, 57, 30, 7)}"/></g>')
write(f"symbolic/apps/{APP}-symbolic.svg", 16,
      f'<g fill="#222222"><path d="{HANDSET}" transform="translate(6.3,9.7) rotate(225) scale(.187)"/>'
      f'<path d="{wave(8, 8, 3, 1.5)}{wave(8, 8, 6, 1.5)}"/></g>')
