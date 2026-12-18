#!/usr/bin/env python3
"""Generates the original full-colour file icons in crates/finder/assets/icons/."""
import math, os, re, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import gen_symbols as GS  # noqa: E402

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "crates", "finder", "assets", "icons")
os.makedirs(OUT, exist_ok=True)


def f(v):
    s = f"{v:.2f}".rstrip("0").rstrip(".")
    return "0" if s == "-0" else s


def lg(id, x1, y1, x2, y2, stops, user=True):
    st = "".join(f'<stop offset="{o}" stop-color="{c}"' + (f' stop-opacity="{a}"' if a != 1 else "") + "/>"
                 for o, c, a in [(s + (1,))[:3] for s in stops])
    u = ' gradientUnits="userSpaceOnUse"' if user else ""
    return f'<linearGradient id="{id}" x1="{f(x1)}" y1="{f(y1)}" x2="{f(x2)}" y2="{f(y2)}"{u}>{st}</linearGradient>'


def rg(id, cx, cy, r, stops, fx=None, fy=None):
    st = "".join(f'<stop offset="{o}" stop-color="{c}"' + (f' stop-opacity="{a}"' if a != 1 else "") + "/>"
                 for o, c, a in [(s + (1,))[:3] for s in stops])
    fo = f' fx="{f(fx)}" fy="{f(fy)}"' if fx is not None else ""
    return (f'<radialGradient id="{id}" cx="{f(cx)}" cy="{f(cy)}" r="{f(r)}"{fo} '
            f'gradientUnits="userSpaceOnUse">{st}</radialGradient>')


BLUR = ('<filter id="blur" x="-20%" y="-20%" width="140%" height="140%" color-interpolation-filters="sRGB">'
        '<feGaussianBlur stdDeviation="2.2"/></filter>')


def shadow(shape_d, dy=2.0, op=0.22):
    """Soft drop shadow from a silhouette path (light comes from the top)."""
    return f'<path d="{shape_d}" fill="#000" opacity="{op}" transform="translate(0 {f(dy)})" filter="url(#blur)"/>'


def svg(defs, body):
    return ('<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128" viewBox="0 0 128 128">'
            f'<defs>{defs}</defs>{body}</svg>\n')


FILES = {}


def write(name, content):
    FILES[name] = content
    with open(os.path.join(OUT, name), "w") as fh:
        fh.write(content)


def glyph(name, cx, cy, size, color, sw=2.0, opacity=1.0):
    """Embed one of our 24-unit symbol glyphs, scaled and recoloured."""
    body = re.search(r"<svg[^>]*>(.*)</svg>", GS.wrap(GS.G[name]), re.S).group(1)
    body = body.replace("#000", color)
    s = size / 24
    op = f' opacity="{opacity}"' if opacity != 1 else ""
    return (f'<g transform="translate({f(cx - 12 * s)} {f(cy - 12 * s)}) scale({f(s)})" fill="none" '
            f'stroke="{color}" stroke-width="{sw}" stroke-linecap="round" stroke-linejoin="round"{op}>{body}</g>')


# ----------------------------------------------------------------------------------------- folders
FOLDER_BACK = ("M16 20 H41 C44.2 20 46 21.1 48.2 23.6 L50.6 26.3 C52.4 28.3 54 29 57.2 29 H112 "
               "A8 8 0 0 1 120 37 V102 A8 8 0 0 1 112 110 H16 A8 8 0 0 1 8 102 V28 A8 8 0 0 1 16 20 Z")
FOLDER_FRONT = "M14 38 H114 A6 6 0 0 1 120 44 V102 A8 8 0 0 1 112 110 H16 A8 8 0 0 1 8 102 V44 A6 6 0 0 1 14 38 Z"

PAL = {
    "light": dict(back=("#5BAFEF", "#3B8FDD"), front=("#94D3FC", "#62B2F1"), hi="#E2F5FF", hi_op=0.9,
                  edge="#3F93DD", glyph="#3A88D2", ghi="#D8F1FF", sheet="#F3F8FC"),
    "dark": dict(back=("#2F80D2", "#1C5FB0"), front=("#5FB0F3", "#2F84DA"), hi="#A6DAFF", hi_op=0.7,
                 edge="#1C5FB0", glyph="#1D63B4", ghi="#8DCBFF", sheet="#D9E6F2"),
}

FOLDER_GLYPHS = {
    "desktop": "desktopcomputer", "documents": "doc.text", "downloads": "arrow.down.circle",
    "applications": "applications", "home": "house", "music": "music.note", "pictures": "photo",
    "movies": "film", "public": "person.2",
}


