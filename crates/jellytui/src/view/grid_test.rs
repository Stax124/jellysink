use super::*;
use crate::cover::Covers;
use crate::test_support::{covers, item, render_buffer};
use ratatui::buffer::Buffer;
use serde_json::json;

const FONT_SIZE: FontSize = FontSize {
    width: 8,
    height: 16,
};

fn columns(metrics: &Metrics) -> u16 {
    u16::try_from(metrics.columns).unwrap()
}

/// More items than any of these areas can hold, for the cases that are about
/// the geometry rather than about a level too short to fill it.
fn full(target_rows: u16) -> Shape {
    Shape {
        target_rows,
        item_count: 200,
        peeks: if target_rows == SHELF_ROWS {
            Peek::Column
        } else {
            Peek::Row
        },
    }
}

#[test]
fn tiles_fill_the_row_and_posters_pack_tighter_than_stills() {
    let area = Rect::new(0, 0, 94, 24);
    let posters = metrics(area, 2.0 / 3.0, FONT_SIZE, full(TARGET_ROWS));
    let stills = metrics(area, 16.0 / 9.0, FONT_SIZE, full(TARGET_ROWS));

    assert!(posters.columns > stills.columns, "{posters:?} {stills:?}");
    assert!(stills.cover.width > posters.cover.width, "{stills:?}");

    for grid in [posters, stills] {
        let used = grid.cover.width * columns(&grid) + GAP * (columns(&grid) - 1);
        assert!(used <= area.width, "{grid:?} overruns {}", area.width);
        assert!(
            area.width - used < grid.cover.width,
            "{grid:?} leaves room for another tile"
        );
    }
}

/// A grid of `items` drawn into `area`, and the metrics it was drawn with.
fn draw_grid(items: Vec<Item>, area: Rect) -> (Buffer, Metrics) {
    let covers = covers();
    let grid = metrics_for(area, &items, covers.font_size()).unwrap();
    let mut rows = Rows::default();
    rows.fill(items);
    (draw_rows(&rows, area, grid, &covers), grid)
}

fn draw_rows(rows: &Rows, area: Rect, grid: Metrics, covers: &Covers) -> Buffer {
    render_buffer(area.width, area.height, |frame| {
        let view = View {
            rows,
            metrics: Some(grid),
            focused: true,
        };
        render(frame, area, Line::from(" Shows "), view, covers);
    })
}

const RED: Color = Color::Rgb(255, 0, 0);

/// Covers holding a solid red cover at `size` for every one of `items`.
fn red_covers(items: &[Item], size: Size) -> Covers {
    let picker = ratatui_image::picker::Picker::halfblocks();
    let red = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        400,
        400,
        image::Rgb([255, 0, 0]),
    ));
    let mut covers = covers();
    for item in items {
        let protocol = picker
            .new_protocol(red.clone(), size, ratatui_image::Resize::Fit(None))
            .unwrap();
        covers.store(covers.key(item, size).unwrap(), Some(protocol));
    }
    covers
}

fn episodes(count: usize) -> Vec<Item> {
    (0..count)
        .map(|index| {
            item(json!({
                "Id": index.to_string(), "Name": "e", "Type": "Episode",
                "ImageTags": {"Primary": "tag"}
            }))
        })
        .collect()
}

fn posters(count: usize) -> Vec<Item> {
    (0..count)
        .map(|index| item(json!({"Id": index.to_string(), "Name": "s", "Type": "Series"})))
        .collect()
}

fn red_rows(buffer: &Buffer, rows: std::ops::Range<u16>) -> bool {
    rows.into_iter().any(|y| {
        (0..buffer.area.width).any(|x| buffer[(x, y)].fg == RED || buffer[(x, y)].bg == RED)
    })
}

