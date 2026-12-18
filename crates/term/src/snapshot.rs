//! What the UI draws: the visible rows with fully resolved colours, plus cursor and modes.

use crate::palette::Rgb;

/// Per-cell attributes. Colours in [`Cell`] already account for inverse, dim, hidden and
/// bold-as-bright; the flags tell the renderer which font face and decorations to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CellFlags(pub u16);

impl CellFlags {
    pub const BOLD: CellFlags = CellFlags(1);
    pub const ITALIC: CellFlags = CellFlags(1 << 1);
    /// Any underline style (single, double, curly, dotted, dashed).
    pub const UNDERLINE: CellFlags = CellFlags(1 << 2);
    pub const DOUBLE_UNDERLINE: CellFlags = CellFlags(1 << 3);
    pub const UNDERCURL: CellFlags = CellFlags(1 << 4);
    pub const STRIKEOUT: CellFlags = CellFlags(1 << 5);
    /// SGR 7 was set (fg/bg are already swapped).
    pub const INVERSE: CellFlags = CellFlags(1 << 6);
    /// SGR 2 was set (fg is already faded).
    pub const DIM: CellFlags = CellFlags(1 << 7);
    /// SGR 8 was set (fg already equals bg).
    pub const HIDDEN: CellFlags = CellFlags(1 << 8);
    /// First half of a double-width character; the next cell is a [`CellFlags::WIDE_SPACER`].
    pub const WIDE: CellFlags = CellFlags(1 << 9);
    /// Second half of a double-width character: draw nothing but its background.
    pub const WIDE_SPACER: CellFlags = CellFlags(1 << 10);
    /// Inside the mouse selection. The renderer paints the selection colour itself.
    pub const SELECTED: CellFlags = CellFlags(1 << 11);
    /// Background is the terminal's default background: the renderer may skip filling it.
    pub const DEFAULT_BG: CellFlags = CellFlags(1 << 12);

    pub const fn empty() -> Self {
        CellFlags(0)
    }

    pub const fn contains(self, other: CellFlags) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn insert(&mut self, other: CellFlags) {
        self.0 |= other.0;
    }
}

impl std::ops::BitOr for CellFlags {
    type Output = CellFlags;
    fn bitor(self, rhs: CellFlags) -> CellFlags {
        CellFlags(self.0 | rhs.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cell {
    pub ch: char,
    pub fg: Rgb,
    pub bg: Rgb,
    pub flags: CellFlags,
    /// Combining characters drawn on top of `ch` (rare; `None` for almost every cell).
    pub combining: Option<Box<[char]>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Row {
    /// Exactly [`Snapshot::cols`] cells.
    pub cells: Vec<Cell>,
    /// The line continues on the next row (soft wrap).
    pub wrapped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Beam,
    HollowBlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cursor {
    /// Viewport row and column.
    pub row: usize,
    pub col: usize,
    pub shape: CursorShape,
    /// False when the application hid it (DECTCEM) or it is scrolled out of view.
    pub visible: bool,
    /// The cursor sits on a double-width character (draw it two cells wide).
    pub wide: bool,
    /// Block cursor fill colour and the text colour inside it.
    pub color: Rgb,
    pub text_color: Rgb,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub cols: usize,
    pub rows: usize,
    /// Visible rows, top to bottom (`rows` entries).
    pub lines: Vec<Row>,
    pub cursor: Cursor,
    /// Default background and foreground of the palette in effect (after OSC 10/11).
    pub background: Rgb,
    pub foreground: Rgb,
    /// Title set by the application (OSC 0/2), if any.
    pub title: Option<String>,
    /// The alternate screen (full-screen apps like vim, less, htop) is active.
    pub alt_screen: bool,
    /// How many lines the view is scrolled up into history (0 = following output).
    pub display_offset: usize,
    /// Lines of scrollback currently stored.
    pub history_size: usize,
    /// A mouse selection exists.
    pub has_selection: bool,
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    /// The application asked for mouse reports (not forwarded by this engine; see README).
    pub mouse_reporting: bool,
}
