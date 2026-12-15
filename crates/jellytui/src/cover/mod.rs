//! Cover art: which image an item wants, and the bounded cache of decoded
//! terminal protocols behind it. The bytes underneath live in [`disk`].

mod disk;

pub(crate) use disk::CoverDisk;

use crate::view::DIM;
use color_eyre::eyre::{Result, WrapErr};
use jellysink_core::jellyfin::auth::Api;
use jellysink_core::jellyfin::model::{ImageType, Item};
use ratatui::Frame;
use ratatui::backend::WindowSize;
use ratatui::layout::{Rect, Size};
use ratatui::style::Style;
use ratatui::widgets::Block;
use ratatui_image::FilterType;
use ratatui_image::FontSize;
use ratatui_image::Image;
use ratatui_image::Resize;
use ratatui_image::picker::Picker;
use ratatui_image::picker::cap_parser::QueryStdioOptions;
use ratatui_image::protocol::Protocol;
use std::collections::{HashMap, HashSet, VecDeque};

/// Decoded covers held at once. A grid shows around fifteen, so this carries a
/// few screens of scrollback without the encoded frames adding up.
pub(super) const CACHE_CAPACITY: usize = 64;

/// How far a measured cell must be from the encoded one to count as another
/// display rather than the window's padding.
const NEW_GRID_THRESHOLD: f32 = 0.05;

/// Which image to draw, how large, and against which pixel grid: a protocol is
/// encoded against one rect at one cell size, so after a resize it is wrong.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct CoverKey {
    item_id: String,
    image_type: ImageType,
    image_tag: String,
    size: Size,
    cell: Size,
}

pub(super) struct Covers {
    picker: Picker,
    disk: CoverDisk,
    ready: HashMap<CoverKey, Protocol>,
    order: VecDeque<CoverKey>,
    in_flight: HashSet<CoverKey>,
    /// Covers this session will not ask for again: the server has no artwork
    /// for the item, or a request for it failed.
    unavailable: HashSet<CoverKey>,
}

impl Covers {
    pub(super) fn new(picker: Picker, disk: CoverDisk) -> Self {
        Self {
            picker,
            disk,
            ready: HashMap::new(),
            order: VecDeque::new(),
            in_flight: HashSet::new(),
            unavailable: HashSet::new(),
        }
    }

    pub(super) fn key(&self, item: &Item, size: Size) -> Option<CoverKey> {
        let font_size = self.picker.font_size();
        let (item_id, image_type, image_tag) = image_for(item, size, font_size)?;
        Some(CoverKey {
            item_id: item_id.to_string(),
            image_type,
            image_tag: image_tag.to_string(),
            size,
            cell: Size::new(font_size.width, font_size.height),
        })
    }

    /// A key carries the cell, so everything encoded against the previous one
    /// goes: it could never be looked up again.
    pub(super) fn set_cell_size(&mut self, cell: Option<Size>) {
        let Some(cell) = cell else { return };
        if !self.is_new_grid(cell) {
            return;
        }
        self.picker = repicker(&self.picker, cell);
        self.ready.clear();
        self.order.clear();
        self.unavailable.clear();
    }

    fn is_new_grid(&self, cell: Size) -> bool {
        // One axis is enough: a display's scale is uniform, and the other
        // would differ only in its rounding.
        let font_size = self.picker.font_size();
        let ratio = f32::from(cell.width) / f32::from(font_size.width);
        (ratio - 1.0).abs() >= NEW_GRID_THRESHOLD
    }

    pub(super) fn protocol(&self, key: &CoverKey) -> Option<&Protocol> {
        self.ready.get(key)
    }

    /// Draws `item`'s cover into `area` if it has arrived, and nothing if not.
    pub(super) fn draw(&self, frame: &mut Frame, item: &Item, area: Rect) {
        self.draw_clipped(frame, item, area, area);
    }

    /// Draws the cover for `area` into the part of it that is `visible`, keyed
    /// at the full size so scrolling the rest into view reuses it.
    pub(super) fn draw_clipped(&self, frame: &mut Frame, item: &Item, area: Rect, visible: Rect) {
        let Some(protocol) = self
            .key(item, area.as_size())
            .and_then(|key| self.protocol(&key))
        else {
            return;
        };
        if visible == area {
            frame.render_widget(Image::new(protocol), area);
        } else if matches!(protocol, Protocol::Sixel(_) | Protocol::ITerm2(_)) {
            // Both draw nothing into an area smaller than the image.
            frame.render_widget(Block::new().style(Style::default().bg(DIM)), visible);
        } else {
            frame.render_widget(Image::new(protocol).allow_clipping(true), visible);
        }
    }