def folder(variant="light", glyph_name=None, open_=False):
    p = PAL[variant]
    defs = (BLUR + lg("back", 0, 20, 0, 110, [(0, p["back"][0]), (1, p["back"][1])]) +
            lg("front", 0, 38, 0, 110, [(0, p["front"][0]), (1, p["front"][1])]) +
            lg("shade", 0, 84, 0, 110, [(0, "#000", 0), (1, "#000", 0.08)]) +
            lg("paper", 0, 30, 0, 50, [(0, "#FFFFFF"), (1, p["sheet"])]))
    b = shadow(FOLDER_BACK, 2.0, 0.2)
    b += f'<path d="{FOLDER_BACK}" fill="url(#back)"/>'
    # faint inner lip on the back panel just above the front panel
    if open_:
        b += '<rect x="18" y="33" width="90" height="40" rx="3" fill="#000" opacity="0.08"/>'
        b += '<rect x="20" y="31" width="90" height="40" rx="3" fill="url(#paper)"/>'
        b += '<rect x="16" y="36" width="94" height="40" rx="3" fill="url(#paper)" stroke="#000" stroke-opacity="0.06"/>'
        front = "M9 51 H119 A5 5 0 0 1 123.9 57 L120 102.6 A8 8 0 0 1 112 110 H16 A8 8 0 0 1 8 102.6 L4.1 57 A5 5 0 0 1 9 51 Z"
        b += shadow(front, 1.0, 0.18)
        b += f'<path d="{front}" fill="url(#front)"/>'
        b += f'<path d="{front}" fill="url(#shade)"/>'
        b += f'<path d="M9.5 52 H118.5" stroke="{p["hi"]}" stroke-opacity="{p["hi_op"]}" stroke-width="1.6" stroke-linecap="round"/>'
    else:
        b += f'<path d="{FOLDER_FRONT}" fill="#000" opacity="0.12" transform="translate(0 -1.2)"/>'
        b += f'<path d="{FOLDER_FRONT}" fill="url(#front)"/>'
        b += f'<path d="{FOLDER_FRONT}" fill="url(#shade)"/>'
        b += (f'<path d="M14 38.9 H114" stroke="{p["hi"]}" stroke-opacity="{p["hi_op"]}" stroke-width="1.6" '
              'stroke-linecap="round"/>')
        b += (f'<path d="M8.6 104 A8 8 0 0 0 16 109.4 H112 A8 8 0 0 0 119.4 104" fill="none" stroke="{p["edge"]}" '
              'stroke-opacity="0.35" stroke-width="1.2"/>')
    if glyph_name:
        g = FOLDER_GLYPHS[glyph_name]
        size = 46
        cy = 75
        # inset look: light catch on the lower edge, darker glyph on top
        b += glyph(g, 64, cy + 1.2, size, p["ghi"], sw=2.3, opacity=0.6)
        b += glyph(g, 64, cy, size, p["glyph"], sw=2.3)
    return svg(defs, b)


write("folder.svg", folder("light"))
write("folder-dark.svg", folder("dark"))
for k in FOLDER_GLYPHS:
    write(f"folder-{k}.svg", folder("light", k))
    write(f"folder-{k}-dark.svg", folder("dark", k))
write("folder-generic-open.svg", folder("light", open_=True))

# --------------------------------------------------------------------------------------- documents
L, T, R, B, FOLD, RR = 22, 10, 106, 118, 22, 6
SHEET = (f"M{L+RR} {T} H{R-FOLD} L{R} {T+FOLD} V{B-RR} A{RR} {RR} 0 0 1 {R-RR} {B} H{L+RR} "
         f"A{RR} {RR} 0 0 1 {L} {B-RR} V{T+RR} A{RR} {RR} 0 0 1 {L+RR} {T} Z")
FLAP = f"M{R-FOLD} {T} V{T+FOLD-5} A5 5 0 0 0 {R-FOLD+5} {T+FOLD} H{R} Z"


def document(content="", content_defs="", dark=False):
    if dark:
        sheet = [(0, "#3A3A3E"), (1, "#1D1D20")]
        flap = [(0, "#6A6A70"), (1, "#4A4A50")]
        edge = "#141416"
    else:
        sheet = [(0, "#FFFFFF"), (1, "#F2F2F5")]
        flap = [(0, "#FAFAFC"), (1, "#D9D9DF")]
        edge = "#B9B9C0"
    defs = (BLUR + lg("sheet", 0, T, 0, B, sheet) + lg("flap", R - FOLD, T + FOLD, R - 6, T + 6, flap)
            + content_defs)
    b = shadow(SHEET, 1.8, 0.2)
    b += f'<path d="{SHEET}" fill="url(#sheet)"/>'
    b += content
    # shadow cast by the folded corner onto the sheet
    b += (f'<path d="M{R-FOLD} {T+FOLD-4} A5 5 0 0 0 {R-FOLD+5} {T+FOLD} H{R} V{T+FOLD+2.5} H{R-FOLD+4} '
          f'A6.5 6.5 0 0 1 {R-FOLD-1.2} {T+FOLD-3} Z" fill="#000" opacity="0.07"/>')
    b += f'<path d="{FLAP}" fill="url(#flap)"/>'
    b += f'<path d="{SHEET}" fill="none" stroke="{edge}" stroke-opacity="0.75" stroke-width="1"/>'
    b += f'<path d="{FLAP}" fill="none" stroke="{edge}" stroke-opacity="0.6" stroke-width="0.8" stroke-linejoin="round"/>'
    return svg(defs, b)


