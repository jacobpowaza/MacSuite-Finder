//! Monochrome symbol glyphs (24x24 SVG) used across the Finder UI.
//!
//! Original artwork drawn for this project in a "regular weight" geometric style
//! (1.7 unit rounded strokes on a 24 unit grid). Every glyph is a single colour (black)
//! so it can be rasterised as an alpha mask and tinted at draw time. Compatible with
//! resvg/usvg 0.51: no CSS, text, filters, gradients or external references.

pub const KEYBOARD: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="black" stroke-width="1.6" stroke-linecap="round"><rect x="1" y="5" width="22" height="14" rx="3"/><path d="M5 9h.2m3.2 0h.2m3.2 0h.2m3.2 0h.2m3.2 0h.2M5 12h.2m3.2 0h.2m3.2 0h.2m3.2 0h.2m3.2 0h.2M8 15.3h8"/></svg>"##;

pub const BRANCH: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2"><circle cx="6" cy="5" r="3"/><circle cx="6" cy="19" r="3"/><circle cx="18" cy="5" r="3"/><path d="M6 8v8M18 8c0 6-12 2-12 8"/></svg>"##;

/// `line.3.horizontal.decrease` (filter)
pub const LINE_3_HORIZONTAL_DECREASE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 6.5 H20.5 M7 12 H17 M10.5 17.5 H13.5"/></svg>"##;

/// `chevron.left`
pub const CHEVRON_LEFT: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M15 4.5 L7.8 12 L15 19.5"/></svg>"##;

/// `chevron.right`
pub const CHEVRON_RIGHT: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M9 4.5 L16.2 12 L9 19.5"/></svg>"##;

/// `chevron.up`
pub const CHEVRON_UP: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 15.6 L12 8.4 L19.5 15.6"/></svg>"##;

/// `chevron.down`
pub const CHEVRON_DOWN: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 8.4 L12 15.6 L19.5 8.4"/></svg>"##;

/// `chevron.up.down`
pub const CHEVRON_UP_DOWN: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M7.8 9.4 L12 5.2 L16.2 9.4"/><path d="M7.8 14.6 L12 18.8 L16.2 14.6"/></svg>"##;

/// `square.grid.2x2`
pub const SQUARE_GRID_2X2: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="3.2" y="3.2" width="7.4" height="7.4" rx="2"/><rect x="13.4" y="3.2" width="7.4" height="7.4" rx="2"/><rect x="3.2" y="13.4" width="7.4" height="7.4" rx="2"/><rect x="13.4" y="13.4" width="7.4" height="7.4" rx="2"/></svg>"##;

/// `list.bullet`
pub const LIST_BULLET: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="4.6" cy="5.5" r="1.35" fill="#000" stroke="none"/><path d="M9 5.5 H20.5"/><circle cx="4.6" cy="12" r="1.35" fill="#000" stroke="none"/><path d="M9 12 H20.5"/><circle cx="4.6" cy="18.5" r="1.35" fill="#000" stroke="none"/><path d="M9 18.5 H20.5"/></svg>"##;

/// `rectangle.split.3x1`
pub const RECTANGLE_SPLIT_3X1: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="4.5" width="19" height="15" rx="3"/><path d="M8.83 4.5 V19.5 M15.17 4.5 V19.5"/></svg>"##;

/// `rectangle.gallery`
pub const RECTANGLE_GALLERY: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="18" height="12" rx="2.6"/><rect x="2.15" y="17.6" width="4.8" height="3.4" rx="1.1" fill="#000" stroke="none"/><rect x="9.6" y="17.6" width="4.8" height="3.4" rx="1.1" fill="#000" stroke="none"/><rect x="17.05" y="17.6" width="4.8" height="3.4" rx="1.1" fill="#000" stroke="none"/></svg>"##;

/// `square.grid.3x1.below.line.grid.1x2`
pub const SQUARE_GRID_3X1_BELOW_LINE_GRID_1X2: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="4.8" height="4.8" rx="1.3" fill="#000" stroke="none"/><rect x="9.6" y="3" width="4.8" height="4.8" rx="1.3" fill="#000" stroke="none"/><rect x="16.2" y="3" width="4.8" height="4.8" rx="1.3" fill="#000" stroke="none"/><path d="M3.2 11.4 H20.8"/><path d="M7.6 15.6 H20.8 M7.6 19.8 H20.8"/><circle cx="4.4" cy="15.6" r="1.3" fill="#000" stroke="none"/><circle cx="4.4" cy="19.8" r="1.3" fill="#000" stroke="none"/></svg>"##;

/// `square.and.arrow.up`
pub const SQUARE_AND_ARROW_UP: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M8.6 9.2 H7.2 A2.2 2.2 0 0 0 5 11.4 V19 A2.2 2.2 0 0 0 7.2 21.2 H16.8 A2.2 2.2 0 0 0 19 19 V11.4 A2.2 2.2 0 0 0 16.8 9.2 H15.4"/><path d="M12 14.2 V2.6 M8.4 6 L12 2.6 L15.6 6"/></svg>"##;