/// An overflowing level of thirty episodes, its grid and red covers for it.
fn overflowing(area: Rect) -> (Rows, Metrics, Covers) {
    let items = episodes(30);
    let grid = metrics_for(area, &items, covers().font_size()).unwrap();
    let covers = red_covers(&items, grid.cover);
    let mut rows = Rows::default();
    rows.fill(items);
    (rows, grid, covers)
}

/// The row under the last full row's labels.
fn under_full_rows(area: Rect, grid: &Metrics) -> u16 {
    inner(area).y + grid.tile_height() * u16::try_from(grid.rows).unwrap()
}

#[test]
fn an_overflowing_grid_shows_the_top_of_its_next_row_but_not_its_labels() {
    let area = Rect::new(0, 0, 94, 40);
    let (rows, grid, covers) = overflowing(area);
    assert_eq!(grid.peek, Peek::Row, "{grid:?}");
    let buffer = draw_rows(&rows, area, grid, &covers);

    let ruled = (0..area.height)
        .filter(|y| (0..area.width).any(|x| buffer[(x, *y)].symbol() == TRACK))
        .count();
    assert_eq!(ruled, grid.rows, "the peek drew a label: {grid:?}");
    let strip = under_full_rows(area, &grid)..inner(area).bottom();
    assert!(red_rows(&buffer, strip), "nothing of the next row shows");
}

#[test]
fn a_peeking_row_never_shows_its_labels_whatever_the_size() {
    // A labelled peek reads as a finished row the cursor could step onto.
    for width in [80, 102, 140] {
        for height in 20..=60 {
            let area = Rect::new(0, 0, width, height);
            for items in [episodes(40), posters(40)] {
                let (buffer, grid) = draw_grid(items, area);
                let ruled = (0..height)
                    .filter(|y| (0..width).any(|x| buffer[(x, *y)].symbol() == TRACK))
                    .count();
                assert_eq!(ruled, grid.rows, "{grid:?} in {area:?}");
            }
        }
    }
}

#[test]
fn a_grid_scrolled_to_its_last_row_draws_nothing_below_it() {
    let area = Rect::new(0, 0, 94, 40);
    let (mut rows, grid, covers) = overflowing(area);
    rows.offset = rows.items.len().div_ceil(grid.columns) - grid.rows;
    let buffer = draw_rows(&rows, area, grid, &covers);

    assert!(red_rows(&buffer, inner(area).y..inner(area).y + 1));
    let strip = under_full_rows(area, &grid)..inner(area).bottom();
    assert!(
        !red_rows(&buffer, strip),
        "a row past the last one was drawn"
    );
}

#[test]
fn a_shelf_hangs_from_the_left_and_fills_to_the_edge() {
    let area = Rect::new(0, 0, 160, 22);
    let items = episodes(30);
    let shelf = shelf_metrics_for(area, &items, covers().font_size()).unwrap();
    assert_eq!(shelf.peek, Peek::Column, "{shelf:?}");
    let covers = red_covers(&items, shelf.cover);
    let mut rows = Rows::default();
    rows.fill(items);
    let buffer = draw_rows(&rows, area, shelf, &covers);

    let rule = rule_row(&buffer);
    let ruled: Vec<u16> = (0..area.width)
        .filter(|x| buffer[(*x, rule)].symbol() == TRACK)
        .collect();
    assert_eq!(
        ruled.first(),
        Some(&inner(area).x),
        "{shelf:?} is not hung left"
    );
    assert_eq!(
        ruled.last(),
        Some(&(inner(area).right() - 1)),
        "{shelf:?} leaves its right edge blank"
    );
}

/// The first row the progress rule under a cover is drawn on.
fn rule_row(buffer: &Buffer) -> u16 {
    let area = buffer.area;
    (0..area.height)
        .find(|y| (0..area.width).any(|x| buffer[(x, *y)].symbol() == TRACK))
        .expect("the rule under a cover is drawn")
}

