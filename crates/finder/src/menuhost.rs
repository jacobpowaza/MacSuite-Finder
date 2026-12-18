//! Hosts open menus in popup surfaces (one xdg_popup per menu level).

use gfx::{Rect, pt, rect};
use platform::{Gravity, Platform, PopupPlacement, WindowId};
use ui::menu::{self, Menu, MenuEvent, MenuItem, MenuState};
use ui::{Gfx, Request, WindowRuntime};

use crate::commands::Cmd;

pub struct MenuPopup {
    pub rt: WindowRuntime,
    pub menu: Menu<Cmd>,
    pub st: MenuState,
    /// Browser window the command goes to.
    pub owner: WindowId,
    pub parent: Option<WindowId>,
    pub child: Option<WindowId>,
    pub w: f32,
    pub h: f32,
    regions_set: bool,
    /// Identifies a Quick Actions context menu (`QuickMenu::token`) so it can be rebuilt.
    pub tag: Option<u64>,
}

/// Result of a menu frame that the app has to act on.
pub enum HostEvent {
    None,
    /// Run `cmd` on `owner` and close the menu tree once the selection animation finished.
    Chosen { owner: WindowId, cmd: Cmd },
    OpenSubmenu { parent: WindowId, items: Vec<MenuItem<Cmd>>, anchor: Rect },
    CloseChild(WindowId),
    /// Close this popup (and its children); if it is the root, close the tree.
    Dismiss(WindowId),
    /// Fade finished: destroy the tree rooted here.
    Finished(WindowId),
}

const MARGIN: u32 = menu::SHADOW_MARGIN as u32;

/// Create a popup for `items`. `anchor` is in the parent surface's window-geometry coordinates.
#[allow(clippy::too_many_arguments)]
pub fn open(p: &mut Platform, g: &mut Gfx, owner: WindowId, parent_surface: WindowId, parent_menu: Option<WindowId>, items: Vec<MenuItem<Cmd>>, anchor: Rect, gravity: Gravity, min_width: f32) -> Option<MenuPopup> {
    let mut menu = Menu::new(items);
    menu.min_width = min_width;
    let (w, h) = menu.measure(&mut g.res.text);
    let offset = match gravity {
        // Submenus overlap the parent's edge slightly and align their first item with the row.
        Gravity::Right => (-4, -(menu::PAD_Y as i32)),
        Gravity::Below | Gravity::BelowCentered => (0, 6),
        _ => (0, 0),
    };
    let pl = PopupPlacement { anchor: (anchor.x, anchor.y, anchor.w, anchor.h), size: (w as u32, h as u32), gravity, offset, grab: true, margin: MARGIN };
    let id = p.create_popup(parent_surface, &pl)?;
    Some(MenuPopup { rt: WindowRuntime::new(id), menu, st: MenuState::default(), owner, parent: parent_menu, child: None, w, h, regions_set: false, tag: None })
}

impl MenuPopup {
    pub fn content_rect(&self) -> Rect {
        rect(MARGIN as f32, MARGIN as f32, self.w, self.h)
    }

    /// Draw a frame. Returns what the app must do.
    pub fn frame(&mut self, p: &mut Platform, g: &mut Gfx, theme: &ui::Theme) -> HostEvent {
        let id = self.rt.id;
        if !self.regions_set && self.rt.configured {
            self.regions_set = true;
            let cr = self.content_rect();
            p.set_input_region(id, Some(&[(cr.x, cr.y, cr.w, cr.h)]));
            p.set_blur_region(id, &ui::rounded_region(cr, menu::RADIUS));
        }
        let mut ev = MenuEvent::None;
        let (w, h) = (self.w, self.h);
        let menu = &self.menu;
        let st = &mut self.st;
        let reqs = self.rt.frame(p, g, theme, |ui| {
            ui.scene.clear = gfx::Color::TRANSPARENT;
            ev = menu.ui(ui, st, w, h, pt(MARGIN as f32, MARGIN as f32));
        });
        let _: Vec<Request> = reqs;
        let now = g.now();
        if let Some(t0) = self.st.closing
            && now - t0 >= menu::FADE_SECS
        {
            return HostEvent::Finished(id);
        }
        if let Some((_, t0)) = self.st.flash
            && self.st.closing.is_none()
            && now - t0 >= menu::FLASH_SECS
        {
            self.st.closing = Some(now);
            p.request_redraw(id);
        }
        match ev {
            MenuEvent::None => HostEvent::None,
            MenuEvent::Chosen(cmd) => HostEvent::Chosen { owner: self.owner, cmd },
            MenuEvent::OpenSubmenu { index, anchor } => match &self.menu.items[index] {
                MenuItem::Submenu { items, .. } => {
                    // Anchor relative to the popup's window geometry (content origin).
                    let a = anchor.offset(-(MARGIN as f32), -(MARGIN as f32));
                    HostEvent::OpenSubmenu { parent: id, items: items.clone(), anchor: a }
                }
                _ => HostEvent::None,
            },
            MenuEvent::CloseSubmenu => match self.child {
                Some(c) => HostEvent::CloseChild(c),
                None => HostEvent::None,
            },
            MenuEvent::Dismiss => HostEvent::Dismiss(id),
        }
    }
}