/// `tag`
pub const TAG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3.4 4.9 V11 A1.6 1.6 0 0 0 3.87 12.13 L11.9 20.16 A1.6 1.6 0 0 0 14.16 20.16 L20.16 14.16 A1.6 1.6 0 0 0 20.16 11.9 L12.13 3.87 A1.6 1.6 0 0 0 11 3.4 H4.9 A1.5 1.5 0 0 0 3.4 4.9 Z"/><circle cx="8" cy="8" r="1.55" fill="#000" stroke="none"/></svg>"##;

/// `ellipsis.circle`
pub const ELLIPSIS_CIRCLE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.5"/><circle cx="7.6" cy="12" r="1.3" fill="#000" stroke="none"/><circle cx="12" cy="12" r="1.3" fill="#000" stroke="none"/><circle cx="16.4" cy="12" r="1.3" fill="#000" stroke="none"/></svg>"##;

/// `ellipsis`
pub const ELLIPSIS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="5" cy="12" r="1.65" fill="#000" stroke="none"/><circle cx="12" cy="12" r="1.65" fill="#000" stroke="none"/><circle cx="19" cy="12" r="1.65" fill="#000" stroke="none"/></svg>"##;

/// `magnifyingglass`
pub const MAGNIFYINGGLASS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="10.4" cy="10.4" r="6.9"/><path d="M15.4 15.4 L20.6 20.6" stroke-width="1.9"/></svg>"##;

/// `xmark`
pub const XMARK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M6 6 L18 18 M18 6 L6 18"/></svg>"##;

/// `xmark.circle.fill`
pub const XMARK_CIRCLE_FILL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path fill-rule="evenodd" fill="#000" stroke="none" d="M12 2 A10 10 0 1 1 11.99 2 Z M13.34 12 L16.21 14.86 A0.95 0.95 0 0 0 14.86 16.21 L12 13.34 L9.14 16.21 A0.95 0.95 0 0 0 7.79 14.86 L10.66 12 L7.79 9.14 A0.95 0.95 0 0 0 9.14 7.79 L12 10.66 L14.86 7.79 A0.95 0.95 0 0 0 16.21 9.14Z"/></svg>"##;

/// `plus`
pub const PLUS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4.5 V19.5 M4.5 12 H19.5"/></svg>"##;

/// `minus`
pub const MINUS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 12 H19.5"/></svg>"##;

/// `checkmark`
pub const CHECKMARK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4.6 12.8 L9.6 18 L19.4 5.8"/></svg>"##;

/// `arrow.clockwise`
pub const ARROW_CLOCKWISE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M17.52 7.28 A7.8 7.8 0 1 1 12.27 5"/><path d="M9.27 1.6 L12.67 5 L9.27 8.4"/></svg>"##;

/// `arrow.uturn.backward`
pub const ARROW_UTURN_BACKWARD: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M8.6 14.2 L4 9.6 L8.6 5"/><path d="M4 9.6 H14.6 A5.4 5.4 0 0 1 14.6 20.4 H10.6"/></svg>"##;

/// `sidebar.left`
pub const SIDEBAR_LEFT: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="4.5" width="19" height="15" rx="3"/><path d="M9.3 4.5 V19.5"/><path d="M5.1 8.3 H6.7 M5.1 11.1 H6.7 M5.1 13.9 H6.7" stroke-width="1.4"/></svg>"##;

/// `info.circle`
pub const INFO_CIRCLE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.5"/><path d="M12 10.8 V16.8"/><circle cx="12" cy="7.6" r="1.2" fill="#000" stroke="none"/></svg>"##;

/// `eye`
pub const EYE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M2.4 12 C4.6 7.6 8 5.4 12 5.4 C16 5.4 19.4 7.6 21.6 12 C19.4 16.4 16 18.6 12 18.6 C8 18.6 4.6 16.4 2.4 12 Z"/><circle cx="12" cy="12" r="3.4"/><circle cx="12" cy="12" r="1.1" fill="#000" stroke="none"/></svg>"##;

/// `trash`
pub const TRASH: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3.6 6.2 H20.4"/><path d="M8.9 6.2 V4.4 A1 1 0 0 1 9.9 3.4 H14.1 A1 1 0 0 1 15.1 4.4 V6.2"/><path d="M5.6 6.2 L6.6 19.1 A2 2 0 0 0 8.6 20.9 H15.4 A2 2 0 0 0 17.4 19.1 L18.4 6.2"/><path d="M10 10 V17 M14 10 V17"/></svg>"##;

