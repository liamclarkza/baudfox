//! Draws a terminal's screen: cells, the app's own messages in their blocks, selection, matches and cursor.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use baudfox_session::Session;
use baudfox_terminal::{
    CellPosition, Color, CursorShape, Line, NoticeBlock, Palette as TerminalPalette, Rgb, Run, Snapshot, Style,
    Underline,
};
use gpui_kit::{
    App, Bounds, Corners, Element, ElementId, ElementInputHandler, Entity, FocusHandle, Font, FontFeatures, FontStyle,
    FontWeight, GlobalElementId, Hsla, InspectorElementId, LayoutId, PaintQuad, Pixels, Point, Rgba, ShapedLine,
    SharedString, Size, StrikethroughStyle, TextAlign, TextRun, UnderlineStyle, Window, fill, outline, point, px, quad,
    relative, size,
};

use crate::terminal_view::TerminalView;
use crate::theme::{self, Palette, palette};

/// Where the cells are in the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub origin: Point<Pixels>,
    pub cell: Size<Pixels>,
    pub columns: usize,
    pub rows: usize,
}

impl Grid {
    /// The cell at a point of the window. Above, below and beside the grid count on.
    pub fn cell_at(&self, at: Point<Pixels>) -> CellPosition {
        let x = ((at.x - self.origin.x) / self.cell.width).clamp(0., self.columns as f32 - 0.01);
        let row = ((at.y - self.origin.y) / self.cell.height).floor() as i32;
        CellPosition { row, column: x as usize, right_half: x.fract() >= 0.5 }
    }

    fn rows_between(&self, from: f32, to: f32) -> (Pixels, Pixels) {
        (self.origin.y + self.cell.height * from, self.origin.y + self.cell.height * to)
    }

    pub fn cell_bounds(&self, row: usize, columns: Range<usize>) -> Bounds<Pixels> {
        let (top, bottom) = self.rows_between(row as f32, row as f32 + 1.);
        let left = self.origin.x + self.cell.width * columns.start as f32;
        let right = self.origin.x + self.cell.width * columns.end as f32;
        Bounds::from_corners(point(left, top), point(right, bottom))
    }
}

/// The font of the terminal and the size of its cells.
pub struct Cells {
    font: Font,
    font_size: Pixels,
    size: Size<Pixels>,
    /// From the top of a row to the tops of its capitals, and from the baseline to its bottom.
    above_capitals: Pixels,
    below_baseline: Pixels,
}

impl Cells {
    pub fn new(family: SharedString, font_size: Pixels, window: &Window) -> Self {
        let font = Font {
            family,
            // Letters that join would not stay in their cells.
            features: FontFeatures::disable_ligatures(),
            fallbacks: None,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
        };
        let text = window.text_system();
        let id = text.resolve_font(&font);
        let advance = text.advance(id, font_size, 'W').map_or(font_size * 0.6, |advance| advance.width);
        let (ascent, descent) = (text.ascent(id, font_size), text.descent(id, font_size).abs());
        // Whole pixels of the display, so that every column and row is as sharp as the first.
        let size = size(
            window.pixel_snap(advance).max(px(1.)),
            // Boxes drawn with line characters close only if rows are no further apart than the font has them.
            window.pixel_snap((ascent + descent).ceil()).max(px(1.)),
        );
        let baseline = (size.height - ascent - descent) / 2. + ascent;
        // Not every font says how tall its capitals are. This is what most fixed-width fonts have.
        let capitals =
            Some(text.cap_height(id, font_size)).filter(|height| *height > px(0.)).unwrap_or(font_size * 0.72);
        Self { above_capitals: baseline - capitals, below_baseline: size.height - baseline, font, font_size, size }
    }

    /// The space a letter leaves at the sides of its cell.
    fn side_space(&self, letter: Option<char>, window: &Window) -> (Pixels, Pixels) {
        // What most letters leave, for one the font does not have.
        let typical = (px(0.7), px(0.7));
        let Some(letter) = letter else { return typical };
        let text = window.text_system();
        match text.typographic_bounds(text.resolve_font(&self.font), self.font_size, letter) {
            // On Linux a letter's bounds are those of its cell, which say nothing.
            Ok(bounds) if bounds.size.width > px(0.) && bounds.size.width < self.size.width - px(0.1) => {
                (bounds.left().max(px(0.)), (self.size.width - bounds.right()).max(px(0.)))
            }
            _ => typical,
        }
    }