def text_lines(y0, y1, x0=34, x1=94, step=8, color="#C7C7CC", w=3, short_every=4):
    out = []
    i = 0
    y = y0
    while y <= y1:
        xe = x1 if (i + 1) % short_every else x0 + (x1 - x0) * 0.6
        out.append(f"M{x0} {f(y)} H{f(xe)}")
        y += step
        i += 1
    return f'<path d="{" ".join(out)}" stroke="{color}" stroke-width="{w}" stroke-linecap="round"/>'


write("doc-generic.svg", document())
write("doc-text.svg", document(text_lines(40, 104)))

# PDF: red label band with letters drawn as strokes
pdf_letters = ("M46.5 92 V78 H52.5 A4 4 0 0 1 52.5 86 H46.5 "
               "M61 78 V92 H64.5 A6.5 7 0 0 0 64.5 78 Z "
               "M76 92 V78 H83.5 M76 85 H82")
write("doc-pdf.svg", document(
    text_lines(38, 62, step=8) +
    '<rect x="32" y="72" width="64" height="26" rx="5" fill="url(#red)"/>'
    f'<path d="{pdf_letters}" fill="none" stroke="#FFFFFF" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round"/>',
    lg("red", 0, 72, 0, 98, [(0, "#FF5A4F"), (1, "#D92A22")])))

write("doc-image.svg", document(
    '<clipPath id="ph"><rect x="31" y="40" width="66" height="50" rx="4"/></clipPath>'
    '<g clip-path="url(#ph)">'
    '<rect x="31" y="40" width="66" height="50" fill="url(#sky)"/>'
    '<circle cx="82" cy="54" r="6" fill="#FFD43B"/>'
    '<path d="M28 78 C40 66 50 64 62 72 C72 78 80 70 100 74 V92 H28 Z" fill="#86CF6B"/>'
    '<path d="M28 84 C44 74 58 76 72 82 C82 86 92 82 100 80 V92 H28 Z" fill="#3E9E4C"/>'
    '</g><rect x="31" y="40" width="66" height="50" rx="4" fill="none" stroke="#000" stroke-opacity="0.15"/>',
    lg("sky", 0, 40, 0, 90, [(0, "#7CC6FF"), (1, "#DDF2FF")])))

note = ('<ellipse cx="49" cy="90" rx="9" ry="6.8" transform="rotate(-22 49 90)" fill="url(#pink)"/>'
        '<ellipse cx="81" cy="83" rx="9" ry="6.8" transform="rotate(-22 81 83)" fill="url(#pink)"/>'
        '<path d="M53.8 88 V51 L89.8 43 V81 H85.8 V52 L57.8 58.2 V88 Z" fill="url(#pink)"/>'
        '<path d="M53.8 51 L89.8 43 V52.5 L53.8 60.5 Z" fill="url(#pink)"/>')
write("doc-audio.svg", document(note, lg("pink", 40, 40, 90, 100, [(0, "#FF6F8E"), (1, "#E3214E")])))

holes = "".join(f'<rect x="{x}" y="{y}" width="5" height="4" rx="1" fill="#FFFFFF" fill-opacity="0.85"/>'
                for x in range(36, 92, 9) for y in (49, 87))
write("doc-video.svg", document(
    '<rect x="30" y="44" width="68" height="50" rx="6" fill="url(#film)"/>' + holes +
    '<path d="M58 60.5 L74 69 L58 77.5 Z" fill="#FFFFFF" stroke="#FFFFFF" stroke-width="3" stroke-linejoin="round"/>',
    lg("film", 0, 44, 0, 94, [(0, "#6A5AE0"), (1, "#3B2FA8")])))

teeth = "".join(
    f'<rect x="{60 if i % 2 == 0 else 64}" y="{12 + i * 4.4:.1f}" width="4" height="2.8" rx="0.8" fill="url(#metal)"/>'
    for i in range(13))
write("doc-archive.svg", document(
    teeth +
    '<rect x="57" y="69" width="14" height="22" rx="3.5" fill="url(#metal)" stroke="#6E6E76" stroke-width="1"/>'
    '<rect x="61" y="77" width="6" height="9" rx="2" fill="#F2F2F5" stroke="#6E6E76" stroke-width="0.8"/>',
    lg("metal", 56, 0, 72, 0, [(0, "#9A9AA2"), (0.5, "#D4D4DA"), (1, "#86868E")])))

write("doc-code.svg", document(
    '<path d="M48 54 L34 68 L48 82 M80 54 L94 68 L80 82 M70 48 L58 88" fill="none" stroke="url(#code)" '
    'stroke-width="6" stroke-linecap="round" stroke-linejoin="round"/>',
    lg("code", 34, 48, 94, 88, [(0, "#7A6CF7"), (1, "#3D63DD")])))

grid = []
for x in (32, 48, 64, 80, 96):
    grid.append(f"M{x} 42 V102")
for y in range(42, 103, 10):
    grid.append(f"M32 {y} H96")