/// `trash.fill`: the Trash with crumpled paper above the rim (it has items).
/// Terminal window with a prompt (original glyph).
pub const TERMINAL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="2.8" y="4.2" width="18.4" height="15.6" rx="3.2"/><path d="M7 9.6 L10 12 L7 14.4"/><path d="M12 15 H16.6"/></svg>"##;
/// Angle brackets around a slash, for code (original glyph).
pub const CODE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M7.6 7 L2.8 12 L7.6 17"/><path d="M16.4 7 L21.2 12 L16.4 17"/><path d="M13.6 5 L10.4 19"/></svg>"##;
/// A lightning bolt, for quick actions (original glyph).
pub const BOLT: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M13.4 2.8 L5.4 13.4 H11.4 L10.6 21.2 L18.6 10.6 H12.6 Z"/></svg>"##;
pub const TRASH_FULL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3.6 8.2 H20.4"/><path d="M7.6 8.2 L8.6 2.8 L13.2 3.6 L12.6 8.2"/><path d="M13.4 8.2 L15.4 4.4 L18.6 6.0 L17.4 8.2"/><path d="M5.6 8.2 L6.5 19.1 A2 2 0 0 0 8.5 20.9 H15.5 A2 2 0 0 0 17.5 19.1 L18.4 8.2"/><path d="M10 11.5 V17.5 M14 11.5 V17.5"/></svg>"##;

/// `gearshape.2`: two gears (built from the gear glyph).
pub const GEARSHAPE_2: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><g transform="translate(0.6 0.6) scale(0.62)"><path d="M10.27 4.8 L10.42 2.53 A9.6 9.6 0 0 1 13.58 2.53 L13.73 4.8 A7.4 7.4 0 0 1 15.87 5.69 L17.58 4.19 A9.6 9.6 0 0 1 19.81 6.42 L18.31 8.13 A7.4 7.4 0 0 1 19.2 10.27 L21.47 10.42 A9.6 9.6 0 0 1 21.47 13.58 L19.2 13.73 A7.4 7.4 0 0 1 18.31 15.87 L19.81 17.58 A9.6 9.6 0 0 1 17.58 19.81 L15.87 18.31 A7.4 7.4 0 0 1 13.73 19.2 L13.58 21.47 A9.6 9.6 0 0 1 10.42 21.47 L10.27 19.2 A7.4 7.4 0 0 1 8.13 18.31 L6.42 19.81 A9.6 9.6 0 0 1 4.19 17.58 L5.69 15.87 A7.4 7.4 0 0 1 4.8 13.73 L2.53 13.58 A9.6 9.6 0 0 1 2.53 10.42 L4.8 10.27 A7.4 7.4 0 0 1 5.69 8.13 L4.19 6.42 A9.6 9.6 0 0 1 6.42 4.19 L8.13 5.69 A7.4 7.4 0 0 1 10.27 4.8 Z"/><circle cx="12" cy="12" r="3"/></g><g transform="translate(11.2 11.2) scale(0.52)"><path d="M10.27 4.8 L10.42 2.53 A9.6 9.6 0 0 1 13.58 2.53 L13.73 4.8 A7.4 7.4 0 0 1 15.87 5.69 L17.58 4.19 A9.6 9.6 0 0 1 19.81 6.42 L18.31 8.13 A7.4 7.4 0 0 1 19.2 10.27 L21.47 10.42 A9.6 9.6 0 0 1 21.47 13.58 L19.2 13.73 A7.4 7.4 0 0 1 18.31 15.87 L19.81 17.58 A9.6 9.6 0 0 1 17.58 19.81 L15.87 18.31 A7.4 7.4 0 0 1 13.73 19.2 L13.58 21.47 A9.6 9.6 0 0 1 10.42 21.47 L10.27 19.2 A7.4 7.4 0 0 1 8.13 18.31 L6.42 19.81 A9.6 9.6 0 0 1 4.19 17.58 L5.69 15.87 A7.4 7.4 0 0 1 4.8 13.73 L2.53 13.58 A9.6 9.6 0 0 1 2.53 10.42 L4.8 10.27 A7.4 7.4 0 0 1 5.69 8.13 L4.19 6.42 A9.6 9.6 0 0 1 6.42 4.19 L8.13 5.69 A7.4 7.4 0 0 1 10.27 4.8 Z"/><circle cx="12" cy="12" r="3"/></g></svg>"##;

/// `opticaldisc`
pub const OPTICALDISC: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.2"/><circle cx="12" cy="12" r="2.4"/><path d="M12 5.6 A6.4 6.4 0 0 1 18.4 12" stroke-opacity="0.55"/></svg>"##;

/// `folder`
pub const FOLDER: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3 17.6 V6.2 A2 2 0 0 1 5 4.2 H8.5 A2 2 0 0 1 10.05 4.94 L11.4 6.6 H19 A2 2 0 0 1 21 8.6 V17.6 A2 2 0 0 1 19 19.6 H5 A2 2 0 0 1 3 17.6 Z"/><path d="M3 9.6 H21"/></svg>"##;