#[test]
fn covers_in_a_row_are_a_single_column_apart() {
    let series = (0..8)
        .map(|index| item(json!({"Id": index.to_string(), "Name": "Slime", "Type": "Series"})))
        .collect();
    let area = Rect::new(0, 0, 80, 30);
    let (buffer, grid) = draw_grid(series, area);

    let rule = rule_row(&buffer);
    let ruled: Vec<u16> = (0..area.width)
        .filter(|x| buffer[(*x, rule)].symbol() == TRACK)
        .collect();
    let first = *ruled.first().expect("the rule row has a cover on it");
    let stride = grid.cover.width + GAP;
    let expected: Vec<u16> = (0..columns(&grid))
        .flat_map(|column| {
            let start = first + column * stride;
            start..start + grid.cover.width
        })
        .collect();
    assert_eq!(
        ruled, expected,
        "{grid:?} spaces its covers by more than {GAP}"
    );
}

#[test]
fn scrolling_moves_by_the_least_that_brings_the_cursor_back_on_screen() {
    let grid = Metrics {
        columns: 5,
        rows: 3,
        cover: Size::new(16, 12),
        peek: Peek::None,
    };
    assert_eq!(
        scroll_to(0, 7, &grid),
        0,
        "an on-screen row does not scroll"
    );
    assert_eq!(
        scroll_to(0, 15, &grid),
        1,
        "one row past the bottom, not a page"
    );
    assert_eq!(
        scroll_to(4, 12, &grid),
        2,
        "moving up lands on the row itself"
    );
}

#[test]
fn a_tall_area_spends_its_height_on_bigger_tiles_rather_than_more_rows() {
    let short = metrics(
        Rect::new(0, 0, 158, 20),
        2.0 / 3.0,
        FONT_SIZE,
        full(TARGET_ROWS),
    );
    let tall = metrics(
        Rect::new(0, 0, 158, 54),
        2.0 / 3.0,
        FONT_SIZE,
        full(TARGET_ROWS),
    );

    assert_eq!(tall.rows, usize::from(TARGET_ROWS), "{tall:?}");
    assert!(
        tall.cover.width > short.cover.width,
        "{tall:?} vs {short:?}"
    );
    assert!(tall.columns < short.columns, "{tall:?} vs {short:?}");
}

#[test]
fn a_short_area_keeps_its_tiles_rather_than_shrinking_them_for_a_second_row() {
    // Two rows are out of reach at eighteen rows high, and capping the cover
    // to chase them would only make the one row that does fit smaller.
    let aspect = 2.0 / 3.0;
    let grid = metrics(
        Rect::new(0, 0, 88, 18),
        aspect,
        FONT_SIZE,
        full(TARGET_ROWS),
    );

    assert_eq!(grid.rows, 1, "{grid:?}");
    assert_eq!(
        grid.cover.height,
        cover::rows_for(grid.cover.width, aspect, FONT_SIZE),
        "{grid:?} is capped below its own aspect"
    );
}

#[test]
fn a_level_too_short_to_fill_the_grid_reserves_no_row_for_what_it_has_not_got() {
    // Three libraries on a wide screen: the tiles spread over their own count
    // rather than a quarter each, and no height is held back for a second row.
    let area = Rect::new(0, 0, 158, 39);
    let shape = Shape {
        target_rows: TARGET_ROWS,
        item_count: 3,
        peeks: Peek::Row,
    };
    let short = metrics(area, 16.0 / 9.0, FONT_SIZE, shape);
    let packed = metrics(area, 16.0 / 9.0, FONT_SIZE, full(TARGET_ROWS));

    assert_eq!(short.rows, 1, "{short:?}");
    assert_eq!(short.columns, 3, "{short:?}");
    assert!(
        short.cover.width > packed.cover.width,
        "{short:?} vs {packed:?}"
    );
}

