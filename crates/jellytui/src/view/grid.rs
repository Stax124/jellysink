//! The cover grid: how many tiles fit, which of them are on screen, and the
//! tiles themselves.

use super::{ACCENT, DIM, panel, to_width};
use crate::cover::{self, Covers};
use crate::nav::Rows;
use jellysink_core::jellyfin::model::Item;
use ratatui::Frame;
use ratatui::layout::{Rect, Size};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use ratatui_image::FontSize;

const GAP: u16 = 1;
/// The per-tile progress track. An eighth block (`▔`) is a hairline at any font
/// size; an upper half block is four times the height.
const TRACK: &str = "🮂";
/// Under every cover: the shelf rule, the name, and the year/runtime line.
const LABEL_HEIGHT: u16 = 3;

/// Rows of tiles a grid aims to fill the height with. Spending a big monitor's
/// height on bigger covers reads better than five rows of thumbnails.
const TARGET_ROWS: u16 = 2;
/// A Home shelf is one row of tiles in half the body.
const SHELF_ROWS: u16 = 1;
/// The floor under that, which stops a 16:9 still taking a third of a wide
/// screen. A level with fewer items than this spreads over its own count.
const MIN_COLUMNS: u16 = 4;
/// Cells under the last full row kept for the top of the next, so a level with
/// more below never looks finished.
const PEEK: u16 = 4;
/// The narrowest cut-off tile a shelf draws at its right edge.
const MIN_PEEK_WIDTH: u16 = 2;

/// Which tiles past the full ones a grid draws clipped to its edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Peek {
    None,
    /// The top of the next row, under a grid.
    Row,
    /// The first tile of the next screenful, at a shelf's right edge.
    Column,
}

/// What a grid has to lay out: the rows of tiles it aims to fill the height
/// with, and how many items there are to fill them. Both bound the answer.
#[derive(Debug, Clone, Copy)]
struct Shape {
    target_rows: u16,
    item_count: usize,
    /// How the grid peeks if the level overflows it.
    peeks: Peek,
}

/// The narrowest a cover may be, whatever the height says. A 2:3 poster stays
/// legible narrow; a 16:9 still does not.
fn minimum_cover_width(aspect: f32) -> u16 {
    if aspect > 1.0 { 24 } else { 16 }
}

/// The tallest a cover may be with its label still inside `area`: `render`
/// skips a taller tile, so no cover may exceed it, budget or not.
fn one_row_budget(area: Rect) -> u16 {
    area.height.saturating_sub(LABEL_HEIGHT).max(1)
}

/// The tallest a cover may be if `target_rows` of them are to fit, or `None`
/// when more than one row cannot fit at the minimum width.
fn cover_height_budget(
    area: Rect,
    aspect: f32,
    font_size: FontSize,
    target_rows: u16,
) -> Option<u16> {
    if target_rows <= 1 {
        return Some(one_row_budget(area));
    }
    let budget = (area.height / target_rows).saturating_sub(LABEL_HEIGHT);
    let floor = cover::rows_for(minimum_cover_width(aspect), aspect, font_size);
    (budget >= floor).then_some(budget)
}

