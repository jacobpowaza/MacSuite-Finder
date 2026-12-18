#!/usr/bin/env python3
"""Generates crates/ui/src/symbols.rs (original monochrome glyphs) + per-glyph SVGs for preview."""
import math, os, sys

OUT_RS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "crates", "ui", "src", "symbols.rs")
PREVIEW = "/tmp/sym_svg"
SW = 1.7
F = 'fill="#000" stroke="none"'


def f(v):
    s = f"{v:.2f}".rstrip("0").rstrip(".")
    return "0" if s == "-0" else s


def dot(x, y, r=1.25):
    return f'<circle cx="{f(x)}" cy="{f(y)}" r="{f(r)}" {F}/>'


def poly(pts, close=False):
    d = "M" + " L".join(f"{f(x)} {f(y)}" for x, y in pts)
    return d + ("Z" if close else "")


def doc_path(l=5.0, t=2.5, r=19.0, b=21.5, fold=5.0, rr=2.2):
    return (f'<path d="M{f(l+rr)} {f(t)} H{f(r-fold)} L{f(r)} {f(t+fold)} V{f(b-rr)} '
            f'A{f(rr)} {f(rr)} 0 0 1 {f(r-rr)} {f(b)} H{f(l+rr)} A{f(rr)} {f(rr)} 0 0 1 {f(l)} {f(b-rr)} '
            f'V{f(t+rr)} A{f(rr)} {f(rr)} 0 0 1 {f(l+rr)} {f(t)} Z"/>'
            f'<path d="M{f(r-fold)} {f(t)} V{f(t+fold-1.2)} A1.2 1.2 0 0 0 {f(r-fold+1.2)} {f(t+fold)} H{f(r)}"/>')


def xmark_cutout(cx, cy, L, w):
    """Closed path of an X with rounded arm ends (for evenodd knockouts)."""
    parts = []
    for k in range(4):
        th = math.radians(45 + 90 * k)
        d = (math.cos(th), math.sin(th))
        n = (-d[1], d[0])
        a = (cx + w * (d[0] - n[0]), cy + w * (d[1] - n[1]))
        b = (cx + L * d[0] - w * n[0], cy + L * d[1] - w * n[1])
        c = (cx + L * d[0] + w * n[0], cy + L * d[1] + w * n[1])
        parts.append(("M" if k == 0 else "L") + f"{f(a[0])} {f(a[1])} L{f(b[0])} {f(b[1])} "
                     f"A{f(w)} {f(w)} 0 0 0 {f(c[0])} {f(c[1])}")
    return " ".join(parts) + "Z"


def gear(cx=12, cy=12, n=8, ro=9.6, ri=7.4, tooth=0.42, base=0.6):
    pts = []
    step = 2 * math.pi / n
    for i in range(n):
        a0 = i * step - math.pi / 2
        # base of tooth (on inner radius) wider than top
        for ang, r in ((a0 - base * step / 2, ri), (a0 - tooth * step / 2, ro),
                       (a0 + tooth * step / 2, ro), (a0 + base * step / 2, ri)):
            pts.append((cx + r * math.cos(ang), cy + r * math.sin(ang)))
    # inner arcs between teeth
    d = ""
    for i in range(n):
        p = pts[4 * i:4 * i + 4]
        nxt = pts[(4 * i + 4) % len(pts)]
        if i == 0:
            d += f"M{f(p[0][0])} {f(p[0][1])} "
        d += f"L{f(p[1][0])} {f(p[1][1])} A{f(ro)} {f(ro)} 0 0 1 {f(p[2][0])} {f(p[2][1])} L{f(p[3][0])} {f(p[3][1])} "
        d += f"A{f(ri)} {f(ri)} 0 0 1 {f(nxt[0])} {f(nxt[1])} "
    return d + "Z"


def star(cx=12, cy=12.6, ro=9.6, ri=4.2):
    pts = []
    for i in range(10):
        a = -math.pi / 2 + i * math.pi / 5
        r = ro if i % 2 == 0 else ri
        pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return poly(pts, True)


def arc_pt(cx, cy, r, deg):
    a = math.radians(deg)
    return cx + r * math.cos(a), cy + r * math.sin(a)