    fn shape(&self, text: SharedString, look: &Look, cells: Option<usize>, window: &Window) -> ShapedLine {
        let run = TextRun {
            len: text.len(),
            font: Font {
                weight: if look.bold { FontWeight::BOLD } else { FontWeight::NORMAL },
                style: if look.italic { FontStyle::Italic } else { FontStyle::Normal },
                ..self.font.clone()
            },
            color: look.color,
            background_color: None,
            underline: look.underline,
            strikethrough: look.strikethrough,
        };
        let width = cells.map(|cells| self.size.width * cells as f32);
        window.text_system().shape_line(text, self.font_size, &[run], width)
    }
}

/// A run's style in colours of the window.
struct Look {
    color: Hsla,
    background: Option<Hsla>,
    bold: bool,
    italic: bool,
    underline: Option<UnderlineStyle>,
    strikethrough: Option<StrikethroughStyle>,
}

struct Colors {
    palette: &'static Palette,
    terminal: TerminalPalette,
    foreground: Hsla,
    background: Hsla,
}

fn hsla(Rgb(r, g, b): Rgb) -> Hsla {
    Rgba { r: f32::from(r) / 255., g: f32::from(g) / 255., b: f32::from(b) / 255., a: 1. }.into()
}

impl Colors {
    fn new(snapshot: &Snapshot, cx: &App) -> Self {
        let palette = palette(cx);
        let device = &snapshot.device_colors;
        Self {
            palette,
            terminal: theme::terminal_palette(cx),
            foreground: device.foreground.map_or(palette.fg.into(), hsla),
            background: device.background.map_or(palette.bg1.into(), hsla),
        }
    }

    fn resolve(&self, color: Color, default: Hsla) -> Hsla {
        match color {
            Color::Default => default,
            Color::Indexed(index) => hsla(self.terminal.indexed(index)),
            Color::Rgb(rgb) => hsla(rgb),
        }
    }

    fn look(&self, style: &Style, notice: bool) -> Look {
        let mut color = self.resolve(style.foreground, self.foreground);
        let mut background = (style.background != Color::Default).then(|| self.resolve(style.background, color));
        if style.inverse {
            (color, background) = (background.unwrap_or(self.background), Some(color));
        }
        if notice {
            color = self.palette.notice.into();
        }
        if style.dim {
            color = color.opacity(0.6);
        }
        if style.hidden {
            color = gpui_kit::transparent_black();
        }
        let line = style.underline_color.map_or(color, |line| self.resolve(line, color));
        Look {
            color,
            background,
            bold: style.bold,
            italic: style.italic,
            underline: (style.underline != Underline::None).then(|| UnderlineStyle {
                thickness: px(if style.underline == Underline::Double { 2. } else { 1. }),
                color: Some(line),
                wavy: style.underline == Underline::Curly,
            }),
            strikethrough: style.strikeout.then(|| StrikethroughStyle { thickness: px(1.), color: Some(color) }),
        }
    }
}

/// The terminal's cells. It fills what it is in, and tells the terminal how many columns and rows that makes.
pub struct TerminalElement {
    pub view: Entity<TerminalView>,
    pub session: Entity<Session>,
    pub focus: FocusHandle,
    pub cells: Cells,
    /// Where to leave the grid for the mouse.
    pub grid: Rc<Cell<Option<Grid>>>,
    /// Whether a blinking cursor is in its visible half.
    pub cursor_lit: bool,
    /// What an input method is composing.
    pub composing: Option<SharedString>,
    /// The link under the pointer, as a cell in it.
    pub hovered: Option<(usize, usize)>,
}

#[derive(Default)]
pub struct Frame {
    /// In the order they are painted, below the text.
    quads: Vec<PaintQuad>,
    text: Vec<(Point<Pixels>, ShapedLine)>,
    /// Over the text, with the character that it covers.
    cursor: Vec<PaintQuad>,
    cursor_text: Option<(Point<Pixels>, ShapedLine)>,
}

impl TerminalElement {
    /// Fits the terminal to the space there is, and takes what it shows.
    fn lay_out(&self, bounds: Bounds<Pixels>, cx: &mut App) -> (Grid, Snapshot) {
        let cell = self.cells.size;
        let columns = ((bounds.size.width / cell.width) as usize).max(1);
        let rows = ((bounds.size.height / cell.height) as usize).max(1);
        let wait = self.view.update(cx, |view, cx| view.waits_with_resizing(columns, rows, cx));
        let snapshot = self.session.update(cx, |session, _| {
            let terminal = session.terminal_mut();
            if !wait && (terminal.columns(), terminal.rows()) != (columns, rows) {
                terminal.resize(columns, rows);
            }
            terminal.snapshot()
        });
        (Grid { origin: bounds.origin, cell, columns, rows }, snapshot)
    }