/// `folder.badge.plus`
pub const FOLDER_BADGE_PLUS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M21 11.4 V8.6 A2 2 0 0 0 19 6.6 H11.4 L10.05 4.94 A2 2 0 0 0 8.5 4.2 H5 A2 2 0 0 0 3 6.2 V17.6 A2 2 0 0 0 5 19.6 H12.6"/><path d="M3 9.6 H21"/><path d="M18 14 V21.2 M14.4 17.6 H21.6"/></svg>"##;

/// `doc`
pub const DOC: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M7.2 2.5 H14 L19 7.5 V19.3 A2.2 2.2 0 0 1 16.8 21.5 H7.2 A2.2 2.2 0 0 1 5 19.3 V4.7 A2.2 2.2 0 0 1 7.2 2.5 Z"/><path d="M14 2.5 V6.3 A1.2 1.2 0 0 0 15.2 7.5 H19"/></svg>"##;

/// `doc.text`
pub const DOC_TEXT: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M7.2 2.5 H14 L19 7.5 V19.3 A2.2 2.2 0 0 1 16.8 21.5 H7.2 A2.2 2.2 0 0 1 5 19.3 V4.7 A2.2 2.2 0 0 1 7.2 2.5 Z"/><path d="M14 2.5 V6.3 A1.2 1.2 0 0 0 15.2 7.5 H19"/><path d="M8.5 12.2 H15.5 M8.5 15.2 H15.5 M8.5 18.2 H12.8" stroke-width="1.5"/></svg>"##;

/// `doc.on.doc`
pub const DOC_ON_DOC: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M7.4 17.2 H6 A2 2 0 0 1 4 15.2 V4.6 A2 2 0 0 1 6 2.6 H13.2 A2 2 0 0 1 15.2 4.6 V6"/><path d="M10.6 6.8 H16 L20 10.8 V19.6 A2 2 0 0 1 18 21.6 H10.6 A2 2 0 0 1 8.6 19.6 V8.8 A2 2 0 0 1 10.6 6.8 Z"/><path d="M16 6.8 V9.6 A1.2 1.2 0 0 0 17.2 10.8 H20"/></svg>"##;

/// `pencil`
pub const PENCIL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4 20 L5 15.6 L15.9 4.7 A1.8 1.8 0 0 1 18.45 4.7 L19.3 5.55 A1.8 1.8 0 0 1 19.3 8.1 L8.4 19 Z"/><path d="M14.2 6.4 L17.6 9.8"/></svg>"##;

/// `link`
pub const LINK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><g transform="rotate(-45 12 12)"><path d="M10.4 8.2 H7 A3.8 3.8 0 0 0 7 15.8 H10.4"/><path d="M13.6 8.2 H17 A3.8 3.8 0 0 1 17 15.8 H13.6"/><path d="M8.6 12 H15.4"/></g></svg>"##;

/// `arrow.down.circle`
pub const ARROW_DOWN_CIRCLE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.5"/><path d="M12 6.8 V16.6"/><path d="M8.2 12.9 L12 16.7 L15.8 12.9"/></svg>"##;

/// `play.fill`
pub const PLAY_FILL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M7.6 5 L18.6 12 L7.6 19 Z" fill="#000" stroke-width="2.2"/></svg>"##;

/// `pause.fill`
pub const PAUSE_FILL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="6.2" y="4.6" width="4.2" height="14.8" rx="1.3" fill="#000" stroke="none"/><rect x="13.6" y="4.6" width="4.2" height="14.8" rx="1.3" fill="#000" stroke="none"/></svg>"##;

/// `stop.circle`
pub const STOP_CIRCLE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.5"/><rect x="8.5" y="8.5" width="7" height="7" rx="1.4" fill="#000" stroke="none"/></svg>"##;

/// `lock.fill`
pub const LOCK_FILL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M8 10.4 V7.6 A4 4 0 0 1 16 7.6 V10.4"/><rect x="5" y="10" width="14" height="11.2" rx="2.4" fill="#000" stroke="none"/></svg>"##;

/// `lock.open.fill` (the shackle swung open, for an unlocked padlock)
pub const LOCK_OPEN_FILL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M13.6 10.4 V6.8 A3.9 3.9 0 0 1 21.4 6.8 V8.6"/><rect x="2.6" y="10" width="14" height="11.2" rx="2.4" fill="#000" stroke="none"/></svg>"##;