/// What a cover would like to be before the columns are evened out: whatever the
/// height budget affords, bounded by [`MIN_COLUMNS`] and [`minimum_cover_width`].
fn preferred_cover_width(area: Rect, aspect: f32, font_size: FontSize, shape: Shape) -> u16 {
    let minimum = minimum_cover_width(aspect);
    let Some(budget) = cover_height_budget(area, aspect, font_size, shape.target_rows) else {
        return minimum.min(cover::columns_for(one_row_budget(area), aspect, font_size));
    };
    let spread = u16::try_from(shape.item_count)
        .unwrap_or(MIN_COLUMNS)
        .clamp(1, MIN_COLUMNS);
    let widest = (area.width.saturating_sub(GAP * (spread - 1)) / spread).max(minimum);
    let wanted = cover::columns_for(budget, aspect, font_size);
    // A shelf is bound by its height, so widening the tile to the floor would
    // only fit fewer covers at the same size.
    if shape.target_rows == 1 {
        return wanted.min(widest);
    }
    wanted.clamp(minimum, widest)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Metrics {
    pub(crate) columns: usize,
    pub(crate) rows: usize,
    pub(crate) cover: Size,
    pub(crate) peek: Peek,
}

impl Metrics {
    /// The full tiles on screen; `columns` and `rows` never count a peek.
    pub(crate) fn page(&self) -> usize {
        self.columns * self.rows
    }

    /// The page plus the clipped tiles the peek draws after it.
    pub(crate) fn drawn(&self) -> usize {
        self.page()
            + match self.peek {
                Peek::None => 0,
                Peek::Row => self.columns,
                Peek::Column => 1,
            }
    }

    fn overflows(&self, item_count: usize) -> bool {
        item_count.div_ceil(self.columns) > self.rows
    }

    fn tile_height(&self) -> u16 {
        self.cover.height + LABEL_HEIGHT
    }
}

/// Tile geometry for the grid's *inner* area — see [`inner`].
fn metrics(area: Rect, aspect: f32, font_size: FontSize, shape: Shape) -> Metrics {
    let full = layout(area, aspect, font_size, shape);
    if !full.overflows(shape.item_count) {
        return full;
    }
    match shape.peeks {
        Peek::None => full,
        Peek::Row => {
            let peeking = Metrics {
                peek: Peek::Row,
                ..full
            };
            let rows = u16::try_from(full.rows).unwrap_or(u16::MAX);
            if area.height.saturating_sub(full.tile_height() * rows) >= PEEK {
                return peeking;
            }
            if let Some(grid) = shrunk(area, aspect, font_size, &full) {
                let peek = if grid.overflows(shape.item_count) {
                    Peek::Row
                } else {
                    Peek::None
                };
                return Metrics { peek, ..grid };
            }
            // The last full row becomes the peek, which `render` cuts at its cover.
            Metrics {
                rows: full.rows.saturating_sub(1).max(1),
                ..peeking
            }
        }
        Peek::Column => {
            let columns = u16::try_from(full.columns).unwrap_or(u16::MAX);
            let used = columns.saturating_mul(full.cover.width + GAP);
            let peek = if area.width.saturating_sub(used) >= MIN_PEEK_WIDTH {
                Peek::Column
            } else {
                Peek::None
            };
            Metrics { peek, ..full }
        }
    }
}

/// `full` with its covers just short enough to free `PEEK` cells, or `None`
/// when that would cost over a third of a cover or break the width floor.
fn shrunk(area: Rect, aspect: f32, font_size: FontSize, full: &Metrics) -> Option<Metrics> {
    let rows = u16::try_from(full.rows).unwrap_or(u16::MAX);
    let budget = (area.height.saturating_sub(PEEK) / rows).saturating_sub(LABEL_HEIGHT);
    if budget == 0 || budget * 3 < full.cover.height * 2 {
        return None;
    }
    let narrower = fit_cover(area, full.columns, aspect, font_size, budget);
    let columns = (area.width.saturating_add(GAP) / narrower.width.saturating_add(GAP)).max(1);
    let columns = usize::from(columns);
    let cover = fit_cover(area, columns, aspect, font_size, budget);
    (cover.width >= minimum_cover_width(aspect)).then_some(Metrics {
        columns,
        cover,
        ..*full
    })
}

/// The full tiles `area` holds, before any peek.
fn layout(area: Rect, aspect: f32, font_size: FontSize, shape: Shape) -> Metrics {
    let preferred = preferred_cover_width(area, aspect, font_size, shape);
    let columns = (area.width.saturating_add(GAP) / preferred.saturating_add(GAP)).max(1);
    let columns = usize::from(columns);
    let max_rows = cover_height_budget(area, aspect, font_size, shape.target_rows)
        .unwrap_or(one_row_budget(area));
    let cover = fit_cover(area, columns, aspect, font_size, max_rows);
    let tile_height = cover.height + LABEL_HEIGHT;
    // Covers bound by the width leave room for rows past the target, and blank
    // room there reads as the end of the level. A shelf stays one row.
    let fits = match shape.peeks {
        Peek::Column => (area.height / tile_height).clamp(1, shape.target_rows.max(1)),
        Peek::None | Peek::Row => (area.height / tile_height).max(1),
    };
    let fits = usize::from(fits);
    Metrics {
        columns,
        // Rows the grid draws, not rows it could hold: a level too short to
        // fill it must not reserve the height of an empty row.
        rows: fits.min(shape.item_count.div_ceil(columns).max(1)),
        cover,
        peek: Peek::None,
    }
}

/// The cover `columns` evenly spread over `area` hold, no taller than `max_rows`.
fn fit_cover(area: Rect, columns: usize, aspect: f32, font_size: FontSize, max_rows: u16) -> Size {
    let columns = u16::try_from(columns).unwrap_or(u16::MAX).max(1);
    let evened = ((area.width.saturating_sub(GAP * (columns - 1))) / columns).max(1);
    // Evening the columns out can hand a cover more of them than it asked for,
    // and a poster obeying its aspect would grow out of the height budget.
    cover::fit(
        Rect::new(0, 0, evened, max_rows),
        aspect,
        font_size,
        max_rows,
    )
    .as_size()
}

/// The grid `items` fill in `area`, the block included; `None` when there are none.
pub(crate) fn metrics_for(area: Rect, items: &[Item], font_size: FontSize) -> Option<Metrics> {
    let first = items.first()?;
    Some(metrics(
        inner(area),
        cover::primary_aspect(first),
        font_size,
        Shape {
            target_rows: TARGET_ROWS,
            item_count: items.len(),
            peeks: Peek::Row,
        },
    ))
}

/// A Home shelf mixes movies with episodes, so it is landscape whatever its
/// first item is.
pub(crate) fn shelf_metrics_for(
    area: Rect,
    items: &[Item],
    font_size: FontSize,
) -> Option<Metrics> {
    (!items.is_empty()).then(|| {
        metrics(
            inner(area),
            cover::LANDSCAPE,
            font_size,
            Shape {
                target_rows: SHELF_ROWS,
                item_count: items.len(),
                peeks: Peek::Column,
            },
        )
    })
}

/// Search mixes kinds, so every result is a poster whatever its first item is.
pub(crate) fn search_metrics_for(
    area: Rect,
    items: &[Item],
    font_size: FontSize,
) -> Option<Metrics> {
    (!items.is_empty()).then(|| {
        metrics(
            inner(area),
            cover::POSTER,
            font_size,
            Shape {
                target_rows: TARGET_ROWS,
                item_count: items.len(),
                peeks: Peek::Row,
            },
        )
    })
}

/// Scrolls by the least that brings the selection back on screen.
pub(crate) fn scroll_to(offset: usize, selected: usize, metrics: &Metrics) -> usize {
    let row = selected / metrics.columns;
    if row < offset {
        row
    } else if row >= offset + metrics.rows {
        row + 1 - metrics.rows
    } else {
        offset
    }
}

fn inner(area: Rect) -> Rect {
    block(Line::default(), true).inner(area)
}

fn block(title: Line<'_>, focused: bool) -> Block<'_> {
    panel(title).border_style(Style::default().fg(if focused { ACCENT } else { DIM }))
}

/// What a grid draws and where its cursor is. Home draws two of these at once,
/// so neither the rows nor the focus can be read back off the screen.
pub(crate) struct View<'a> {
    pub(crate) rows: &'a Rows,
    /// The same metrics the cover requests were made for; `None` when empty.
    pub(crate) metrics: Option<Metrics>,
    pub(crate) focused: bool,
}

pub(crate) fn render(
    frame: &mut Frame,
    area: Rect,
    title: Line<'_>,
    view: View<'_>,
    covers: &Covers,
) {
    let block = block(title, view.focused);
    let area_inner = block.inner(area);
    frame.render_widget(block, area);
    let Some(metrics) = view.metrics else {
        frame.render_widget(
            Paragraph::new(Span::styled("nothing here", Style::default().fg(DIM))),
            area_inner,
        );
        return;
    };

    let start = view.rows.offset * metrics.columns;
    let top = area_inner.y;
    let stride = metrics.cover.width + GAP;
    // The covers cannot spend what the height budget left over, so the row is
    // centred rather than hanging a whole tile's worth of blank off one side;
    // a shelf peeking at its next tile spends it on that instead.
    let used = u16::try_from(metrics.columns)
        .unwrap_or(1)
        .saturating_mul(stride)
        .saturating_sub(GAP);
    let left = match metrics.peek {
        Peek::Column => area_inner.x,
        Peek::None | Peek::Row => area_inner.x + area_inner.width.saturating_sub(used) / 2,
    };
    let items = view.rows.items.iter().enumerate();
    for (index, item) in items.skip(start).take(metrics.drawn()) {
        let slot = index - start;
        let (column, row) = match metrics.peek {
            Peek::Column => (slot, 0),
            Peek::None | Peek::Row => (slot % metrics.columns, slot / metrics.columns),
        };
        let column = u16::try_from(column).unwrap_or(u16::MAX);
        let row = u16::try_from(row).unwrap_or(u16::MAX);
        let tile = Rect {
            x: left.saturating_add(column.saturating_mul(stride)),
            y: top.saturating_add(row.saturating_mul(metrics.tile_height())),
            width: metrics.cover.width,
            height: metrics.tile_height(),
        };
        // A peeking row stops at its cover: labels would make it read as whole.
        let shown = if slot >= metrics.page() && metrics.peek == Peek::Row {
            Rect {
                height: metrics.cover.height,
                ..tile
            }
        } else {
            tile
        };
        let visible = shown.intersection(area_inner);
        if visible.is_empty() {
            continue;
        }
        let caption = caption_style(index == view.rows.selected, view.focused);
        render_tile(frame, tile, visible, item, caption, covers);
    }
}

/// The caption carries the cursor, so an unfocused shelf still shows where it
/// was left without competing with the shelf that has focus.
fn caption_style(selected: bool, focused: bool) -> Style {
    let style = Style::default().add_modifier(Modifier::BOLD);
    match (selected, focused) {
        (true, true) => style.fg(Color::Black).bg(ACCENT),
        (true, false) => style.fg(Color::Black).bg(DIM),
        (false, _) => style,
    }
}

/// Draws the part of `tile` that is `visible`; only a peek is ever cut.
fn render_tile(
    frame: &mut Frame,
    tile: Rect,
    visible: Rect,
    item: &Item,
    caption: Style,
    covers: &Covers,
) {
    let cover = Rect {
        height: tile.height.saturating_sub(LABEL_HEIGHT),
        ..tile
    };
    let shown = cover.intersection(visible);
    if !shown.is_empty() {
        covers.draw_clipped(frame, item, cover, shown);
    }

    let rows = [
        watched_rule(item, cover.width),
        Line::from(Span::styled(to_width(&item.label(), cover.width), caption)),
        Line::from(Span::styled(
            to_width(&caption_meta(item), cover.width),
            Style::default().fg(DIM),
        )),
    ];
    for (offset, span) in rows.into_iter().enumerate() {
        let y = cover.y + cover.height + u16::try_from(offset).unwrap_or(0);
        if y >= visible.bottom() {
            break;
        }
        frame.render_widget(
            Paragraph::new(span),
            Rect {
                x: visible.x,
                y,
                width: visible.width,
                height: 1,
            },
        );
    }
}

/// The shelf rule under a cover, doubling as a partly watched item's progress
/// bar. Selection is carried by the caption's highlight, not by this.
fn watched_rule(item: &Item, width: u16) -> Line<'static> {
    let fraction = if item.played() {
        1.0
    } else {
        item.watched_fraction().unwrap_or(0.0)
    };
    let filled = ((f64::from(width) * fraction).round() as u16).min(width);
    Line::from(vec![
        Span::styled(
            TRACK.repeat(usize::from(filled)),
            Style::default().fg(ACCENT),
        ),
        Span::styled(
            TRACK.repeat(usize::from(width - filled)),
            Style::default().fg(DIM),
        ),
    ])
}

/// A tile is only as wide as its cover, so this is the two facts worth that
/// row. Progress is the rule above, and the count says what a tick would.
fn caption_meta(item: &Item) -> String {
    [
        item.unplayed_count().map(|count| format!("{count} left")),
        item.community_rating.map(|rating| format!("★ {rating:.1}")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

#[cfg(test)]
#[path = "grid_test.rs"]
mod tests;
