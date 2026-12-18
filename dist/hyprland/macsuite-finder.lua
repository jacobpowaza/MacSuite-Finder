-- Optional Hyprland integration for MacSuite Finder.
--
-- MacSuite Finder draws its own Tahoe window chrome (traffic lights, 26.5 pt continuous corners,
-- floating sidebar). These rules stop the compositor from adding a second title bar and border
-- and make its rounding and shadow follow the app's corners. Only windows of the Finder's app
-- id are affected.
--
-- Enable:  add  require("macsuite-finder")  to ~/.config/hypr/hyprland.lua after copying this
--          file to ~/.config/hypr/ (the installer's `macsuite-finder-integrate` does both and
--          keeps a backup), then `hyprctl reload`.
-- Disable: remove that line (or run `macsuite-finder-integrate --remove`).

local class = "^(dev\\.macsuite\\.Finder)$"

hl.window_rule({
    name        = "macsuite-finder-frame",
    match       = { class = class },
    border_size = 0,
    rounding    = 26,
    rounding_power = 2,
})

-- hyprbars is optional: only reference its rule keys when the plugin is loaded.
if hl.plugin and hl.plugin.hyprbars then
    pcall(hl.window_rule, { name = "macsuite-finder-no-bar", match = { class = class }, ["hyprbars:no_bar"] = true })
end
