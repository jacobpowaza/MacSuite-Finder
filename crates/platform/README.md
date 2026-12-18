# platform

Windowing layer of MacSuite Finder: windows, popups, input, clipboard, drag and drop, frame
pacing and compositor effects behind one API, `platform::Platform`, with two backends:

| backend | built on | source |
|---------|----------|--------|
| Wayland | smithay-client-toolkit, wayland-protocols (+ KDE plasma protocols) | `src/wayland.rs` |
| X11     | x11rb (libxcb), xkbcommon-x11 | `src/x11/` (cargo feature `x11`, on by default) |

The application implements `App`, receives `Event`s and calls back into `Platform`. Both
backends deliver the same events with the same units (logical pixels, a per-window scale factor)
so the rest of the application does not know which one runs.

## Backend selection

1. `MACSUITE_BACKEND=wayland` or `MACSUITE_BACKEND=x11` forces a backend (an error if it cannot
   connect).
2. Otherwise Wayland is used when `WAYLAND_DISPLAY` / `WAYLAND_SOCKET` connects.
3. Otherwise X11 through `DISPLAY` (this includes Xwayland when forced).

`Platform::backend_name()` returns `"wayland"` or `"x11"`; `Platform::capabilities()` returns a
`Capabilities` struct describing what the running compositor or window manager supports. Values
are detected at runtime and can change (a compositing manager starting on X11, KWin's blur effect
being toggled); the platform emits `Event::OutputsChanged` when it notices.

| capability | meaning |
|------------|---------|
| `blur` | `set_blur_region` has a visible effect |
| `client_side_decorations` | the app draws its own frame and the compositor/WM adds no border of its own |
| `fractional_scale` | per-window fractional scale factors (wp-fractional-scale-v1) |
| `popups_native` | popups are positioned / dismissed by the compositor (xdg_popup) rather than emulated |
| `transparency` | per-pixel alpha is composited (rounded corners, shadow margins) |
| `cursor_shape` | cursor shapes come from the compositor rather than the Xcursor theme |
| `activation` | `activate()` can raise and focus windows |
| `foreign_parent` | `set_parent_foreign()` / `export_handle()` work |
| `smooth_scroll` | pixel-precise touchpad scrolling |
| `vsync_frame_clock` | `Event::Draw` is paced by the display, not by a timer |
| `interactive_move` | `begin_move` / `begin_resize` are performed by the compositor / WM |

## Environment variables

| variable | effect |
|----------|--------|
| `MACSUITE_BACKEND` | `wayland`, `x11` or `auto` |
| `MACSUITE_SCALE` | X11 only: force the scale factor (e.g. `1.5`); default `Xft.dpi / 96` |
| `XCURSOR_THEME`, `XCURSOR_SIZE` | cursor theme when the compositor has no cursor-shape protocol (Wayland); X11 reads `Xcursor.theme` / `Xcursor.size` resources |
| `XDG_ACTIVATION_TOKEN` | Wayland: activates the first window with this token, then removed from the environment |
| `DESKTOP_STARTUP_ID` | X11: startup-notification id, set on the first window and completed when it maps, then removed |

## Wayland backend

- Toplevels request client-side decorations through `zxdg_decoration_manager_v1` (so KWin does
  not add its frame). When the compositor insists on server-side mode the window still works and
  `capabilities().client_side_decorations` turns false. Compositors without the protocol
  (GNOME/Mutter) never add decorations.
- Blur: `ext_background_effect_manager_v1` when it advertises blur, else KDE's
  `org_kde_kwin_blur_manager`. Neither exists on GNOME, where `capabilities().blur` is false and
  `set_blur_region` does nothing.
- Cursors: `wp_cursor_shape_v1` when present, else the Xcursor theme rendered into `wl_shm`
  buffers.
- `xdg_activation_v1`: startup token from `XDG_ACTIVATION_TOKEN`, and `Platform::activate(id)`
  requests a token tied to the latest input serial of the focused window.