write("doc-spreadsheet.svg", document(
    '<rect x="32" y="42" width="64" height="10" fill="#34C759"/>'
    '<rect x="32" y="52" width="16" height="50" fill="#34C759" fill-opacity="0.18"/>'
    f'<path d="{" ".join(grid)}" stroke="#2BA84A" stroke-opacity="0.7" stroke-width="1.4" fill="none"/>'))

write("doc-presentation.svg", document(
    '<rect x="29" y="44" width="70" height="46" rx="5" fill="url(#slide)"/>'
    '<rect x="37" y="52" width="34" height="5" rx="2.5" fill="#FFFFFF"/>'
    '<rect x="37" y="61" width="22" height="3.5" rx="1.75" fill="#FFFFFF" fill-opacity="0.75"/>'
    '<rect x="66" y="71" width="6" height="12" rx="1.5" fill="#FFFFFF" fill-opacity="0.9"/>'
    '<rect x="75" y="65" width="6" height="18" rx="1.5" fill="#FFFFFF" fill-opacity="0.9"/>'
    '<rect x="84" y="59" width="6" height="24" rx="1.5" fill="#FFFFFF" fill-opacity="0.9"/>'
    '<path d="M64 90 V100 M56 101 H72" stroke="#B9B9C0" stroke-width="3" stroke-linecap="round"/>',
    lg("slide", 0, 44, 0, 90, [(0, "#FFAE34"), (1, "#F07A0C")])))

write("doc-word.svg", document(
    '<path d="M34 42 H74" stroke="#2F7CF6" stroke-width="5.5" stroke-linecap="round"/>' +
    text_lines(56, 104, color="#8DB4F2", w=3)))

write("doc-font.svg", document(
    '<path d="M34 92 L49 52 L64 92 M39.6 78 H58.4" fill="none" stroke="#2C2C2E" stroke-width="5.4" '
    'stroke-linecap="round" stroke-linejoin="round"/>'
    '<circle cx="80" cy="82" r="9" fill="none" stroke="#2C2C2E" stroke-width="5.4"/>'
    '<path d="M89 71 V92" stroke="#2C2C2E" stroke-width="5.4" stroke-linecap="round"/>'))

write("doc-disk-image.svg", document(
    '<path d="M42 54 H86 A4 4 0 0 1 89.6 56.2 L94 66 H34 L38.4 56.2 A4 4 0 0 1 42 54 Z" fill="url(#dtop)"/>'
    '<rect x="34" y="66" width="60" height="22" rx="4" fill="url(#dfront)"/>'
    '<path d="M34 66 H94" stroke="#FFFFFF" stroke-opacity="0.8" stroke-width="1"/>'
    '<circle cx="85" cy="77" r="2.4" fill="#34C759"/>'
    '<path d="M42 77 H62" stroke="#7C7C84" stroke-width="2" stroke-linecap="round"/>',
    lg("dtop", 0, 54, 0, 66, [(0, "#F4F4F7"), (1, "#D4D4DA")]) +
    lg("dfront", 0, 66, 0, 88, [(0, "#C4C4CB"), (1, "#8E8E96")])))

write("doc-executable.svg", document(
    '<path d="M36 46 L48 56 L36 66" fill="none" stroke="#5BE37A" stroke-width="5" stroke-linecap="round" '
    'stroke-linejoin="round"/><path d="M54 66 H72" stroke="#E5E5EA" stroke-width="5" stroke-linecap="round"/>'
    + text_lines(80, 104, x1=86, color="#FFFFFF", w=2.6, short_every=2).replace(
        'stroke="#FFFFFF"', 'stroke="#FFFFFF" stroke-opacity="0.22"'),
    dark=True))

write("doc-html.svg", document(
    '<circle cx="64" cy="70" r="25" fill="url(#globe)"/>'
    '<g fill="none" stroke="#FFFFFF" stroke-opacity="0.85" stroke-width="2.2">'
    '<ellipse cx="64" cy="70" rx="10.5" ry="25"/><path d="M39 70 H89 M42.5 57.5 H85.5 M42.5 82.5 H85.5 M64 45 V95"/>'
    '</g><circle cx="64" cy="70" r="25" fill="none" stroke="#0B5BC4" stroke-opacity="0.5"/>',
    rg("globe", 56, 58, 36, [(0, "#7FD0FF"), (1, "#1F74DE")])))

write("doc-markdown.svg", document(
    '<path d="M57 48 L51 92 M77 48 L71 92 M42 62 H88 M40 78 H86" fill="none" stroke="#3A3A3C" '
    'stroke-width="5.4" stroke-linecap="round"/>'))