    fn draw_line(&self, grid: &Grid, row: usize, line: &Line, colors: &Colors, frame: &mut Frame, window: &Window) {
        let cells = |columns: &Range<usize>| grid.cell_bounds(row, columns.clone());
        for run in &line.runs {
            let look = colors.look(&run.style, line.notice);
            if let Some(background) = look.background {
                frame.quads.push(fill(cells(&run.columns), background));
            }
            let text = &line.text[run.text.clone()];
            if text.trim_matches(' ').is_empty() && look.underline.is_none() && look.strikethrough.is_none() {
                continue;
            }
            let shaped =
                self.cells.shape(text.to_owned().into(), &look, (!run.combined).then_some(run.cell_width), window);
            frame.text.push((cells(&run.columns).origin, shaped));
        }
        for found in &line.matches {
            frame.quads.push(fill(cells(found), colors.palette.accent_dim));
        }
        if let Some(found) = &line.current_match {
            frame.quads.push(outline(cells(found), colors.palette.ember, gpui_kit::BorderStyle::Solid));
        }
        if let Some(selected) = &line.selection {
            frame.quads.push(fill(cells(selected), colors.palette.selection));
        }
    }

    /// What a block has around its text: a cell, and the sliver that the first letter leaves in its own.
    fn notice_space(&self, first: Option<char>, window: &Window) -> Pixels {
        self.cells.size.width + self.cells.side_space(first, window).0
    }

    /// How far to move everything up when the very first thing is a message of the app. The empty row above it is there
    /// for its block to reach into; moved by the rest of that row, the block is as far from the top as from the side.
    fn space_over_first_notice(&self, snapshot: &Snapshot, window: &Window) -> Pixels {
        let starts_with_one = snapshot.scroll.first_line == 0
            && snapshot.notices.first().is_some_and(|block| block.row == 1 && block.space_above)
            && snapshot.lines.first().is_some_and(|line| line.text.trim().is_empty());
        if !starts_with_one {
            return px(0.);
        }
        let first = snapshot.lines.get(1).and_then(|line| line.text.trim().chars().next());
        let above = self.notice_space(first, window) - self.cells.above_capitals;
        window.pixel_snap((self.cells.size.height - above).max(px(0.)))
    }

    /// A rounded block around a message of the app, so that it reads as something apart from the device's output.
    ///
    /// The space around the text is the same on every side as the eye measures it: from the letters, not from the cells
    /// they sit in. The text starts one cell in, so the space is that cell and the sliver the first letter leaves in
    /// its own. The other sides are set to match it; above and below, the block reaches into the empty rows that a
    /// message is written between.
    fn notice_block(
        &self,
        grid: &Grid,
        block: &NoticeBlock,
        lines: &[Line],
        colors: &Colors,
        window: &Window,
    ) -> PaintQuad {
        let text = |row: i32| {
            let line = usize::try_from(block.row + row).ok().and_then(|row| lines.get(row));
            line.map(|line| line.text.trim().to_owned()).unwrap_or_default()
        };
        let space = self.notice_space(text(0).chars().next(), window);
        // The row that reaches furthest to the right decides where the block ends.
        let widest = (0..block.rows as i32).map(text).max_by_key(|text| text.chars().count()).unwrap_or_default();
        let right_gap = self.cells.side_space(widest.chars().next_back(), window).1;
        let above = if block.space_above { (space - self.cells.above_capitals).max(px(0.)) } else { px(0.) };
        let below = if block.space_below { (space - self.cells.below_baseline).max(px(0.)) } else { px(0.) };
        let (top, bottom) = grid.rows_between(block.row as f32, block.row as f32 + block.rows as f32);
        // `columns` has a cell of space after the text already.
        let right = grid.cell.width * block.columns as f32 - right_gap + (space - grid.cell.width);
        let bounds = Bounds::from_corners(
            point(grid.origin.x, top - above),
            point(grid.origin.x + right.min(grid.cell.width * grid.columns as f32), bottom + below),
        );
        quad(
            bounds,
            Corners::all(px(7.)),
            colors.palette.notice_fill,
            px(1.),
            colors.palette.notice_edge,
            gpui_kit::BorderStyle::Solid,
        )
    }