#[test]
fn tiles_hang_from_the_top_rather_than_floating_in_the_middle_of_the_body() {
    // Centring a block against rows the level never draws is what leaves half
    // a tile of blank above the only row there is.
    let libraries = (0..3)
        .map(|index| {
            item(json!({"Id": index.to_string(), "Name": "Lib", "Type": "CollectionFolder"}))
        })
        .collect();
    let area = Rect::new(0, 0, 60, 30);
    let (buffer, grid) = draw_grid(libraries, area);
    assert_eq!(rule_row(&buffer), inner(area).y + grid.cover.height);
}

#[test]
fn a_shelf_led_by_a_movie_poster_still_lays_out_stills() {
    // Guards the poster-shaped shelf that hung every still above a gap.
    let movie = item(json!({ "Id": "m1", "Name": "m1", "Type": "Movie" }));
    let episode = item(json!({ "Id": "e1", "Name": "e1", "Type": "Episode" }));
    let shelf = shelf_metrics_for(Rect::new(0, 0, 160, 22), &[movie, episode], FONT_SIZE).unwrap();
    let (width, height) = (
        shelf.cover.width * FONT_SIZE.width,
        shelf.cover.height * FONT_SIZE.height,
    );
    assert!(width > height, "{shelf:?}");
}

#[test]
fn search_results_led_by_an_episode_still_lay_out_posters() {
    let episode = item(json!({ "Id": "e1", "Name": "e1", "Type": "Episode" }));
    let movie = item(json!({ "Id": "m1", "Name": "m1", "Type": "Movie" }));
    let grid = search_metrics_for(Rect::new(0, 0, 160, 40), &[episode, movie], FONT_SIZE).unwrap();
    let (width, height) = (
        grid.cover.width * FONT_SIZE.width,
        grid.cover.height * FONT_SIZE.height,
    );
    assert!(width < height, "{grid:?}");
}

#[test]
fn a_wide_area_keeps_a_row_of_stills_rather_than_a_couple_of_huge_ones() {
    let grid = metrics(
        Rect::new(0, 0, 238, 54),
        16.0 / 9.0,
        FONT_SIZE,
        full(TARGET_ROWS),
    );
    assert!(grid.columns >= usize::from(MIN_COLUMNS), "{grid:?}");
}