# --------------------------------------------------------------------------------------------- app
TILE = "M37 12 H91 C106 12 114 20 114 35 V89 C114 104 106 112 91 112 H37 C22 112 14 104 14 89 V35 C14 20 22 12 37 12 Z"
grid_lines = " ".join([f"M{x} 12 V112" for x in range(24, 112, 10)] + [f"M14 {y} H114" for y in range(22, 112, 10)])
pencil = ('<g transform="rotate(-45 64 62)">'
          '<rect x="26" y="55" width="60" height="14" fill="url(#pbody)"/>'
          '<path d="M26 59.7 H86 M26 64.3 H86" stroke="#C98A12" stroke-opacity="0.45" stroke-width="1"/>'
          '<rect x="16" y="55" width="10" height="14" rx="3" fill="#F48FA8"/>'
          '<rect x="23" y="55" width="5" height="14" fill="url(#ferrule)"/>'
          '<path d="M86 55 L104 62 L86 69 Z" fill="#F2D2A2"/>'
          '<path d="M98.2 59.8 L104 62 L98.2 64.2 Z" fill="#3A3A3C"/></g>')
ruler_ticks = " ".join(f"M{x} 82 V{86 if i % 2 else 89}" for i, x in enumerate(range(28, 101, 6)))
ruler = ('<g transform="rotate(-8 64 88)">'
         '<rect x="22" y="80" width="84" height="16" rx="2" fill="url(#ruler)"/>'
         f'<path d="{ruler_ticks}" stroke="#7A6440" stroke-width="1.4" stroke-linecap="round"/></g>')
write("app-generic.svg", svg(
    BLUR + lg("tile", 0, 12, 0, 112, [(0, "#5FB0FF"), (1, "#2A62D8")]) +
    lg("pbody", 0, 55, 0, 69, [(0, "#FFD966"), (1, "#F2AE1C")]) +
    lg("ferrule", 23, 0, 28, 0, [(0, "#C9CDD3"), (0.5, "#F3F4F6"), (1, "#9EA3AA")]) +
    lg("ruler", 0, 80, 0, 96, [(0, "#FFF1D6"), (1, "#E9CF9F")]) +
    lg("gloss", 0, 12, 0, 60, [(0, "#FFFFFF", 0.28), (1, "#FFFFFF", 0)]) +
    '<clipPath id="tc"><path d="' + TILE + '"/></clipPath>',
    shadow(TILE, 2.4, 0.28) +
    f'<path d="{TILE}" fill="url(#tile)"/>'
    f'<path d="{grid_lines}" stroke="#FFFFFF" stroke-opacity="0.13" stroke-width="1" clip-path="url(#tc)"/>'
    + ruler + pencil +
    f'<path d="{TILE}" fill="url(#gloss)"/>'
    f'<path d="{TILE}" fill="none" stroke="#FFFFFF" stroke-opacity="0.35" stroke-width="1"/>'))


# ------------------------------------------------------------------------------------------- trash
def trash(full):
    cx, rim_y, rx, ry = 64, 30, 42, 9
    bot_y, brx, bry = 110, 34, 6
    body = f"M{cx-rx} {rim_y} L{cx-brx} {bot_y} A{brx} {bry} 0 0 0 {cx+brx} {bot_y} L{cx+rx} {rim_y} Z"
    ribs = []
    for i in range(-4, 5):
        tx = cx + i * 8.6
        ty = rim_y + ry * math.sqrt(max(0, 1 - ((tx - cx) / rx) ** 2)) + 2
        bx = cx + i * 6.95
        by = bot_y + bry * math.sqrt(max(0, 1 - ((bx - cx) / brx) ** 2)) - 3
        ribs.append(f"M{f(tx)} {f(ty)} L{f(bx)} {f(by)}")
    defs = (BLUR + lg("body", cx - rx, 0, cx + rx, 0,
                      [(0, "#C6CDD5"), (0.22, "#EEF1F4"), (0.5, "#FAFBFC"), (0.78, "#EEF1F4"), (1, "#C2C9D1")]) +
            lg("rim", 0, rim_y - ry, 0, rim_y + ry, [(0, "#FFFFFF"), (1, "#CBD1D8")]) +
            lg("inside", 0, rim_y - 7, 0, rim_y + 7, [(0, "#8B95A1"), (1, "#C7CED6")]) +
            lg("paper", 0, 8, 0, 34, [(0, "#FFFFFF"), (1, "#E4E6EA")]))
    b = shadow(body, 2.4, 0.22)
    b += f'<path d="{body}" fill="url(#body)" fill-opacity="0.97"/>'
    b += f'<path d="{" ".join(ribs)}" stroke="#A9B2BC" stroke-opacity="0.75" stroke-width="2.2" stroke-linecap="round"/>'
    b += f'<path d="{body}" fill="none" stroke="#9AA3AD" stroke-opacity="0.6" stroke-width="1"/>'
    b += f'<ellipse cx="{cx}" cy="{rim_y}" rx="{rx}" ry="{ry}" fill="url(#rim)" stroke="#9AA3AD" stroke-opacity="0.7"/>'
    b += f'<ellipse cx="{cx}" cy="{rim_y}" rx="{rx-4}" ry="{ry-2}" fill="url(#inside)"/>'
    if full:
        b += ('<path d="M34 31 L38 17 L49 14 L54 22 L60 12 L70 16 L76 10 L86 18 L93 16 L95 31 Z" fill="url(#paper)" '
              'stroke="#B4BAC2" stroke-width="0.9" stroke-linejoin="round"/>'
              '<path d="M38 17 L45 24 L49 14 M60 12 L63 22 L70 16 M76 10 L79 21 L86 18" fill="none" '
              'stroke="#C3C8CF" stroke-width="0.9" stroke-linejoin="round"/>'
              '<path d="M44 31 C46 24 52 21 58 23 C63 25 66 22 72 20 C80 18 86 24 86 31 Z" fill="#F4F5F7" '
              'stroke="#B4BAC2" stroke-width="0.9"/>')
    # front half of the rim drawn over the contents
    band = (f"M{cx-rx} {rim_y} A{rx} {ry} 0 0 0 {cx+rx} {rim_y} L{cx+rx-4} {rim_y} "
            f"A{rx-4} {ry-2} 0 0 1 {cx-rx+4} {rim_y} Z")
    b += f'<path d="{band}" fill="url(#rim)"/>'
    b += (f'<path d="M{cx-rx} {rim_y} A{rx} {ry} 0 0 0 {cx+rx} {rim_y}" fill="none" stroke="#9AA3AD" '
          'stroke-opacity="0.7"/>')
    b += (f'<path d="M{cx-rx+4} {rim_y} A{rx-4} {ry-2} 0 0 0 {cx+rx-4} {rim_y}" fill="none" stroke="#FFFFFF" '
          'stroke-opacity="0.9" stroke-width="1"/>')
    return svg(defs, b)