    fn draw_cursor(&self, grid: &Grid, snapshot: &Snapshot, colors: &Colors, frame: &mut Frame, window: &Window) {
        let Some(cursor) = &snapshot.cursor else { return };
        let bounds = grid.cell_bounds(cursor.row, cursor.column..cursor.column + cursor.width);
        let color: Hsla = snapshot.device_colors.cursor.map_or(colors.palette.ember.into(), hsla);
        if let Some(text) = &self.composing {
            // What is being composed goes where it will be typed.
            let look = Look {
                color: colors.foreground,
                background: None,
                bold: false,
                italic: false,
                underline: Some(UnderlineStyle { thickness: px(1.), color: Some(color), wavy: false }),
                strikethrough: None,
            };
            let shaped = self.cells.shape(text.clone(), &look, None, window);
            frame
                .cursor
                .push(fill(Bounds { size: size(shaped.width, bounds.size.height), ..bounds }, colors.background));
            frame.cursor_text = Some((bounds.origin, shaped));
            return;
        }
        if !self.focus.is_focused(window) {
            frame.cursor.push(outline(bounds, color.opacity(0.7), gpui_kit::BorderStyle::Solid));
            return;
        }
        if cursor.blinking && !self.cursor_lit {
            return;
        }
        match cursor.shape {
            CursorShape::Block => {
                frame.cursor.push(fill(bounds, color));
                let line = &snapshot.lines[cursor.row];
                let run = line.runs.iter().find(|run| run.columns.contains(&cursor.column));
                if let Some((run, text)) = run.map(|run| (run, character_at(line, run, cursor.column))) {
                    let look = Look { color: colors.palette.on_ember.into(), ..colors.look(&run.style, false) };
                    frame.cursor_text = Some((bounds.origin, self.cells.shape(text.into(), &look, None, window)));
                }
            }
            CursorShape::Underline => {
                let top = bounds.bottom() - px(2.);
                frame.cursor.push(fill(Bounds::from_corners(point(bounds.left(), top), bounds.bottom_right()), color));
            }
            CursorShape::Bar => {
                frame.cursor.push(fill(Bounds { size: size(px(2.), bounds.size.height), ..bounds }, color));
            }
        }
    }
}

/// What is in a cell of a run.
fn character_at(line: &Line, run: &Run, column: usize) -> String {
    let text = &line.text[run.text.clone()];
    if run.combined {
        return text.to_owned();
    }
    text.chars().nth((column - run.columns.start) / run.cell_width.max(1)).map(String::from).unwrap_or_default()
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Frame;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style =
            gpui_kit::Style { size: size(relative(1.).into(), relative(1.).into()), ..gpui_kit::Style::default() };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Frame {
        let (mut grid, snapshot) = self.lay_out(window.pixel_snap_bounds(bounds), cx);
        grid.origin.y -= self.space_over_first_notice(&snapshot, window);
        self.grid.set(Some(grid));
        self.view.update(cx, |view, _| view.scrolled(&snapshot.scroll, &grid, bounds));
        let colors = Colors::new(&snapshot, cx);
        let mut frame = Frame::default();
        if snapshot.device_colors.background.is_some() {
            frame.quads.push(fill(bounds, colors.background));
        }
        for block in &snapshot.notices {
            frame.quads.push(self.notice_block(&grid, block, &snapshot.lines, &colors, window));
        }
        for (row, line) in snapshot.lines.iter().enumerate() {
            self.draw_line(&grid, row, line, &colors, &mut frame, window);
        }
        if let Some(link) = self.hovered.and_then(|(row, column)| snapshot.link_at(row, column)) {
            for span in &link.spans {
                let mut line = grid.cell_bounds(span.row, span.columns.clone());
                line.origin.y = line.bottom() - px(1.);
                line.size.height = px(1.);
                frame.quads.push(fill(line, colors.palette.accent));
            }
        }
        // Nothing can be typed while the port is closed.
        if self.session.read(cx).is_open() {
            self.draw_cursor(&grid, &snapshot, &colors, &mut frame, window);
        }
        frame
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        frame: &mut Frame,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.handle_input(&self.focus, ElementInputHandler::new(bounds, self.view.clone()), cx);
        let height = self.cells.size.height;
        for quad in frame.quads.drain(..) {
            window.paint_quad(quad);
        }
        // It fails only for a glyph that cannot be drawn, and then the others are worth having.
        window.paint_layer(|window| {
            for (origin, line) in &frame.text {
                let _ = line.paint(*origin, height, TextAlign::Left, None, window, cx);
            }
        });
        for quad in frame.cursor.drain(..) {
            window.paint_quad(quad);
        }
        if let Some((origin, line)) = &frame.cursor_text {
            window.paint_layer(|window| {
                let _ = line.paint(*origin, height, TextAlign::Left, None, window, cx);
            });
        }
    }
}