    /// Whether the caller should start a request for `key`, marking it in
    /// flight if so.
    pub(super) fn claim(&mut self, key: &CoverKey) -> bool {
        if self.settled(key) {
            return false;
        }
        self.in_flight.insert(key.clone());
        true
    }

    /// Whether any of `keys` is a tile still waiting on a cover it may yet get.
    pub(super) fn any_missing(&self, keys: &[CoverKey]) -> bool {
        keys.iter().any(|key| !self.settled(key))
    }

    fn settled(&self, key: &CoverKey) -> bool {
        self.ready.contains_key(key)
            || self.in_flight.contains(key)
            || self.unavailable.contains(key)
    }

    /// `None` records that the server has no such image. A request that failed
    /// for any other reason goes through [`Covers::give_up`] instead.
    pub(super) fn store(&mut self, key: CoverKey, protocol: Option<Protocol>) {
        self.in_flight.remove(&key);
        let Some(protocol) = protocol else {
            tracing::debug!(item_id = %key.item_id, "no artwork on the server");
            self.unavailable.insert(key);
            return;
        };
        if self.ready.insert(key.clone(), protocol).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > CACHE_CAPACITY {
            if let Some(oldest) = self.order.pop_front() {
                self.ready.remove(&oldest);
            }
        }
    }

    /// One request is all a cover gets: the gate that starts one is the tile
    /// being blank, so asking again costs a request per throttle window.
    pub(super) fn give_up(&mut self, key: &CoverKey) {
        self.in_flight.remove(key);
        self.unavailable.insert(key.clone());
    }

    pub(super) fn picker(&self) -> Picker {
        self.picker.clone()
    }

    pub(super) fn disk(&self) -> CoverDisk {
        self.disk.clone()
    }

    pub(super) fn font_size(&self) -> FontSize {
        self.picker.font_size()
    }
}

/// The picker again at `cell` pixels per cell, keeping the startup query's
/// protocol. Deprecated for that query, which cannot run under the alternate screen.
fn repicker(picker: &Picker, cell: Size) -> Picker {
    #[allow(deprecated)]
    let mut rebuilt = Picker::from_fontsize(FontSize::new(cell.width, cell.height));
    rebuilt.set_protocol_type(picker.protocol_type());
    rebuilt
}

pub(super) const LANDSCAPE: f32 = 16.0 / 9.0;
pub(super) const POSTER: f32 = 2.0 / 3.0;

/// The shape of an item's primary image, as width ÷ height: the server's own
/// measurement where it sent one, otherwise a guess from the kind.
pub(super) fn primary_aspect(item: &Item) -> f32 {
    let wide = matches!(item.kind(), "Episode" | "CollectionFolder" | "UserView");
    item.primary_image_aspect_ratio
        .map(|ratio| ratio as f32)
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
        .unwrap_or(if wide { LANDSCAPE } else { POSTER })
}

/// A landscape box prefers landscape art; a portrait box prefers a poster, the
/// series' where the item has none of its own.
fn image_for(item: &Item, size: Size, font_size: FontSize) -> Option<(&str, ImageType, &str)> {
    let primary = item
        .primary_image_tag()
        .map(|tag| (item.id.as_str(), ImageType::Primary, tag));
    let landscape_box = u32::from(size.width) * u32::from(font_size.width)
        > u32::from(size.height) * u32::from(font_size.height);
    let landscape_art = primary_aspect(item) >= 1.0;
    if !landscape_box {
        let series_poster = item
            .series_id
            .as_deref()
            .zip(item.series_primary_image_tag.as_deref())
            .map(|(series_id, tag)| (series_id, ImageType::Primary, tag));
        return primary
            .filter(|_| !landscape_art)
            .or(series_poster)
            .or(primary);
    }
    if landscape_art {
        return primary;
    }
    let own = |image_type, tag| (item.id.as_str(), image_type, tag);
    let thumb = item.image_tags.thumb.as_deref();
    let backdrop = item.backdrop_image_tags.first().map(String::as_str);
    thumb
        .map(|tag| own(ImageType::Thumb, tag))
        .or(backdrop.map(|tag| own(ImageType::Backdrop, tag)))
        .or(primary)
}