write("trash-empty.svg", trash(False))
write("trash-full.svg", trash(True))


# ------------------------------------------------------------------------------------------ drives
def box_drive(y0=44, h=40, top=12, extra="", led="#34C759", name_defs=""):
    x0, x1 = 10, 118
    inset = 8
    topface = (f"M{x0+inset+4} {y0-top} H{x1-inset-4} A4 4 0 0 1 {x1-inset+0.4} {y0-top+2.5} L{x1} {y0} "
               f"H{x0} L{x0+inset-0.4} {y0-top+2.5} A4 4 0 0 1 {x0+inset+4} {y0-top} Z")
    front = (f"M{x0} {y0} H{x1} V{y0+h-7} A7 7 0 0 1 {x1-7} {y0+h} H{x0+7} A7 7 0 0 1 {x0} {y0+h-7} Z")
    sil = (f"M{x0+inset+4} {y0-top} H{x1-inset-4} L{x1} {y0} V{y0+h-7} A7 7 0 0 1 {x1-7} {y0+h} H{x0+7} "
           f"A7 7 0 0 1 {x0} {y0+h-7} V{y0} Z")
    defs = (BLUR + lg("top", 0, y0 - top, 0, y0, [(0, "#FAFAFC"), (1, "#D6D6DC")]) +
            lg("front", 0, y0, 0, y0 + h, [(0, "#CDCDD3"), (0.6, "#ABABB3"), (1, "#8C8C94")]) + name_defs)
    b = shadow(sil, 2.2, 0.25)
    b += f'<path d="{topface}" fill="url(#top)"/>'
    b += f'<path d="{front}" fill="url(#front)"/>'
    b += f'<path d="M{x0} {y0+0.5} H{x1}" stroke="#FFFFFF" stroke-opacity="0.85" stroke-width="1"/>'
    b += (f'<path d="M{x0+0.5} {y0+h-7} A6.5 6.5 0 0 0 {x0+7} {y0+h-0.5} H{x1-7} A6.5 6.5 0 0 0 {x1-0.5} {y0+h-7}" '
          'fill="none" stroke="#6E6E76" stroke-opacity="0.6" stroke-width="1"/>')
    b += f'<path d="{sil}" fill="none" stroke="#7E7E86" stroke-opacity="0.45" stroke-width="0.8"/>'
    if led:
        b += f'<circle cx="{x1-14}" cy="{y0+h/2}" r="3" fill="{led}"/>'
        b += f'<circle cx="{x1-14.8}" cy="{y0+h/2-0.8}" r="1" fill="#FFFFFF" fill-opacity="0.7"/>'
    b += extra
    return defs, b


d, b = box_drive(52, 38, 14, '<path d="M22 71 H58" stroke="#6E6E76" stroke-width="2.4" stroke-linecap="round"/>'
                 '<path d="M22 72.4 H58" stroke="#FFFFFF" stroke-opacity="0.5" stroke-width="1" stroke-linecap="round"/>')
write("drive-internal.svg", svg(d, b))