/// `gearshape`
pub const GEARSHAPE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M10.27 4.8 L10.42 2.53 A9.6 9.6 0 0 1 13.58 2.53 L13.73 4.8 A7.4 7.4 0 0 1 15.87 5.69 L17.58 4.19 A9.6 9.6 0 0 1 19.81 6.42 L18.31 8.13 A7.4 7.4 0 0 1 19.2 10.27 L21.47 10.42 A9.6 9.6 0 0 1 21.47 13.58 L19.2 13.73 A7.4 7.4 0 0 1 18.31 15.87 L19.81 17.58 A9.6 9.6 0 0 1 17.58 19.81 L15.87 18.31 A7.4 7.4 0 0 1 13.73 19.2 L13.58 21.47 A9.6 9.6 0 0 1 10.42 21.47 L10.27 19.2 A7.4 7.4 0 0 1 8.13 18.31 L6.42 19.81 A9.6 9.6 0 0 1 4.19 17.58 L5.69 15.87 A7.4 7.4 0 0 1 4.8 13.73 L2.53 13.58 A9.6 9.6 0 0 1 2.53 10.42 L4.8 10.27 A7.4 7.4 0 0 1 5.69 8.13 L4.19 6.42 A9.6 9.6 0 0 1 6.42 4.19 L8.13 5.69 A7.4 7.4 0 0 1 10.27 4.8 Z"/><circle cx="12" cy="12" r="3"/></svg>"##;

/// `square.and.pencil`
pub const SQUARE_AND_PENCIL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M11.2 4.6 H6.6 A2.2 2.2 0 0 0 4.4 6.8 V17.4 A2.2 2.2 0 0 0 6.6 19.6 H17.2 A2.2 2.2 0 0 0 19.4 17.4 V12.8"/><path d="M10 14 L10.55 11.25 L18.75 3.05 A1.5 1.5 0 0 1 20.95 5.25 L12.75 13.45 Z"/></svg>"##;

/// `star`
pub const STAR: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3 L14.47 9.2 L21.13 9.63 L15.99 13.9 L17.64 20.37 L12 16.8 L6.36 20.37 L8.01 13.9 L2.87 9.63 L9.53 9.2Z"/></svg>"##;

/// `exclamationmark.triangle`
pub const EXCLAMATIONMARK_TRIANGLE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M10.27 4.1 A2 2 0 0 1 13.73 4.1 L21.2 17.1 A2 2 0 0 1 19.47 20.1 H4.53 A2 2 0 0 1 2.8 17.1 Z"/><path d="M12 9.2 V13.8"/><circle cx="12" cy="16.9" r="1.15" fill="#000" stroke="none"/></svg>"##;

/// `questionmark.circle`
pub const QUESTIONMARK_CIRCLE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.5"/><path d="M9.3 9.5 A2.75 2.75 0 1 1 13.3 11.95 C12.5 12.35 12 12.9 12 13.8 V14.3"/><circle cx="12" cy="17.1" r="1.15" fill="#000" stroke="none"/></svg>"##;

/// `eject`
pub const EJECT: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4.4 L19.2 13 H4.8 Z"/><path d="M4.8 18.4 H19.2"/></svg>"##;

/// `externaldrive`
pub const EXTERNALDRIVE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="5.6" width="19" height="12.8" rx="3"/><path d="M2.5 12.4 H21.5"/><circle cx="17.6" cy="15.4" r="1.1" fill="#000" stroke="none"/><path d="M6 15.4 H11" stroke-width="1.5"/></svg>"##;

/// `internaldrive`
pub const INTERNALDRIVE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="6.8" width="19" height="10.4" rx="2.6"/><path d="M6 12 H12" stroke-width="1.5"/><circle cx="17.2" cy="12" r="1.2" fill="#000" stroke="none"/></svg>"##;

/// `network`
pub const NETWORK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.5"/><ellipse cx="12" cy="12" rx="4" ry="9.5"/><path d="M2.5 12 H21.5 M4 7 H20 M4 17 H20" stroke-width="1.5"/></svg>"##;

/// `icloud`
pub const ICLOUD: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M7.1 18.6 H17.3 A3.9 3.9 0 0 0 17.75 10.83 A5.7 5.7 0 0 0 6.85 9.6 A4.5 4.5 0 0 0 7.1 18.6 Z"/></svg>"##;

/// `desktopcomputer`
pub const DESKTOPCOMPUTER: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="3.6" width="19" height="13" rx="2.2"/><path d="M10.2 16.6 L9.6 20.4 M13.8 16.6 L14.4 20.4 M7.8 20.4 H16.2"/></svg>"##;

/// `applications`
pub const APPLICATIONS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M5.6 20 L13.3 3.6"/><path d="M18.4 20 L10.7 3.6"/><path d="M4.4 15 H19.6"/></svg>"##;

/// `clock`
pub const CLOCK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.5"/><path d="M12 6.4 V12 L15.6 14.2"/></svg>"##;

/// `house`
pub const HOUSE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3.2 11.2 L12 3.6 L20.8 11.2"/><path d="M5.8 9.2 V19 A1.6 1.6 0 0 0 7.4 20.6 H10 V15.4 A1 1 0 0 1 11 14.4 H13 A1 1 0 0 1 14 15.4 V20.6 H16.6 A1.6 1.6 0 0 0 18.2 19 V9.2"/></svg>"##;