def radiowaves():
    out = [dot(12, 9.5, 1.8), '<path d="M12 11.3 V20.5"/>']
    for r, op in ((4.6, 1), (8.3, 1)):
        for side in (-1, 1):
            base = 0 if side == 1 else 180
            a0, a1 = base - 42, base + 42
            p0 = arc_pt(12, 9.5, r, a0)
            p1 = arc_pt(12, 9.5, r, a1)
            out.append(f'<path d="M{f(p0[0])} {f(p0[1])} A{f(r)} {f(r)} 0 0 1 {f(p1[0])} {f(p1[1])}"/>')
    return "".join(out)




G = {}

# ---- navigation / toolbar
G["chevron.left"] = '<path d="M15 4.5 L7.8 12 L15 19.5"/>'
G["chevron.right"] = '<path d="M9 4.5 L16.2 12 L9 19.5"/>'
G["chevron.up"] = '<path d="M4.5 15.6 L12 8.4 L19.5 15.6"/>'
G["chevron.down"] = '<path d="M4.5 8.4 L12 15.6 L19.5 8.4"/>'
G["chevron.up.down"] = '<path d="M7.8 9.4 L12 5.2 L16.2 9.4"/><path d="M7.8 14.6 L12 18.8 L16.2 14.6"/>'
G["square.grid.2x2"] = "".join(
    f'<rect x="{x}" y="{y}" width="7.4" height="7.4" rx="2"/>' for y in (3.2, 13.4) for x in (3.2, 13.4))
G["list.bullet"] = "".join(dot(4.6, y, 1.35) + f'<path d="M9 {y} H20.5"/>' for y in (5.5, 12, 18.5))
G["rectangle.split.3x1"] = ('<rect x="2.5" y="4.5" width="19" height="15" rx="3"/>'
                            '<path d="M8.83 4.5 V19.5 M15.17 4.5 V19.5"/>')
G["rectangle.gallery"] = ('<rect x="3" y="3" width="18" height="12" rx="2.6"/>' +
                          "".join(f'<rect x="{f(x)}" y="17.6" width="4.8" height="3.4" rx="1.1" {F}/>'
                                  for x in (2.15, 9.6, 17.05)))
G["square.grid.3x1.below.line.grid.1x2"] = (
    "".join(f'<rect x="{f(x)}" y="3" width="4.8" height="4.8" rx="1.3" {F}/>' for x in (3, 9.6, 16.2)) +
    '<path d="M3.2 11.4 H20.8"/>' +
    '<path d="M7.6 15.6 H20.8 M7.6 19.8 H20.8"/>' + dot(4.4, 15.6, 1.3) + dot(4.4, 19.8, 1.3))
G["square.and.arrow.up"] = ('<path d="M8.6 9.2 H7.2 A2.2 2.2 0 0 0 5 11.4 V19 A2.2 2.2 0 0 0 7.2 21.2 H16.8 '
                            'A2.2 2.2 0 0 0 19 19 V11.4 A2.2 2.2 0 0 0 16.8 9.2 H15.4"/>'
                            '<path d="M12 14.2 V2.6 M8.4 6 L12 2.6 L15.6 6"/>')
G["tag"] = ('<path d="M3.4 4.9 V11 A1.6 1.6 0 0 0 3.87 12.13 L11.9 20.16 A1.6 1.6 0 0 0 14.16 20.16 '
            'L20.16 14.16 A1.6 1.6 0 0 0 20.16 11.9 L12.13 3.87 A1.6 1.6 0 0 0 11 3.4 H4.9 A1.5 1.5 0 0 0 3.4 4.9 Z"/>'
            + dot(8, 8, 1.55))
G["ellipsis.circle"] = '<circle cx="12" cy="12" r="9.5"/>' + "".join(dot(x, 12, 1.3) for x in (7.6, 12, 16.4))
G["ellipsis"] = "".join(dot(x, 12, 1.65) for x in (5, 12, 19))
G["magnifyingglass"] = '<circle cx="10.4" cy="10.4" r="6.9"/><path d="M15.4 15.4 L20.6 20.6" stroke-width="1.9"/>'
G["xmark"] = '<path d="M6 6 L18 18 M18 6 L6 18"/>'
G["xmark.circle.fill"] = (f'<path fill-rule="evenodd" {F} d="M12 2 A10 10 0 1 1 11.99 2 Z '
                          + xmark_cutout(12, 12, 5.0, 0.95) + '"/>')
G["plus"] = '<path d="M12 4.5 V19.5 M4.5 12 H19.5"/>'
G["minus"] = '<path d="M4.5 12 H19.5"/>'
G["checkmark"] = '<path d="M4.6 12.8 L9.6 18 L19.4 5.8"/>'