# external: rounded portable slab, space-grey
EXT = "M30 22 H98 A16 16 0 0 1 114 38 V90 A16 16 0 0 1 98 106 H30 A16 16 0 0 1 14 90 V38 A16 16 0 0 1 30 22 Z"
write("drive-external.svg", svg(
    BLUR + lg("ext", 0, 22, 0, 106, [(0, "#9A9AA2"), (0.5, "#6E6E76"), (1, "#4C4C53")]) +
    lg("extgl", 0, 22, 0, 64, [(0, "#FFFFFF", 0.35), (1, "#FFFFFF", 0)]),
    shadow(EXT, 2.4, 0.28) +
    f'<path d="{EXT}" fill="url(#ext)"/>'
    '<path d="M30 23 H98 A15 15 0 0 1 113 38 V58 H15 V38 A15 15 0 0 1 30 23 Z" fill="url(#extgl)"/>'
    f'<path d="{EXT}" fill="none" stroke="#3A3A40" stroke-opacity="0.6" stroke-width="1"/>'
    '<path d="M30 23 H98" stroke="#FFFFFF" stroke-opacity="0.55" stroke-width="1" stroke-linecap="round"/>'
    '<rect x="54" y="96" width="20" height="5" rx="2.5" fill="#26262A"/>'
    '<circle cx="98" cy="90" r="2.6" fill="#EAF6FF"/><circle cx="98" cy="90" r="5" fill="#7CC4FF" fill-opacity="0.25"/>'))

# USB stick
write("drive-usb.svg", svg(
    BLUR + lg("usb", 0, 46, 0, 82, [(0, "#6F86A3"), (1, "#3A4C66")]) +
    lg("conn", 0, 52, 0, 76, [(0, "#F2F3F5"), (0.5, "#C7CAD0"), (1, "#9CA1A8")]),
    '<g transform="rotate(-30 64 64)">' +
    shadow("M26 46 H82 V82 H26 A12 12 0 0 1 14 70 V58 A12 12 0 0 1 26 46 Z M82 52 H114 V76 H82 Z", 2.2, 0.25) +
    '<rect x="80" y="52" width="34" height="24" rx="2" fill="url(#conn)" stroke="#8A8F96" stroke-width="0.8"/>'
    '<rect x="92" y="58" width="6" height="5" rx="1" fill="#5A5F66"/><rect x="104" y="58" width="6" height="5" rx="1" fill="#5A5F66"/>'
    '<path d="M26 46 H82 A4 4 0 0 1 86 50 V78 A4 4 0 0 1 82 82 H26 A12 12 0 0 1 14 70 V58 A12 12 0 0 1 26 46 Z" fill="url(#usb)"/>'
    '<path d="M26 47 H82" stroke="#FFFFFF" stroke-opacity="0.4" stroke-width="1"/>'
    '<circle cx="26" cy="64" r="4" fill="#26324A"/>'
    '<rect x="44" y="58" width="28" height="12" rx="3" fill="#FFFFFF" fill-opacity="0.18"/>'
    '</g>'))

# network drive: box drive + network stem
d, b = box_drive(36, 30, 11, '<path d="M22 51 H54" stroke="#6E6E76" stroke-width="2.2" stroke-linecap="round"/>')
net = ('<path d="M64 66 V96 M28 99 H100" stroke="#5B5B63" stroke-width="3.2" stroke-linecap="round"/>'
       '<circle cx="64" cy="99" r="7" fill="url(#node)" stroke="#2E6FC6" stroke-width="1"/>'
       '<circle cx="28" cy="99" r="4.5" fill="#8E8E96"/><circle cx="100" cy="99" r="4.5" fill="#8E8E96"/>')
write("drive-network.svg", svg(d + rg("node", 62, 96, 9, [(0, "#8ED2FF"), (1, "#2F80E6")]), b + net))

# optical disc (evenodd hole)
DISC = "M64 10 A54 54 0 1 1 63.99 10 Z M64 57 A7 7 0 1 0 64.01 57 Z"
write("disc.svg", svg(
    BLUR + lg("cd", 20, 20, 108, 108, [(0, "#EEF0F3"), (0.25, "#F7D9EA"), (0.45, "#D6ECFA"), (0.6, "#F5F2D2"),
                                         (0.8, "#DCE0E6"), (1, "#C8CDD4")]) +
    rg("sheen", 64, 64, 54, [(0, "#FFFFFF", 0), (0.35, "#FFFFFF", 0.0), (0.36, "#FFFFFF", 0.35), (1, "#FFFFFF", 0)]),
    f'<path d="{DISC}" fill="#000" fill-rule="evenodd" opacity="0.22" transform="translate(0 2)" filter="url(#blur)"/>'
    f'<path d="{DISC}" fill="url(#cd)" fill-rule="evenodd"/>'
    f'<path d="{DISC}" fill="url(#sheen)" fill-rule="evenodd"/>'
    '<path d="M64 46 A18 18 0 1 1 63.99 46 Z M64 57 A7 7 0 1 0 64.01 57 Z" fill="#FFFFFF" fill-opacity="0.55" '
    'fill-rule="evenodd" stroke="#AEB4BC" stroke-opacity="0.6" stroke-width="0.8"/>'
    f'<path d="{DISC}" fill="none" stroke="#9EA4AC" stroke-opacity="0.8" stroke-width="1"/>'))