/// `antenna.radiowaves`
pub const ANTENNA_RADIOWAVES: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="9.5" r="1.8" fill="#000" stroke="none"/><path d="M12 11.3 V20.5"/><path d="M8.58 12.58 A4.6 4.6 0 0 1 8.58 6.42"/><path d="M15.42 6.42 A4.6 4.6 0 0 1 15.42 12.58"/><path d="M5.83 15.05 A8.3 8.3 0 0 1 5.83 3.95"/><path d="M18.17 3.95 A8.3 8.3 0 0 1 18.17 15.05"/></svg>"##;

/// `person.2`
pub const PERSON_2: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="9" cy="8" r="3.4"/><path d="M2.6 19.8 C2.6 16.4 5.4 14.2 9 14.2 C12.6 14.2 15.4 16.4 15.4 19.8 Z"/><path d="M14.6 4.9 A2.9 2.9 0 1 1 15.6 10.8"/><path d="M16.6 13.9 C19.5 14.1 21.4 16 21.4 18.9 V19.8 H18"/></svg>"##;

/// `photo`
pub const PHOTO: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="4.5" width="19" height="15" rx="2.6"/><path d="M2.9 17.6 L7.7 12.8 A1 1 0 0 1 9.1 12.8 L12.8 16.5 L14.7 14.6 A1 1 0 0 1 16.1 14.6 L21.1 19.4"/><circle cx="15.6" cy="9.4" r="1.7"/></svg>"##;

/// `music.note`
pub const MUSIC_NOTE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><ellipse cx="8.6" cy="17.3" rx="3.4" ry="2.7" transform="rotate(-18 8.6 17.3)" fill="#000"/><path d="M11.7 17 V3.8 L18 5.6 V9.4 L11.7 7.6" stroke-linejoin="round"/><path d="M11.7 3.8 L18 5.6 V9.4 L11.7 7.6 Z" fill="#000"/></svg>"##;

/// `film`
pub const FILM: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="3.6" y="2.6" width="16.8" height="18.8" rx="2.4"/><path d="M7.8 2.6 V21.4 M16.2 2.6 V21.4 M3.6 12 H20.4 M3.6 7.3 H7.8 M3.6 16.7 H7.8 M16.2 7.3 H20.4 M16.2 16.7 H20.4"/></svg>"##;

/// `server.rack`
pub const SERVER_RACK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="3.6" width="19" height="7.4" rx="2.2"/><rect x="2.5" y="13" width="19" height="7.4" rx="2.2"/><circle cx="6.6" cy="7.3" r="1.1" fill="#000" stroke="none"/><circle cx="6.6" cy="16.7" r="1.1" fill="#000" stroke="none"/><path d="M13 7.3 H18 M13 16.7 H18" stroke-width="1.5"/></svg>"##;

/// `circle.fill`
pub const CIRCLE_FILL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10" fill="#000" stroke="none"/></svg>"##;

/// `circle`
pub const CIRCLE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.5"/></svg>"##;

/// `arrow.up.arrow.down`
pub const ARROW_UP_ARROW_DOWN: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M7.6 19.2 V4.6 M3.9 8.3 L7.6 4.6 L11.3 8.3"/><path d="M16.4 4.8 V19.4 M12.7 15.7 L16.4 19.4 L20.1 15.7"/></svg>"##;

/// `slider.horizontal.3`
pub const SLIDER_HORIZONTAL_3: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3.2 6 H12.7 M17.3 6 H20.8"/><circle cx="15" cy="6" r="2.3"/><path d="M3.2 12 H6.2 M10.8 12 H20.8"/><circle cx="8.5" cy="12" r="2.3"/><path d="M3.2 18 H10.7 M15.3 18 H20.8"/><circle cx="13" cy="18" r="2.3"/></svg>"##;

/// `speaker.wave.2`
pub const SPEAKER_WAVE_2: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3.4 9.6 V14.4 A1 1 0 0 0 4.4 15.4 H7 L11.1 18.9 A.6 .6 0 0 0 12.1 18.45 V5.55 A.6 .6 0 0 0 11.1 5.1 L7 8.6 H4.4 A1 1 0 0 0 3.4 9.6 Z"/><path d="M15.4 9 A4.2 4.2 0 0 1 15.4 15"/><path d="M17.9 6.3 A8 8 0 0 1 17.9 17.7"/></svg>"##;

/// `archivebox`
pub const ARCHIVEBOX: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="2.6" y="3.6" width="18.8" height="5" rx="1.4"/><path d="M4.2 8.6 V18.4 A2.2 2.2 0 0 0 6.4 20.6 H17.6 A2.2 2.2 0 0 0 19.8 18.4 V8.6"/><path d="M9.8 12.4 H14.2"/></svg>"##;