- `xdg_toplevel_icon_v1`: the icon named after the app id is set when that name exists in an
  installed icon theme (otherwise the compositor keeps using the desktop entry's icon).
- `zxdg_exporter_v2` / `zxdg_importer_v2`: `export_handle(id)` answers with
  `Event::WindowHandleExported { handle: "wayland:…" }`; `set_parent_foreign(id, "wayland:…")`
  makes a window the child of another client's window (portal dialogs).
- Fractional scaling through wp-fractional-scale-v1 + wp-viewporter, integer buffer scale
  otherwise. Frames are paced by `wl_surface.frame` callbacks.

## X11 backend

- Windows use a 32-bit ARGB visual and their own colormap when the server has one, so the app's
  rounded corners and shadow margins are transparent under a compositing manager.
- `_MOTIF_WM_HINTS` removes the WM frame (the app draws Finder chrome); `_GTK_FRAME_EXTENTS`
  (from `set_geometry`) tells Mutter / KWin where the visible window is inside its shadow;
  `_COMPTON_SHADOW = 0` keeps picom from adding a second shadow to windows that draw their own.
- Properties: `WM_CLASS` (instance = program name, class = app id), `WM_NAME` / `_NET_WM_NAME`,
  `_NET_WM_PID` + `WM_CLIENT_MACHINE`, `_NET_WM_WINDOW_TYPE` (normal, dialog, dropdown / popup
  menu, tooltip, DND), `WM_TRANSIENT_FOR` + `_NET_WM_STATE_MODAL` for dialogs, `WM_NORMAL_HINTS`
  min size, `WM_PROTOCOLS` with `WM_DELETE_WINDOW`, `_NET_WM_PING` and `_NET_WM_SYNC_REQUEST`
  (XSync counter, acknowledged after the frame following a configure, for smooth resizing).
- Moves / resizes use `_NET_WM_MOVERESIZE` after releasing the implicit pointer grab; window
  managers without it get a client-side move / resize driven by pointer motion.
- Minimize sends `WM_CHANGE_STATE` (IconicState); maximize / fullscreen use `_NET_WM_STATE`
  (written directly before the first map). `WindowState` is tracked from `_NET_WM_STATE`
  property changes and `_NET_ACTIVE_WINDOW` (`_NET_WM_STATE_FOCUSED` when present, X focus as a
  last resort). Half-maximized windows report `tiled`.
- Popups are override-redirect windows placed like `xdg_positioner` (anchor rect, gravity, offset,
  flip then slide inside the RandR monitor containing the anchor). Grabbing popups take an
  owner-events pointer grab (XInput 2 when available, core otherwise) and a keyboard grab; a
  press outside all of the application's windows emits `Event::PopupDone` for every grabbing
  popup, topmost first, matching xdg_popup semantics. The topmost grabbing popup has keyboard
  focus.
- Input regions use the Shape extension (`ShapeInput`); `set_input_region` also defines what
  counts as "outside" for popups with transparent margins.
- Blur maps to `_KDE_NET_WM_BLUR_BEHIND_REGION`; it is reported available when the compositor
  announces it on the root window (KWin with the blur effect enabled).
- Keyboard: XKB via xkbcommon-x11 (keymap reloaded on layout changes), modifier state from XKB
  state events, server-side auto-repeat with detectable auto-repeat (repeat flag on repeated
  presses), compose sequences from the locale's compose table.
- Pointer: XInput 2.2 for motion, buttons, crossing and smooth scrolling (scroll valuators;
  devices with libinput/synaptics touchpad properties report `ScrollSource::Finger`, wheels
  `ScrollSource::Wheel`); core events with buttons 4–7 as wheel steps without XInput 2.
- Scale: `Xft.dpi / 96` from the resource database, re-read when `RESOURCE_MANAGER` changes
  (windows get a new `Configure`); `MACSUITE_SCALE` overrides.
- Cursors from the Xcursor theme (`x11rb` cursor loader, CSS names with legacy fallbacks).
- Clipboard: the app owns `CLIPBOARD` from a hidden window and answers `TARGETS`, `TIMESTAMP`,
  `MULTIPLE`, mime targets and `UTF8_STRING` / `STRING` / `TEXT` for text; large data is sent
  with `INCR`. Reading converts with `INCR` support; owner changes are tracked with XFixes and
  turned into `Event::ClipboardMimes`. On exit, content is handed to a clipboard manager
  (`CLIPBOARD_MANAGER` / `SAVE_TARGETS`) when one runs.
- Drag and drop: XDND version 5 as target (`XdndAware` on toplevels, proxy support, type lists,
  action negotiation with the app's allowed / preferred actions and Ctrl/Shift modifiers, data
  through `XdndSelection`) and as source (`start_drag` grabs the pointer, finds XDND-aware
  windows through WM frames, moves the input-transparent drag icon window, `XdndFinished`
  ends with `Event::DragSourceEnded`). Escape cancels a drag.
- Event loop: the X connection fd and the `Waker` channel are calloop sources; events already
  read while waiting for replies are drained before sleeping.
- Frame pacing: Present `NotifyMSC` for the next vblank after each `Draw`; without Present a
  timer at the refresh rate of the window's RandR CRTC.
- Raw handles are `Xcb` (connection pointer, screen, window, visual id) for wgpu.
- Startup notification: `_NET_STARTUP_ID` on the first window and the `remove:` message once it
  is mapped.

## Capabilities by environment

"Verified" columns were run with `examples/probe.rs`; the others list what the protocols in use
provide on current releases of those environments.

| | Hyprland (verified) | KDE Plasma 6 | GNOME 46+ | sway | Xwayland on Hyprland (verified) | X11 + KWin | X11 + Mutter | X11 + other WM / no WM (Xvfb verified) |
|---|---|---|---|---|---|---|---|---|
| blur | yes (ext-background-effect) | yes (KDE blur) | no | no | no | yes (blur effect on) | no | no (picom blurs via its own config) |
| client_side_decorations | no: Hyprland answers server-side mode (draws only its border) | yes | yes | yes when sway honours the request | yes | yes | yes | yes (Motif hints honoured by most WMs) |
| fractional_scale | yes | yes | yes | yes | no | no | no | no |
| popups_native | yes | yes | yes | yes | no | no | no | no |
| transparency | yes | yes | yes | yes | yes | yes | yes | only with a compositing manager |
| cursor_shape | yes | yes | version dependent | yes | no | no | no | no |
| activation | yes | yes | yes | yes | yes | yes | yes | EWMH WMs only |
| foreign_parent | yes | yes | yes | yes | yes | yes | yes | yes |
| smooth_scroll | yes | yes | yes | yes | yes | yes | yes | yes with XInput 2.1 |
| vsync_frame_clock | yes | yes | yes | yes | yes (Present) | yes | yes | yes with Present |
| interactive_move | yes | yes | yes | yes | yes | yes | yes | EWMH WMs; client-side otherwise |

## Known limitations

- X11 has one global scale (`Xft.dpi`); mixed-DPI multi-monitor setups get the same scale on every
  monitor. There is no fractional per-window scale.
- Some drivers' X11 Vulkan/GL swapchains only offer opaque composite alpha (seen on NVIDIA and on
  Mesa GL through Xwayland): windows then render without transparency even though the ARGB visual
  and compositor are present. Wayland surfaces are unaffected.