# computer
write("computer.svg", svg(
    BLUR + lg("screen", 14, 20, 114, 84, [(0, "#4FB3FF"), (0.55, "#5B5CE0"), (1, "#B04FD8")]) +
    lg("stand", 0, 88, 0, 112, [(0, "#B9BCC2"), (1, "#E6E8EB")]) +
    lg("bezel", 0, 16, 0, 92, [(0, "#E9EBEE"), (1, "#C3C7CD")]) +
    lg("glare", 14, 20, 70, 84, [(0, "#FFFFFF", 0.22), (1, "#FFFFFF", 0)]),
    '<path d="M54 90 L50 108 H78 L74 90 Z" fill="url(#stand)"/>'
    '<rect x="40" y="106" width="48" height="5" rx="2.5" fill="url(#stand)" stroke="#9EA3AA" stroke-width="0.6"/>' +
    shadow("M16 16 H112 A6 6 0 0 1 118 22 V86 A6 6 0 0 1 112 92 H16 A6 6 0 0 1 10 86 V22 A6 6 0 0 1 16 16 Z", 2, 0.25) +
    '<rect x="10" y="16" width="108" height="76" rx="6" fill="url(#bezel)"/>'
    '<rect x="14" y="20" width="100" height="62" rx="2.5" fill="url(#screen)"/>'
    '<path d="M14 70 C40 56 66 74 114 54 V79.5 A2.5 2.5 0 0 1 111.5 82 H16.5 A2.5 2.5 0 0 1 14 79.5 Z" '
    'fill="#FFFFFF" fill-opacity="0.16"/>'
    '<path d="M16.5 20 H70 L14 66 V22.5 A2.5 2.5 0 0 1 16.5 20 Z" fill="url(#glare)"/>'
    '<rect x="10" y="16" width="108" height="76" rx="6" fill="none" stroke="#8E939A" stroke-opacity="0.7" stroke-width="0.8"/>'))


def globe_icon():
    return svg(
        BLUR + rg("g", 50, 44, 66, [(0, "#8FD6FF"), (0.6, "#2F8BEA"), (1, "#1A5FC2")]),
        shadow("M64 12 A52 52 0 1 1 63.99 12 Z", 2.4, 0.25) +
        '<circle cx="64" cy="64" r="52" fill="url(#g)"/>'
        '<g fill="none" stroke="#FFFFFF" stroke-opacity="0.8" stroke-width="2.6">'
        '<ellipse cx="64" cy="64" rx="22" ry="52"/><path d="M64 12 V116 M12 64 H116"/>'
        '<path d="M20 36 C46 44 82 44 108 36 M20 92 C46 84 82 84 108 92"/></g>'
        '<ellipse cx="56" cy="34" rx="32" ry="16" fill="#FFFFFF" fill-opacity="0.16"/>'
        '<circle cx="64" cy="64" r="52" fill="none" stroke="#0E4FA8" stroke-opacity="0.5" stroke-width="1"/>')


write("network.svg", globe_icon())

arcs = []
for r in (14, 25, 36):
    a0, a1 = math.radians(125), math.radians(55)
    p0 = (64 + r * math.cos(a0), 66 + r * math.sin(a0))
    p1 = (64 + r * math.cos(a1), 66 + r * math.sin(a1))
    arcs.append(f"M{f(p0[0])} {f(p0[1])} A{r} {r} 0 1 1 {f(p1[0])} {f(p1[1])}")
write("airdrop.svg", svg(
    BLUR + rg("a", 52, 40, 70, [(0, "#6FD0FF"), (1, "#0A62D6")]),
    shadow("M64 12 A52 52 0 1 1 63.99 12 Z", 2.4, 0.25) +
    '<circle cx="64" cy="64" r="52" fill="url(#a)"/>'
    f'<path d="{" ".join(arcs)}" fill="none" stroke="#FFFFFF" stroke-width="6" stroke-linecap="round"/>'
    '<circle cx="64" cy="66" r="5.5" fill="#FFFFFF"/>'
    '<circle cx="64" cy="64" r="52" fill="none" stroke="#0A4FAE" stroke-opacity="0.45" stroke-width="1"/>'))

cloud = ('<circle cx="34" cy="74" r="18"/><circle cx="62" cy="57" r="26"/><circle cx="92" cy="72" r="20"/>'
         '<rect x="34" y="70" width="58" height="22"/>')
write("icloud.svg", svg(
    BLUR + lg("c", 0, 30, 0, 94, [(0, "#7FCBFF"), (1, "#1F7DEA")]) +
    lg("ch", 0, 30, 0, 70, [(0, "#FFFFFF", 0.45), (1, "#FFFFFF", 0)]),
    f'<g fill="#000" opacity="0.22" transform="translate(0 2.4)" filter="url(#blur)">{cloud}</g>'
    f'<g fill="url(#c)">{cloud}</g>'
    f'<clipPath id="cc">{cloud}</clipPath>'
    '<rect x="10" y="28" width="108" height="70" fill="url(#ch)" clip-path="url(#cc)"/>'))

print(len(FILES), "icon files")
with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "icon_list.txt"), "w") as fh:
    fh.write("\n".join(sorted(FILES)))
