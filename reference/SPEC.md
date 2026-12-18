# Finder reference measurements (macOS 26 "Tahoe")

Source: live Finder on the reference MacBook Pro (3360×2100 framebuffer, 2× scale → 1680×1050 pt),
captured through Chrome Remote Desktop at full video resolution and measured with pixel scans.
All values are in **points** (1 pt = 2 device px on the reference). "≈" marks values with ±0.5 pt
uncertainty. Colors from the video stream are chroma-shifted (YUV 4:2:0, the traffic-light red reads
`#F67462` instead of `#FF5F57`), so **hues use Apple's published system colors**; the stream is used for
geometry and luminance.

Appearance during capture: **Dark**, accent **Blue**, wallpaper tinting on (window surfaces pick up a
slight blue-green tint from the wallpaper).

## Window

| Item | Value |
|---|---|
| Corner radius | 26.5 pt, near-circular (45° inset 7.75 pt), slight continuous-curvature tail to ~30 pt |
| Outline | 0.5 pt dark outline outside a 1 pt light rim (dark mode rim ≈ white 20%, `#505356` over `#252A2B`) |
| Window background (dark) | `#252A2B` (wallpaper-tinted `#1E1E1E` equivalent) |
| Example size | 1029 × 592 pt |

## Traffic lights

| Item | Value |
|---|---|
| Diameter | 14 pt (+0.5 pt dark ring) |
| Pitch | 23 pt (9 pt gap) |
| First center | (26, 26) pt from the window's top-left |
| Colors | close `#FF5F57`, minimize `#FEBC2E`, zoom `#28C840`; inactive window: gray |

## Sidebar (floating glass panel)

| Item | Value |
|---|---|
| Inset from window edges | 8 pt top, left, bottom |
| Width | 212 pt (default) |
| Corner radius | ≈ 18 pt (concentric with the window: 26.5 − 8) |
| Fill (dark) | `#1C2328`…`#1D2123`: blurred wallpaper behind the window, darkened; picks up wallpaper hue |
| Rim | 1 pt light rim; picks up wallpaper color at the top (`#415366`) |
| Row pitch | 32 pt |
| First row (Recents) baseline | 72.5 pt from the window top |
| Icon | ≈ 17 pt symbol, centered 28.75 pt from the panel's left edge |
| Label | 13 pt regular, x = 47 pt from the panel's left edge |
| Section header | 11 pt bold, secondary label color, x = 42 pt from panel left; header occupies one 32 pt row, baseline 7 pt below the row's middle |
| Selection | rounded rect inset 10 pt left/right inside the panel, 32 pt tall, radius ≈ 8 pt; fill white ≈ 6% (dark); selected icon + label tinted with the accent color |
| Ejectable volumes | eject symbol at the right edge of the row |

Section order observed: (no header) Recents, Shared · **Favorites**: Applications, Desktop, Documents,
Downloads · **Locations**: iCloud Drive, home, Macintosh HD, mounted volumes (with eject), Network…

## Toolbar (unified, floats over content)

| Item | Value |
|---|---|
| Control height | 36 pt glass capsules |
| Control top | 10 pt from the window top (center at 28 pt) |
| First control x | 8 pt right of the sidebar panel |
| Back/forward | one capsule with two chevrons and a hairline divider; disabled chevron at ≈ 35% |
| Title | 15 pt bold, right of the back/forward capsule ("Applications", "Desktop — Local") |
| View switcher | one capsule: icon / list / column / gallery; the current one sits on a lighter pill |
| Group by | own capsule: icon + small chevron |
| Share · Tags · More (…) | one capsule |
| Search | separate 36 pt circle at the right end |
| Glass (dark) | fill slightly darker than the window (`#232729` on `#252A2B`), 1 pt rim brighter at the top (`#484D4E`) than the bottom (`#2E3334`) |

Content scrolls *under* the toolbar (scroll edge effect).

## Icon view

| Item | Value |
|---|---|
| Icon canvas | 64 pt (app icon artwork ≈ 52 pt inside it) |
| Column pitch | 114 pt |
| Row pitch | 116 pt |
| First icon center | 62.5 pt right of the sidebar panel, 96 pt below the window top |
| Label | 12 pt, 16 pt line pitch, max 2 lines, ≈ 90 pt wide, **middle truncation on the 2nd line** ("Desktop…installer") |