/// How many rows a cover `width` cells wide needs to hold `aspect`. A cell is
/// about twice as tall as it is wide, so this is never the same number.
pub(super) fn rows_for(width: u16, aspect: f32, font_size: FontSize) -> u16 {
    let pixels = f32::from(width) * f32::from(font_size.width) / aspect;
    ((pixels / f32::from(font_size.height)).ceil() as u16).max(1)
}

/// The inverse of [`rows_for`]: how wide a cover `rows` tall comes out.
pub(super) fn columns_for(rows: u16, aspect: f32, font_size: FontSize) -> u16 {
    let pixels = f32::from(rows) * f32::from(font_size.height) * aspect;
    ((pixels / f32::from(font_size.width)).floor() as u16).max(1)
}

/// The largest box of `aspect` (width ÷ height) that fits inside both `area`
/// and `max_rows`, centred horizontally.
pub(super) fn fit(area: Rect, aspect: f32, font_size: FontSize, max_rows: u16) -> Rect {
    let max_rows = max_rows.clamp(1, area.height.max(1));
    let rows_at_full_width = rows_for(area.width, aspect, font_size);
    let (width, height) = if rows_at_full_width <= max_rows {
        (area.width, rows_at_full_width)
    } else {
        let width = columns_for(max_rows, aspect, font_size);
        (width.clamp(1, area.width.max(1)), max_rows)
    };
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y,
        width,
        height,
    }
}

/// The terminal's pixels per cell, from the size the tty reports for the
/// window. `None` where it leaves the pixel fields at zero, as tmux does.
pub(super) fn cell_size(window: WindowSize) -> Option<Size> {
    let (grid, pixels) = (window.columns_rows, window.pixels);
    if grid.width == 0 || grid.height == 0 || pixels.width == 0 || pixels.height == 0 {
        return None;
    }
    Some(Size::new(
        pixels.width / grid.width,
        pixels.height / grid.height,
    ))
}

/// Queries the terminal for its graphics protocol and cell size. Kitty
/// compression is worth it here: deflating runs in `encode`, off the drawing thread.
pub(super) fn detect_picker() -> Picker {
    let options = QueryStdioOptions {
        kitty_compression: true,
        ..QueryStdioOptions::default()
    };
    Picker::from_query_stdio_with_options(options).unwrap_or_else(|_| Picker::halfblocks())
}

/// One cover, resized by the server rather than downloaded whole. Decode and
/// encode are real CPU work, so they run in `spawn_blocking` with the disk cache.
pub(super) async fn fetch(
    api: &Api,
    picker: Picker,
    disk: CoverDisk,
    key: &CoverKey,
) -> Result<Option<Protocol>> {
    let started = std::time::Instant::now();
    let (font_size, size) = (picker.font_size(), key.size);

    let cached = {
        let (disk, picker, key) = (disk.clone(), picker.clone(), key.clone());
        tokio::task::spawn_blocking(move || {
            let bytes = disk.read(&key)?;
            match encode(&bytes, &picker, size) {
                Ok(protocol) => Some(protocol),
                Err(err) => {
                    tracing::debug!(%err, "cached cover discarded");
                    disk.discard(&key);
                    None
                }
            }
        })
        .await
        .wrap_err("cover worker")?
    };
    if let Some(protocol) = cached {
        tracing::trace!(
            item_id = %key.item_id,
            source = "disk",
            total_ms = started.elapsed().as_millis(),
            "cover"
        );
        return Ok(Some(protocol));
    }

    let width = u32::from(size.width) * u32::from(font_size.width);
    let height = u32::from(size.height) * u32::from(font_size.height);
    let Some(bytes) = api
        .image(&key.item_id, key.image_type, &key.image_tag, width, height)
        .await?
    else {
        return Ok(None);
    };
    let (len, fetched_ms) = (bytes.len(), started.elapsed().as_millis());
    let stored = key.clone();
    let protocol = tokio::task::spawn_blocking(move || {
        disk.write(&stored, &bytes);
        encode(&bytes, &picker, size)
    })
    .await
    .wrap_err("cover worker")?;
    tracing::trace!(
        item_id = %key.item_id,
        source = "server",
        bytes = len,
        fetched_ms,
        total_ms = started.elapsed().as_millis(),
        "cover"
    );
    protocol.map(Some)
}

fn encode(bytes: &[u8], picker: &Picker, size: Size) -> Result<Protocol> {
    let image = image::load_from_memory(bytes).wrap_err("decoding cover")?;
    picker
        .new_protocol(image, size, Resize::Fit(Some(FilterType::Lanczos3)))
        .wrap_err("encoding cover for the terminal")
}

#[cfg(test)]
#[path = "mod_test.rs"]
mod tests;