/// `square.on.square`
pub const SQUARE_ON_SQUARE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M15.2 6.4 V5 A2.2 2.2 0 0 0 13 2.8 H5 A2.2 2.2 0 0 0 2.8 5 V13 A2.2 2.2 0 0 0 5 15.2 H6.4"/><rect x="8.8" y="8.8" width="12.4" height="12.4" rx="2.4"/></svg>"##;

/// `airdrop`
pub const AIRDROP: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="1.65" fill="#000" stroke="none"/><path d="M9.8 15.81 A4.4 4.4 0 1 1 14.2 15.81"/><path d="M8.3 18.41 A7.4 7.4 0 1 1 15.7 18.41"/><path d="M6.8 21.01 A10.4 10.4 0 1 1 17.2 21.01"/></svg>"##;

/// `envelope`
pub const ENVELOPE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="5" width="20" height="14" rx="2.5"/><path d="M3 6 L10.6 12.25 Q12 13.3 13.4 12.25 L21 6 M3 18 L9.2 11 M21 18 L14.8 11"/></svg>"##;

/// Every glyph as `(dotted name, svg source)`, in a stable order.
pub const ALL: &[(&str, &str)] = &[
    ("chevron.left", CHEVRON_LEFT),
    ("chevron.right", CHEVRON_RIGHT),
    ("chevron.up", CHEVRON_UP),
    ("chevron.down", CHEVRON_DOWN),
    ("chevron.up.down", CHEVRON_UP_DOWN),
    ("square.grid.2x2", SQUARE_GRID_2X2),
    ("list.bullet", LIST_BULLET),
    ("rectangle.split.3x1", RECTANGLE_SPLIT_3X1),
    ("rectangle.gallery", RECTANGLE_GALLERY),
    ("square.grid.3x1.below.line.grid.1x2", SQUARE_GRID_3X1_BELOW_LINE_GRID_1X2),
    ("square.and.arrow.up", SQUARE_AND_ARROW_UP),
    ("tag", TAG),
    ("ellipsis.circle", ELLIPSIS_CIRCLE),
    ("ellipsis", ELLIPSIS),
    ("magnifyingglass", MAGNIFYINGGLASS),
    ("xmark", XMARK),
    ("xmark.circle.fill", XMARK_CIRCLE_FILL),
    ("plus", PLUS),
    ("minus", MINUS),
    ("checkmark", CHECKMARK),
    ("arrow.clockwise", ARROW_CLOCKWISE),
    ("arrow.uturn.backward", ARROW_UTURN_BACKWARD),
    ("sidebar.left", SIDEBAR_LEFT),
    ("info.circle", INFO_CIRCLE),
    ("eye", EYE),
    ("trash", TRASH),
    ("trash.fill", TRASH_FULL),
    ("terminal", TERMINAL),
    ("chevron.left.forwardslash.chevron.right", CODE),
    ("bolt", BOLT),
    ("folder", FOLDER),
    ("folder.badge.plus", FOLDER_BADGE_PLUS),
    ("doc", DOC),
    ("doc.text", DOC_TEXT),
    ("doc.on.doc", DOC_ON_DOC),
    ("pencil", PENCIL),
    ("link", LINK),
    ("arrow.down.circle", ARROW_DOWN_CIRCLE),
    ("play.fill", PLAY_FILL),
    ("pause.fill", PAUSE_FILL),
    ("stop.circle", STOP_CIRCLE),
    ("lock.fill", LOCK_FILL),
    ("lock.open.fill", LOCK_OPEN_FILL),
    ("gearshape", GEARSHAPE),
    ("gearshape.2", GEARSHAPE_2),
    ("opticaldisc", OPTICALDISC),
    ("square.and.pencil", SQUARE_AND_PENCIL),
    ("star", STAR),
    ("exclamationmark.triangle", EXCLAMATIONMARK_TRIANGLE),
    ("questionmark.circle", QUESTIONMARK_CIRCLE),
    ("eject", EJECT),
    ("externaldrive", EXTERNALDRIVE),
    ("internaldrive", INTERNALDRIVE),
    ("network", NETWORK),
    ("icloud", ICLOUD),
    ("desktopcomputer", DESKTOPCOMPUTER),
    ("applications", APPLICATIONS),
    ("clock", CLOCK),
    ("house", HOUSE),
    ("airdrop", AIRDROP),
    ("envelope", ENVELOPE),
    ("antenna.radiowaves", ANTENNA_RADIOWAVES),
    ("person.2", PERSON_2),
    ("photo", PHOTO),
    ("music.note", MUSIC_NOTE),
    ("film", FILM),
    ("server.rack", SERVER_RACK),
    ("circle.fill", CIRCLE_FILL),
    ("circle", CIRCLE),
    ("arrow.up.arrow.down", ARROW_UP_ARROW_DOWN),
    ("slider.horizontal.3", SLIDER_HORIZONTAL_3),
    ("speaker.wave.2", SPEAKER_WAVE_2),
    ("archivebox", ARCHIVEBOX),
    ("square.on.square", SQUARE_ON_SQUARE),
    ("keyboard", KEYBOARD),
    ("branch", BRANCH),
    ("line.3.horizontal.decrease", LINE_3_HORIZONTAL_DECREASE),
];