#[test]
fn every_tile_a_grid_reports_fits_however_short_the_area_is() {
    // `render` skips a tile taller than its area, so a cover sized past the
    // height leaves a grid on a small terminal blank with a live cursor.
    for target_rows in [SHELF_ROWS, TARGET_ROWS] {
        for width in [80, 88, 94, 100, 140] {
            for height in 8..=70 {
                for aspect in [2.0 / 3.0, 16.0 / 9.0] {
                    let area = Rect::new(0, 0, width, height);
                    let grid = metrics(area, aspect, FONT_SIZE, full(target_rows));
                    let rows = u16::try_from(grid.rows).unwrap();
                    assert!(
                        grid.tile_height() * rows <= height,
                        "{grid:?} overruns {area:?}"
                    );
                    assert!(
                        (grid.cover.width + GAP) * columns(&grid) - GAP <= width,
                        "{grid:?} overruns {area:?}"
                    );
                    assert!(grid.columns > 1, "{grid:?} in {area:?}");
                    let unpeeked = layout(area, aspect, FONT_SIZE, full(target_rows));
                    let floor = minimum_cover_width(aspect);
                    assert!(
                        unpeeked.cover.width < floor || grid.cover.width >= floor,
                        "{grid:?} shrank under the width floor in {area:?}"
                    );
                    // Shorter, the strip would cost over a third of a cover.
                    if grid.peek == Peek::Row && height >= 20 {
                        assert!(
                            height - grid.tile_height() * rows >= PEEK,
                            "{grid:?} leaves no strip for the next row in {area:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_grid_too_short_for_the_floor_spends_the_width_on_more_tiles() {
    let area = Rect::new(0, 0, 88, 10);
    for target_rows in [SHELF_ROWS, TARGET_ROWS] {
        let grid = metrics(area, 2.0 / 3.0, FONT_SIZE, full(target_rows));
        assert!(
            grid.cover.width < minimum_cover_width(2.0 / 3.0),
            "{grid:?}"
        );
        let used = grid.cover.width * columns(&grid) + GAP * (columns(&grid) - 1);
        assert!(
            area.width - used < grid.cover.width + GAP,
            "{grid:?} leaves room for another tile"
        );
    }
}

#[test]
fn a_grid_peeks_exactly_when_the_level_has_rows_past_the_page() {
    let area = Rect::new(0, 0, 94, 40);
    for aspect in [2.0 / 3.0, 16.0 / 9.0] {
        for item_count in 1..=60 {
            let shape = Shape {
                target_rows: TARGET_ROWS,
                item_count,
                peeks: Peek::Row,
            };
            let grid = metrics(area, aspect, FONT_SIZE, shape);
            let overflows = item_count.div_ceil(grid.columns) > grid.rows;
            assert_eq!(
                grid.peek == Peek::Row,
                overflows,
                "{item_count} items: {grid:?}"
            );
        }
    }
}

#[test]
fn a_shelf_past_a_screenful_cuts_the_next_tile_at_the_edge() {
    let episodes: Vec<Item> = (0..30)
        .map(|index| item(json!({"Id": index.to_string(), "Name": "e", "Type": "Episode"})))
        .collect();
    let area = Rect::new(0, 0, 160, 22);
    let shelf = shelf_metrics_for(area, &episodes, FONT_SIZE).unwrap();
    let used = (shelf.cover.width + GAP) * columns(&shelf);
    assert_eq!(
        shelf.peek == Peek::Column,
        inner(area).width.saturating_sub(used) >= MIN_PEEK_WIDTH,
        "{shelf:?}"
    );
    let one = shelf_metrics_for(area, &episodes[..1], FONT_SIZE).unwrap();
    assert_eq!(
        one.peek,
        Peek::None,
        "nothing past the screenful to peek at"
    );
}

#[test]
fn a_caption_carries_what_is_left_and_how_it_rates_and_nothing_it_cannot_fit() {
    let part_watched = item(json!({
        "Id": "s1", "Name": "Slime", "Type": "Series", "ProductionYear": 2018,
        "CommunityRating": 8.0, "RunTimeTicks": 14400000000i64, "OfficialRating": "TV-14",
        "UserData": {"PlayedPercentage": 55.3, "UnplayedItemCount": 46, "Played": false}
    }));
    assert_eq!(caption_meta(&part_watched), "46 left · ★ 8.0");

    let finished = item(json!({
        "Id": "s2", "Name": "Alya", "Type": "Series", "ProductionYear": 2024,
        "CommunityRating": 7.5, "OfficialRating": "TV-14",
        "UserData": {"UnplayedItemCount": 0, "Played": true}
    }));
    assert_eq!(caption_meta(&finished), "★ 7.5");

    let episode = item(json!({
        "Id": "e1", "Name": "Falmuth", "Type": "Episode", "IndexNumber": 4,
        "CommunityRating": 7.9, "RunTimeTicks": 14220350000i64
    }));
    assert_eq!(caption_meta(&episode), "★ 7.9");

    let unrated = item(json!({"Id": "u1", "Name": "Home Video", "Type": "Video"}));
    assert_eq!(caption_meta(&unrated), "");
}

#[test]
fn a_part_watched_series_fills_its_rule_rather_than_leaving_it_empty() {
    let series = item(json!({
        "Id": "s1", "Name": "Slime", "Type": "Series",
        "RunTimeTicks": 14400000000i64,
        "UserData": {"PlayedPercentage": 55.3, "PlaybackPositionTicks": 0, "Played": false}
    }));
    let filled = |line: Line<'static>| line.spans[0].content.chars().count();
    assert_eq!(filled(watched_rule(&series, 20)), 11);

    let untouched = item(json!({"Id": "s2", "Name": "Bebop", "Type": "Series"}));
    assert_eq!(filled(watched_rule(&untouched, 20)), 0);
}