## List view

| Item | Value |
|---|---|
| Row height | 20 pt |
| Alternating rows | every second row: full-height band, white ≈ 4% (dark), rounded ends, inset ≈ 10.5 pt from the sidebar edge |
| Icon | 16 pt, text starts 6 pt after it; name text at 48 pt from the sidebar edge |
| Text | 13 pt regular |
| Header | ≈ 28 pt tall; 11 pt medium; 1 pt separator line below; short vertical separators between columns |
| Sort indicator | chevron (^/v) at the right end of the sorted column header |
| Columns (default) | Name · Date Modified · Size (right-aligned, "--" for folders/bundles) · Kind |
| Date format | "Aug 12, 2026 at 10:51 PM" |

## Context menu

| Item | Value |
|---|---|
| Width (example) | 233 pt |
| Corner radius | ≈ 12 pt |
| Item height | 24 pt |
| Separator block | 11 pt (hairline inset from the edges) |
| Text | 13 pt; x = 39 pt in sections with icons, 17 pt otherwise |
| Icons | SF-Symbol style, centered ≈ 24.5 pt from the left edge |
| Fill (dark) | `#202224`, nearly opaque glass; 1 pt light rim + dark outline |
| Tag row | 7 color dots (red, orange, yellow, green, blue, purple, gray) then "Tags…" |
| Target highlight | the right-clicked row gets an accent-colored outline ring |
| Timing | appears instantly (≤ 1 video frame, < 68 ms); dismissal fade ≈ 100–150 ms |

Observed items for an app in /Applications: Open · Show Package Contents | Get Info · Make Alias ·
Quick Look "<name>" | Copy | tag dots · Tags… | Quick Actions ▸ | (service items).

## Gallery view

Same 1029 × 592 pt window as above. x positions are from the window's left edge unless noted.

| Item | Value |
|---|---|
| Layout | preview area · thumbnail strip along the bottom · inspector pane on the right |
| Preview | the selected item, centered horizontally between the sidebar panel and the inspector; an app icon renders at 312 pt artwork (≈ 384 pt canvas); artwork top 132 pt below the window top |
| Thumbnail strip | 39 pt artwork (≈ 48 pt canvas), **pitch 59 pt**; row center 31.75 pt above the window's bottom edge; the strip scrolls *under* the sidebar glass |
| Strip selection | rounded square 54 × 54 pt, radius ≈ 6–7 pt, fill white ≈ 25% (dark, `#5C5E60`), bottom 4 pt above the window edge; observed scrolled just far enough to show the selection, which sat at the strip's right end |
| Content hairline | 1 pt `#3A3F40` across the content 51 pt below the window top (not present in icon view) |

## Gallery inspector pane

| Item | Value |
|---|---|
| Position | full window height on the right edge, **no inset** (unlike the sidebar); the toolbar floats over its top |
| Width | 239 pt (left edge at 789 pt in a 1029 pt window) |
| Divider | 1 pt `#464A4B` line on its left edge |
| Fill (dark) | `#1E2224`, darker than the window (`#252A2B`) |
| Padding | 10 pt left and right |
| Header | 48 pt icon canvas (39 pt artwork), artwork top 76.5 pt below the window top; name 15 pt bold to its right; below that "Application - 21.7 MB" 13 pt regular, secondary |
| Section header | "Information" 13 pt bold; "Show More" 11 pt, accent color, right-aligned on the same line |
| Info rows | label 11 pt secondary (left), value 11 pt primary, right-aligned (renders heavier than the label); **row pitch 23 pt**; 1 pt separators (`#252A2B` on `#1F2426`) |
| Rows observed (app) | Created · Modified · Version; dates in long form, "August 12, 2026 at 10:51 PM" |
| Tags | "Tags" 13 pt bold header; "Add Tags…" field 33 pt tall, window-color fill (`#252A2B`), 13 pt placeholder |
| Footer | 69 pt tall, window-color fill, no separator; a centered "More…" button: ellipsis-in-circle symbol (≈ 12 pt) above an 11 pt secondary label |