/// Looks up a glyph by its lowercase dotted name (e.g. `"chevron.left"`).
pub fn by_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "chevron.left" => CHEVRON_LEFT,
        "chevron.right" => CHEVRON_RIGHT,
        "chevron.up" => CHEVRON_UP,
        "chevron.down" => CHEVRON_DOWN,
        "chevron.up.down" => CHEVRON_UP_DOWN,
        "square.grid.2x2" => SQUARE_GRID_2X2,
        "list.bullet" => LIST_BULLET,
        "rectangle.split.3x1" => RECTANGLE_SPLIT_3X1,
        "rectangle.gallery" => RECTANGLE_GALLERY,
        "square.grid.3x1.below.line.grid.1x2" => SQUARE_GRID_3X1_BELOW_LINE_GRID_1X2,
        "square.and.arrow.up" => SQUARE_AND_ARROW_UP,
        "tag" => TAG,
        "ellipsis.circle" => ELLIPSIS_CIRCLE,
        "ellipsis" => ELLIPSIS,
        "magnifyingglass" => MAGNIFYINGGLASS,
        "xmark" => XMARK,
        "xmark.circle.fill" => XMARK_CIRCLE_FILL,
        "plus" => PLUS,
        "minus" => MINUS,
        "checkmark" => CHECKMARK,
        "arrow.clockwise" => ARROW_CLOCKWISE,
        "arrow.uturn.backward" => ARROW_UTURN_BACKWARD,
        "sidebar.left" => SIDEBAR_LEFT,
        "info.circle" => INFO_CIRCLE,
        "eye" => EYE,
        "trash" => TRASH,
        "trash.fill" => TRASH_FULL,
        "terminal" => TERMINAL,
        "chevron.left.forwardslash.chevron.right" => CODE,
        "bolt" => BOLT,
        "folder" => FOLDER,
        "folder.badge.plus" => FOLDER_BADGE_PLUS,
        "doc" => DOC,
        "doc.text" => DOC_TEXT,
        "doc.on.doc" => DOC_ON_DOC,
        "pencil" => PENCIL,
        "link" => LINK,
        "arrow.down.circle" => ARROW_DOWN_CIRCLE,
        "play.fill" => PLAY_FILL,
        "pause.fill" => PAUSE_FILL,
        "stop.circle" => STOP_CIRCLE,
        "lock.fill" => LOCK_FILL,
        "lock.open.fill" => LOCK_OPEN_FILL,
        "gearshape" => GEARSHAPE,
        "gearshape.2" => GEARSHAPE_2,
        "opticaldisc" => OPTICALDISC,
        "square.and.pencil" => SQUARE_AND_PENCIL,
        "star" => STAR,
        "exclamationmark.triangle" => EXCLAMATIONMARK_TRIANGLE,
        "questionmark.circle" => QUESTIONMARK_CIRCLE,
        "eject" => EJECT,
        "externaldrive" => EXTERNALDRIVE,
        "internaldrive" => INTERNALDRIVE,
        "network" => NETWORK,
        "icloud" => ICLOUD,
        "desktopcomputer" => DESKTOPCOMPUTER,
        "applications" => APPLICATIONS,
        "clock" => CLOCK,
        "house" => HOUSE,
        "airdrop" => AIRDROP,
        "envelope" => ENVELOPE,
        "antenna.radiowaves" => ANTENNA_RADIOWAVES,
        "person.2" => PERSON_2,
        "photo" => PHOTO,
        "music.note" => MUSIC_NOTE,
        "film" => FILM,
        "server.rack" => SERVER_RACK,
        "circle.fill" => CIRCLE_FILL,
        "circle" => CIRCLE,
        "arrow.up.arrow.down" => ARROW_UP_ARROW_DOWN,
        "slider.horizontal.3" => SLIDER_HORIZONTAL_3,
        "speaker.wave.2" => SPEAKER_WAVE_2,
        "archivebox" => ARCHIVEBOX,
        "square.on.square" => SQUARE_ON_SQUARE,
        "keyboard" => KEYBOARD,
        "branch" => BRANCH,
        "line.3.horizontal.decrease" => LINE_3_HORIZONTAL_DECREASE,
        "app.badge" => APPLICATIONS,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glyph_is_reachable_by_name() {
        for (name, svg) in ALL {
            assert_eq!(by_name(name), Some(*svg), "{name}");
            assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"), "{name}");
        }
        assert!(by_name("no.such.symbol").is_none());
    }
}