def arrow_cw():
    cx, cy, r = 12, 12.8, 7.8
    a_start = -45   # tail (upper right), then clockwise around through bottom/left to the top
    p0 = arc_pt(cx, cy, r, a_start)
    p1 = arc_pt(cx, cy, r, -88)
    # clockwise in screen coordinates == increasing angle == sweep-flag 1
    body = f'<path d="M{f(p0[0])} {f(p0[1])} A{f(r)} {f(r)} 0 1 1 {f(p1[0])} {f(p1[1])}"/>'
    # arrowhead at the top pointing right (tangent of clockwise motion at the top is +x)
    tipx, tipy = p1[0] + 0.4, p1[1]
    head = f'<path d="M{f(tipx-3.4)} {f(tipy-3.4)} L{f(tipx)} {f(tipy)} L{f(tipx-3.4)} {f(tipy+3.4)}"/>'
    return body + head


G["arrow.clockwise"] = arrow_cw()
G["arrow.uturn.backward"] = ('<path d="M8.6 14.2 L4 9.6 L8.6 5"/>'
                             '<path d="M4 9.6 H14.6 A5.4 5.4 0 0 1 14.6 20.4 H10.6"/>')
G["sidebar.left"] = ('<rect x="2.5" y="4.5" width="19" height="15" rx="3"/><path d="M9.3 4.5 V19.5"/>'
                     '<path d="M5.1 8.3 H6.7 M5.1 11.1 H6.7 M5.1 13.9 H6.7" stroke-width="1.4"/>')
G["info.circle"] = '<circle cx="12" cy="12" r="9.5"/><path d="M12 10.8 V16.8"/>' + dot(12, 7.6, 1.2)
G["eye"] = ('<path d="M2.4 12 C4.6 7.6 8 5.4 12 5.4 C16 5.4 19.4 7.6 21.6 12 C19.4 16.4 16 18.6 12 18.6 '
            'C8 18.6 4.6 16.4 2.4 12 Z"/><circle cx="12" cy="12" r="3.4"/>' + dot(12, 12, 1.1))
G["trash"] = ('<path d="M3.6 6.2 H20.4"/><path d="M8.9 6.2 V4.4 A1 1 0 0 1 9.9 3.4 H14.1 A1 1 0 0 1 15.1 4.4 V6.2"/>'
              '<path d="M5.6 6.2 L6.6 19.1 A2 2 0 0 0 8.6 20.9 H15.4 A2 2 0 0 0 17.4 19.1 L18.4 6.2"/>'
              '<path d="M10 10 V17 M14 10 V17"/>')
FOLDER = ('M3 17.6 V6.2 A2 2 0 0 1 5 4.2 H8.5 A2 2 0 0 1 10.05 4.94 L11.4 6.6 H19 A2 2 0 0 1 21 8.6 '
          'V17.6 A2 2 0 0 1 19 19.6 H5 A2 2 0 0 1 3 17.6 Z')
G["folder"] = f'<path d="{FOLDER}"/><path d="M3 9.6 H21"/>'
G["folder.badge.plus"] = ('<path d="M21 11.4 V8.6 A2 2 0 0 0 19 6.6 H11.4 L10.05 4.94 A2 2 0 0 0 8.5 4.2 H5 '
                          'A2 2 0 0 0 3 6.2 V17.6 A2 2 0 0 0 5 19.6 H12.6"/><path d="M3 9.6 H21"/>'
                          '<path d="M18 14 V21.2 M14.4 17.6 H21.6"/>')
G["doc"] = doc_path()
G["doc.text"] = doc_path() + '<path d="M8.5 12.2 H15.5 M8.5 15.2 H15.5 M8.5 18.2 H12.8" stroke-width="1.5"/>'
G["doc.on.doc"] = ('<path d="M7.4 17.2 H6 A2 2 0 0 1 4 15.2 V4.6 A2 2 0 0 1 6 2.6 H13.2 A2 2 0 0 1 15.2 4.6 V6"/>'
                   + doc_path(8.6, 6.8, 20, 21.6, 4.0, 2.0))
G["pencil"] = ('<path d="M4 20 L5 15.6 L15.9 4.7 A1.8 1.8 0 0 1 18.45 4.7 L19.3 5.55 A1.8 1.8 0 0 1 19.3 8.1 '
               'L8.4 19 Z"/><path d="M14.2 6.4 L17.6 9.8"/>')