- On X11, popups are emulated: they are not moved with their parent window, and a WM that holds
  the pointer grab when a menu opens delays the popup's grab (retried for ~300 ms).
- The click that dismisses an X11 popup is consumed (an xdg_popup grab may pass it on depending
  on the compositor).
- X11 touchpad scrolling has no end marker; `stop` is synthesised after 70 ms without scroll
  motion, so kinetic scrolling starts slightly later than on Wayland.
- X11 drag and drop: `XdndActionAsk` is negotiated but the platform shows no action menu (the app
  receives the `ask` action). Drag icons need a compositing manager for transparency.
- `_KDE_NET_WM_BLUR_BEHIND_REGION` is honoured by KWin; other X11 compositors blur according to
  their own configuration regardless of the property.
- Without `wp_cursor_shape_v1` the Wayland cursor comes from the Xcursor theme at an integer
  scale.
- `xdg_toplevel_icon_v1` is used by name only; there is no API for pixel icons, and X11 windows
  rely on `WM_CLASS` matching the desktop entry for their icon.
- Building without the `x11` feature removes the X11 backend and its libxcb / libxkbcommon-x11
  link dependencies.

## Probe

```sh
cargo run -p platform --example probe                         # auto-selected backend
MACSUITE_BACKEND=x11 cargo run -p platform --example probe    # X11 / Xwayland
```

It opens a translucent window, prints the backend, capabilities, GPU and surface alpha modes,
exercises clipboard, cursor, blur and handle export, measures the frame clock for two seconds
and exits.
