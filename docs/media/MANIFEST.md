# README media manifest

All files are captures of the real running Finder binary (debug build of `crates/finder`), nothing mocked.

## Capture setup
- Private mount, pid and user namespace (`unshare -Urmpf`), pivoted to a clean root. `/home/demo` is a generated sample home (the user is `demo`, the host `demo-mac`). No real path, user or host name is visible.
- Private Xvfb, private D-Bus session and xfwm4 as compositing manager, with a generated gradient wallpaper behind the window (light or dark to match the theme).
- Window 1280x800 at scale 1; heroes at scale 2 (2560x1600). Appearance is forced with `MACSUITE_APPEARANCE=light|dark`.
- Window position and size come from a seeded `session.toml`. Sidebar translucency has no blur because there is no blur-capable compositor.
- Stills: `import -window root` on the Xvfb, cropped to the app window's exact rectangle, with the rounded corners made transparent (compositor alpha cannot be read back). Only app windows are captured.
- Input: the app's `MACSUITE_SCRIPT` steps for stills; for GIFs, palette and batch rename, real XTEST pointer and keyboard events (`xdrive.py`).
- GIFs: `ffmpeg -f x11grab` of the private Xvfb, cropped to the window, 15 fps, 960 px wide, `palettegen`/`paletteuse`.
- PNGs are stripped (`magick -strip`) and saved at maximum zlib compression. No quantization, so they are lossless. pngquant and oxipng are not installed.
- Sample data: ImageMagick-free procedural JPEGs (PIL), PDFs made with PIL, ffmpeg-generated MP3 and MP4, small source trees with git repos, archives.
- Capture scripts are in the session scratchpad (`scratchpad/media/cap.sh`, `produce.sh`, `gifs.sh`, `xdrive.py`, `crop.py`).

## Files
| File | Shows |
|---|---|
| hero.png, hero-dark.png (2560x1600) | Gallery view of a photo folder with preview pane, tags, path bar and status bar |
| view-icon / view-list / view-column / view-gallery .png (+ `-dark`) | The four views on the same sample data; list shows tags, columns show git status dots |
| search.png (+ `-dark`) | Toolbar search with a `kind:pdf` token and the scope bar |
| search-contents.png (+ `-dark`) | Contents search with highlighted matching lines |
| quicklook.png (+ `-dark`) | Quick Look window on an image (960x700) |
| split-view.png | Split view with two folders |
| terminal.png | Terminal drawer following the folder, with coloured git output |
| disk-usage.png | Disk Usage sunburst and largest items |
| get-info.png | Get Info window for a PDF |
| settings.png | Settings, General tab |
| software-update.png | Software Update showing a simulated v0.2.0 release from a private mock server |
| batch-rename.png | Rename 8 Items sheet with live preview (find space, replace with `-`) |
| palette.png | Command palette filtered by "view" |
| context-menu.png | Item context menu with tag colours |
| quicklook.gif | Select, Space opens Quick Look, Space closes |
| context-menu.gif | Right-click and hover through the menu, Escape |
| search-typing.gif | Ctrl+F, typing a query, then a `kind:pdf` token |
| drag-and-drop.gif | Real pointer drag of a file onto a folder, then Undo |
| view-switch.gif | Switching icon, list, column, gallery from the toolbar |
| sidebar-navigation.gif | Clicking sidebar places and tags |
| terminal.gif | Opening the terminal drawer and running commands |

Sizes: see `ls -l`. Every GIF is under 1.3 MB. The pointer in GIFs is the X cursor of the private Xvfb. No file shows a macOS asset.