def link():
    inner = ('<path d="M10.4 8.2 H7 A3.8 3.8 0 0 0 7 15.8 H10.4"/>'
             '<path d="M13.6 8.2 H17 A3.8 3.8 0 0 1 17 15.8 H13.6"/>'
             '<path d="M8.6 12 H15.4"/>')
    return f'<g transform="rotate(-45 12 12)">{inner}</g>'


G["link"] = link()
G["arrow.down.circle"] = ('<circle cx="12" cy="12" r="9.5"/><path d="M12 6.8 V16.6"/>'
                          '<path d="M8.2 12.9 L12 16.7 L15.8 12.9"/>')
G["play.fill"] = '<path d="M7.6 5 L18.6 12 L7.6 19 Z" fill="#000" stroke-width="2.2"/>'
G["pause.fill"] = (f'<rect x="6.2" y="4.6" width="4.2" height="14.8" rx="1.3" {F}/>'
                   f'<rect x="13.6" y="4.6" width="4.2" height="14.8" rx="1.3" {F}/>')
G["stop.circle"] = f'<circle cx="12" cy="12" r="9.5"/><rect x="8.5" y="8.5" width="7" height="7" rx="1.4" {F}/>'
G["lock.fill"] = (f'<path d="M8 10.4 V7.6 A4 4 0 0 1 16 7.6 V10.4"/>'
                  f'<rect x="5" y="10" width="14" height="11.2" rx="2.4" {F}/>')
G["gearshape"] = f'<path d="{gear()}"/><circle cx="12" cy="12" r="3"/>'
G["square.and.pencil"] = ('<path d="M11.2 4.6 H6.6 A2.2 2.2 0 0 0 4.4 6.8 V17.4 A2.2 2.2 0 0 0 6.6 19.6 H17.2 '
                          'A2.2 2.2 0 0 0 19.4 17.4 V12.8"/>'
                          '<path d="M10 14 L10.55 11.25 L18.75 3.05 A1.5 1.5 0 0 1 20.95 5.25 L12.75 13.45 Z"/>')
G["star"] = f'<path d="{star()}"/>'
G["exclamationmark.triangle"] = ('<path d="M10.27 4.1 A2 2 0 0 1 13.73 4.1 L21.2 17.1 A2 2 0 0 1 19.47 20.1 '
                                 'H4.53 A2 2 0 0 1 2.8 17.1 Z"/><path d="M12 9.2 V13.8"/>' + dot(12, 16.9, 1.15))
G["questionmark.circle"] = ('<circle cx="12" cy="12" r="9.5"/>'
                            '<path d="M9.3 9.5 A2.75 2.75 0 1 1 13.3 11.95 C12.5 12.35 12 12.9 12 13.8 V14.3"/>'
                            + dot(12, 17.1, 1.15))
G["eject"] = '<path d="M12 4.4 L19.2 13 H4.8 Z"/><path d="M4.8 18.4 H19.2"/>'
G["externaldrive"] = ('<rect x="2.5" y="5.6" width="19" height="12.8" rx="3"/><path d="M2.5 12.4 H21.5"/>'
                      + dot(17.6, 15.4, 1.1) + '<path d="M6 15.4 H11" stroke-width="1.5"/>')
G["internaldrive"] = ('<rect x="2.5" y="6.8" width="19" height="10.4" rx="2.6"/>'
                      '<path d="M6 12 H12" stroke-width="1.5"/>' + dot(17.2, 12, 1.2))
G["network"] = ('<circle cx="12" cy="12" r="9.5"/><ellipse cx="12" cy="12" rx="4" ry="9.5"/>'
                '<path d="M2.5 12 H21.5 M4 7 H20 M4 17 H20" stroke-width="1.5"/>')
G["icloud"] = ('<path d="M7.1 18.6 H17.3 A3.9 3.9 0 0 0 17.75 10.83 A5.7 5.7 0 0 0 6.85 9.6 '
               'A4.5 4.5 0 0 0 7.1 18.6 Z"/>')
G["desktopcomputer"] = ('<rect x="2.5" y="3.6" width="19" height="13" rx="2.2"/>'
                        '<path d="M10.2 16.6 L9.6 20.4 M13.8 16.6 L14.4 20.4 M7.8 20.4 H16.2"/>')