## Settings window (Finder ▸ Settings…)

| Item | Value |
|---|---|
| Width | 377 pt on every tab |
| Height per tab | General 426 pt · Tags ≈ 590 pt · Sidebar ≈ 827 pt · Advanced 389 pt |
| Tab switch resize | top-left stays fixed; if the window would run past the bottom of the usable screen (≈ 88 pt above the screen bottom, the Dock), it moves up instead |
| Traffic lights | 14 pt, pitch 23 pt, **first center (16, 16) pt** (smaller inset than a Finder window's 26 pt); minimize and zoom disabled: gray `#4E5254` |
| Title | "Finder Settings", 15 pt bold, centered, baseline 19.5 pt from the top |
| Tab bar | 4 items: General (gear) · Tags (tag) · Sidebar (sidebar) · Advanced (two gears); symbol ≈ 20 pt over an 11 pt label; label baseline 71.5 pt from the top; item centers at x ≈ 99 · 155.5 · 212 · 272 pt (they fit their labels, so the spacing is uneven) |
| Selected tab | symbol and label in the accent color, on a 55 × 48 pt rounded pill (fill `#272C2E`, 1 pt rim `#484D4E`) whose top is 32 pt below the window top |
| Section label | 13 pt regular, primary color, ending in ":"; x ≈ 29–30 pt |
| Checkbox | 16 pt rounded square; unchecked `#3B3D3F`, checked accent (`#317EF5` in the stream) with a white check; label 13 pt, 6 pt after the box |
| Popup button | 24 pt tall, fill `#363A3B`, no visible border; up/down chevron (7.5 × 10.5 pt) at the right end |
| Help text | ≈ 10–11 pt, secondary color, 13 pt line pitch, aligned with the checkbox label above it |

**General**: "Show these items on the desktop:" with indented checkboxes (box at x 48 pt, label
70 pt, **row pitch 22.5 pt**): Hard disks · External disks · CDs, DVDs, and iPods · Connected
servers. "New Finder windows show:" with a 284 pt popup at x 48 pt (icon + "Recents"; the label
starts 31 pt inside). "Sync Desktop & Documents folders" (checkbox at x 30 pt) with two lines of
help text under it. "Open folders in tabs instead of new windows". In pt from the window top:
first section label baseline ≈ 116.5, popup 259–282.5, Sync checkbox 312.5–328.

**Tags**:

| Item | Value |
|---|---|
| Tag list | "Show these tags in the sidebar:" over a bordered table: 337 pt wide (20 pt margins), 251 pt visible (it scrolls), 1 pt border `#353A3B` |
| Table rows | 20 pt; every second row striped `#2F3233` on `#24282A`; 12 pt color dot 15 pt from the table's left edge; name 13 pt at 36 pt; a 14 pt checkbox at the right end, 22 pt in from the table's edge (most rows showed a dash, the mixed state, and some a check) |
| Add/remove | +/− segmented control, 48.5 × 24 pt, 9.5 pt below the table; − disabled when nothing is selected |
| Favorites box | help text, then a 255 × 70 pt box, centered, 1 pt border `#595D5E`: "Tags…" 13 pt placeholder; seven **14 pt** dots at **32 pt pitch**, centered; "Favorite Tags" 11 pt secondary caption |
| Tint row | "Tint folders based on tags": rounded box 336 × 36 pt, fill `#2B2F31`, label 13 pt 8.5 pt in; **switch** track 53.5 × 24 pt in the accent color with a white 30 × 20 pt pill knob (2 pt inset), 17 pt from the box's right edge |

**Sidebar**: "Show these items in the sidebar:" over a 337 × 682 pt box (fill `#1C2024`, 1 pt
border) that shows every item without scrolling. Rows 28 pt: a 14 pt checkbox 21 pt from the box
edge, 5 pt gap, a 12 pt symbol, then a 13 pt label at 57 pt. Section headers (Favorites,
Locations, Tags) are 11 pt bold, secondary, aligned with the checkbox; each adds 27 pt. Items:
Recents, Shared · **Favorites** Applications, Desktop, Documents, Downloads, Movies, Music,
Pictures · **Locations** iCloud Drive, Cloud Storage, (home), (computer name), Hard disks,
External disks, CDs, DVDs, and iOS Devices, AirDrop, Bonjour computers, Connected servers,
Trash · **Tags** Recent Tags. "Hard disks" showed the mixed (dash) state.

**Advanced**: checkboxes at x 28 pt (label 51.5 pt), **row pitch 26 pt**: Show all filename
extensions · Show warning before changing an extension · Show warning before removing from
iCloud Drive · Show warning before emptying the Trash · Remove items from the Trash after 30
days. "Keep folders on top:" with indented checkboxes (box at 50 pt, label 73 pt): In windows
when sorting by name · On Desktop. "When performing a search:" with a 239 pt popup at x 50.5 pt
("Search This Mac"). The first checkbox's top is 106.5 pt below the window top.

## Places: Trash, tags, Network, Recents

| Item | Value |
|---|---|
| Trash header | no separate bar: "Trash" in 13 pt bold, secondary color, 20.5 pt right of the sidebar panel, baseline 72.5 pt below the window top (level with the first sidebar row) |
| Empty button | 44 × 16 pt (small control), fill `#2D2F31`, ≈ 11 pt label, 17 pt from the window's right edge, centered on the "Trash" label; disabled when the Trash is empty |
| Empty Trash | content area blank (no placeholder text); Finder ▸ Empty Trash… disabled |
| Tag place (e.g. Red) | toolbar title is the tag name; with no tagged items the content is blank, no placeholder |
| Network | icon view of discovered hosts; an SMB host showed macOS's generic-PC icon (a beige monitor) |
| Recents | icon view, no header; Quick Look thumbnails for images, PDFs and videos; same 114 pt column pitch, but **row pitch 130 pt** (Applications: 116 pt) with most labels on 2 lines (middle-truncated); the label's line count is the likely cause, not verified |

## Sidebar: Tags section

Header "Tags" uses the same section header style. Rows keep the 32 pt pitch. In place of a symbol,
each row has a ≈ 12.5 pt filled circle in the tag's color, centered 28.5 pt from the panel's left edge,
with the label at 47 pt. Order: Red, Orange, Yellow, Green, Blue, … (the sidebar scrolls). The
sidebar panel keeps its 8 pt bottom inset when the window is taller.

## Menu bar and Finder menu

| Item | Value |
|---|---|
| Menu bar text | ≈ 14 pt (cap height 10 pt); the app name ("Finder") bold |
| Open menu title | highlighted with a pill ≈ 64 × 23 pt, white ≈ 20% |
| Menu position | top 5 pt below the title pill; left edge 4 pt left of the pill |
| Menu size (Finder menu) | 204 × 221 pt |
| Corner radius | ≈ 12 pt (45° inset 3.5 pt) |
| Rows | items 24 pt; separator block 11 pt with a 1 pt hairline; ≈ 5 pt top and bottom padding |
| Text and icons | 13 pt text at x 38 pt; symbol centered 24 pt from the left; the shortcut column and submenu chevron are right-aligned 17.5 pt from the right edge |
| Fill | translucent glass: over a blue widget it read `#142537`, so it takes on what is behind it (compare the context menu's `#202224` over the window) |

Finder menu items (each with a symbol): About Finder | Settings… ⌘, | Empty Trash… ⇧⌘⌫
(disabled when the Trash is empty) | Services ▸ | Hide Finder ⌘H · Hide Others ⌥⌘H · Show All
(disabled).

## Captures

Full-resolution frames (3360 × 2100, dark) are in `captures/`: gallery, list, Recents, Network,
Trash (empty), Red tag, sidebar with Tags, the Finder menu, and the four Settings tabs.
`recents-dark.png` shows the owner's real recent file names: keep it out of anything published.

## Still to capture

Column view, Get Info, Quick Look, light appearance, search field expansion, tabs, path bar /
status bar, drag and drop feedback, rename field, progress window, Save/Open panels, the Trash
with items in it (Dock icon and an enabled Empty button), and the gallery inspector for a document
or image (not an app).