G["applications"] = ('<path d="M5.6 20 L13.3 3.6"/><path d="M18.4 20 L10.7 3.6"/>'
                     '<path d="M4.4 15 H19.6"/>')
G["clock"] = '<circle cx="12" cy="12" r="9.5"/><path d="M12 6.4 V12 L15.6 14.2"/>'
G["house"] = ('<path d="M3.2 11.2 L12 3.6 L20.8 11.2"/>'
              '<path d="M5.8 9.2 V19 A1.6 1.6 0 0 0 7.4 20.6 H10 V15.4 A1 1 0 0 1 11 14.4 H13 A1 1 0 0 1 14 15.4 '
              'V20.6 H16.6 A1.6 1.6 0 0 0 18.2 19 V9.2"/>')
G["antenna.radiowaves"] = radiowaves()
G["person.2"] = ('<circle cx="9" cy="8" r="3.4"/>'
                 '<path d="M2.6 19.8 C2.6 16.4 5.4 14.2 9 14.2 C12.6 14.2 15.4 16.4 15.4 19.8 Z"/>'
                 '<path d="M14.6 4.9 A2.9 2.9 0 1 1 15.6 10.8"/>'
                 '<path d="M16.6 13.9 C19.5 14.1 21.4 16 21.4 18.9 V19.8 H18"/>')
G["photo"] = ('<rect x="2.5" y="4.5" width="19" height="15" rx="2.6"/>'
              '<path d="M2.9 17.6 L7.7 12.8 A1 1 0 0 1 9.1 12.8 L12.8 16.5 L14.7 14.6 A1 1 0 0 1 16.1 14.6 L21.1 19.4"/>'
              '<circle cx="15.6" cy="9.4" r="1.7"/>')
G["music.note"] = ('<ellipse cx="8.6" cy="17.3" rx="3.4" ry="2.7" transform="rotate(-18 8.6 17.3)" fill="#000"/>'
                   '<path d="M11.7 17 V3.8 L18 5.6 V9.4 L11.7 7.6" stroke-linejoin="round"/>'
                   f'<path d="M11.7 3.8 L18 5.6 V9.4 L11.7 7.6 Z" fill="#000"/>')
G["film"] = ('<rect x="3.6" y="2.6" width="16.8" height="18.8" rx="2.4"/>'
             '<path d="M7.8 2.6 V21.4 M16.2 2.6 V21.4 M3.6 12 H20.4 M3.6 7.3 H7.8 M3.6 16.7 H7.8 M16.2 7.3 H20.4 M16.2 16.7 H20.4"/>')
G["server.rack"] = ('<rect x="2.5" y="3.6" width="19" height="7.4" rx="2.2"/>'
                    '<rect x="2.5" y="13" width="19" height="7.4" rx="2.2"/>'
                    + dot(6.6, 7.3, 1.1) + dot(6.6, 16.7, 1.1) +
                    '<path d="M13 7.3 H18 M13 16.7 H18" stroke-width="1.5"/>')
G["circle.fill"] = f'<circle cx="12" cy="12" r="10" {F}/>'
G["circle"] = '<circle cx="12" cy="12" r="9.5"/>'
G["arrow.up.arrow.down"] = ('<path d="M7.6 19.2 V4.6 M3.9 8.3 L7.6 4.6 L11.3 8.3"/>'
                            '<path d="M16.4 4.8 V19.4 M12.7 15.7 L16.4 19.4 L20.1 15.7"/>')


def sliders():
    out = []
    for y, kx in ((6, 15), (12, 8.5), (18, 13)):
        r = 2.3
        out.append(f'<path d="M3.2 {y} H{f(kx-r)} M{f(kx+r)} {y} H20.8"/>')
        out.append(f'<circle cx="{f(kx)}" cy="{y}" r="{r}"/>')
    return "".join(out)


G["slider.horizontal.3"] = sliders()
G["speaker.wave.2"] = ('<path d="M3.4 9.6 V14.4 A1 1 0 0 0 4.4 15.4 H7 L11.1 18.9 A.6 .6 0 0 0 12.1 18.45 V5.55 '
                       'A.6 .6 0 0 0 11.1 5.1 L7 8.6 H4.4 A1 1 0 0 0 3.4 9.6 Z"/>'
                       '<path d="M15.4 9 A4.2 4.2 0 0 1 15.4 15"/><path d="M17.9 6.3 A8 8 0 0 1 17.9 17.7"/>')
G["archivebox"] = ('<rect x="2.6" y="3.6" width="18.8" height="5" rx="1.4"/>'
                   '<path d="M4.2 8.6 V18.4 A2.2 2.2 0 0 0 6.4 20.6 H17.6 A2.2 2.2 0 0 0 19.8 18.4 V8.6"/>'
                   '<path d="M9.8 12.4 H14.2"/>')
G["square.on.square"] = ('<path d="M15.2 6.4 V5 A2.2 2.2 0 0 0 13 2.8 H5 A2.2 2.2 0 0 0 2.8 5 V13 '
                         'A2.2 2.2 0 0 0 5 15.2 H6.4"/><rect x="8.8" y="8.8" width="12.4" height="12.4" rx="2.4"/>')

# Open rings, concentric around the centre dot. The gap faces down.
G["airdrop"] = dot(12, 12, 1.65) + "".join(
    f'<path d="M{f(12-r/2)} {f(12+r*math.sqrt(3)/2)} A{r} {r} 0 1 1 {f(12+r/2)} {f(12+r*math.sqrt(3)/2)}"/>'
    for r in (4.4, 7.4, 10.4)
)
G["envelope"] = ('<rect x="2" y="5" width="20" height="14" rx="2.5"/>'
                 '<path d="M3 6 L10.6 12.25 Q12 13.3 13.4 12.25 L21 6 M3 18 L9.2 11 M21 18 L14.8 11"/>')

ALIASES = {"app.badge": "applications"}


def const_name(n):
    return n.upper().replace(".", "_")


def wrap(body):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" '
            f'stroke="#000" stroke-width="{SW}" stroke-linecap="round" stroke-linejoin="round">{body}</svg>')


def main():
    os.makedirs(PREVIEW, exist_ok=True)
    for fn in os.listdir(PREVIEW):
        os.remove(os.path.join(PREVIEW, fn))
    lines = [
        "//! Monochrome symbol glyphs (24x24 SVG) used across the Finder UI.",
        "//!",
        "//! Original artwork drawn for this project in a \"regular weight\" geometric style",
        "//! (1.7 unit rounded strokes on a 24 unit grid). Every glyph is a single colour (black)",
        "//! so it can be rasterised as an alpha mask and tinted at draw time. Compatible with",
        "//! resvg/usvg 0.51: no CSS, text, filters, gradients or external references.",
        "",
    ]
    for n, body in G.items():
        svg = wrap(body)
        assert '"##' not in svg
        lines.append(f"/// `{n}`")
        lines.append(f'pub const {const_name(n)}: &str = r##"{svg}"##;')
        lines.append("")
        with open(os.path.join(PREVIEW, n + ".svg"), "w") as fh:
            fh.write(svg)
    lines.append("/// Every glyph as `(dotted name, svg source)`, in a stable order.")
    lines.append("pub const ALL: &[(&str, &str)] = &[")
    for n in G:
        lines.append(f'    ("{n}", {const_name(n)}),')
    lines.append("];")
    lines.append("")
    lines.append("/// Looks up a glyph by its lowercase dotted name (e.g. `\"chevron.left\"`).")
    lines.append("pub fn by_name(name: &str) -> Option<&'static str> {")
    lines.append("    Some(match name {")
    for n in G:
        lines.append(f'        "{n}" => {const_name(n)},')
    for a, t in ALIASES.items():
        lines.append(f'        "{a}" => {const_name(t)},')
    lines.append("        _ => return None,")
    lines.append("    })")
    lines.append("}")
    lines.append("")
    lines.append("#[cfg(test)]")
    lines.append("mod tests {")
    lines.append("    use super::*;")
    lines.append("")
    lines.append("    #[test]")
    lines.append("    fn every_glyph_is_reachable_by_name() {")
    lines.append("        for (name, svg) in ALL {")
    lines.append("            assert_eq!(by_name(name), Some(*svg), \"{name}\");")
    lines.append("            assert!(svg.starts_with(\"<svg\") && svg.ends_with(\"</svg>\"), \"{name}\");")
    lines.append("        }")
    lines.append("        assert!(by_name(\"no.such.symbol\").is_none());")
    lines.append("    }")
    lines.append("}")
    with open(OUT_RS, "w") as fh:
        fh.write("\n".join(lines) + "\n")
    print(len(G), "glyphs")


if __name__ == "__main__":
    main()
