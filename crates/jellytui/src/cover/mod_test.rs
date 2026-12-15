use super::*;
use crate::test_support::{covers, protocol};

fn item(id: &str, image_tag: Option<&str>) -> Item {
    let mut value = serde_json::json!({ "Id": id, "Name": id, "Type": "Series" });
    if let Some(image_tag) = image_tag {
        value["ImageTags"] = serde_json::json!({ "Primary": image_tag });
    }
    crate::test_support::item(value)
}

fn key(id: &str) -> CoverKey {
    covers()
        .key(&item(id, Some("tag")), Size::new(2, 2))
        .unwrap()
}

fn window(columns_rows: Size, pixels: Size) -> WindowSize {
    WindowSize {
        columns_rows,
        pixels,
    }
}

#[test]
fn an_item_with_no_artwork_is_never_asked_for() {
    // Without a tag the request is a guaranteed 404, once per cursor move.
    let covers = covers();
    assert!(covers.key(&item("s1", None), Size::new(4, 4)).is_none());
    assert!(
        covers
            .key(&item("s1", Some("tag")), Size::new(4, 4))
            .is_some()
    );
}

#[test]
fn a_landscape_box_draws_a_posters_thumb_then_its_backdrop_then_the_poster() {
    let covers = covers();
    let (landscape, portrait) = (Size::new(16, 4), Size::new(4, 8));
    let mut movie = serde_json::json!({
        "Id": "m1", "Name": "m1", "Type": "Movie",
        "ImageTags": { "Primary": "poster", "Thumb": "thumb" },
        "BackdropImageTags": ["backdrop"],
    });
    let chosen = |raw: &serde_json::Value, size| {
        let key = covers
            .key(&crate::test_support::item(raw.clone()), size)
            .unwrap();
        (key.image_type, key.image_tag)
    };
    assert_eq!(
        chosen(&movie, landscape),
        (ImageType::Thumb, "thumb".into())
    );
    assert_eq!(
        chosen(&movie, portrait),
        (ImageType::Primary, "poster".into())
    );
    movie["ImageTags"]["Thumb"] = serde_json::Value::Null;
    assert_eq!(
        chosen(&movie, landscape),
        (ImageType::Backdrop, "backdrop".into())
    );
    movie["BackdropImageTags"] = serde_json::json!([]);
    assert_eq!(
        chosen(&movie, landscape),
        (ImageType::Primary, "poster".into())
    );

    let episode = serde_json::json!({
        "Id": "e1", "Name": "e1", "Type": "Episode",
        "ImageTags": { "Primary": "still", "Thumb": "series-thumb" },
    });
    assert_eq!(
        chosen(&episode, landscape),
        (ImageType::Primary, "still".into())
    );
}

#[test]
fn a_portrait_box_draws_an_episodes_series_poster_else_its_still() {
    // An episode without a still of its own has no Primary tag at all.
    let covers = covers();
    let mut episode = serde_json::json!({
        "Id": "e1", "Name": "e1", "Type": "Episode", "SeriesId": "s1",
        "ImageTags": { "Primary": "still" }, "SeriesPrimaryImageTag": "poster",
    });
    let chosen = |raw: &serde_json::Value| {
        let key = covers
            .key(&crate::test_support::item(raw.clone()), Size::new(4, 8))
            .unwrap();
        (key.item_id, key.image_tag)
    };
    assert_eq!(chosen(&episode), ("s1".into(), "poster".into()));
    episode["ImageTags"] = serde_json::json!({});
    assert_eq!(chosen(&episode), ("s1".into(), "poster".into()));
    episode["ImageTags"] = serde_json::json!({ "Primary": "still" });
    episode["SeriesPrimaryImageTag"] = serde_json::Value::Null;
    assert_eq!(chosen(&episode), ("e1".into(), "still".into()));
}

#[test]
fn a_resized_terminal_asks_for_a_new_encoding_instead_of_stretching_the_old() {
    let mut covers = covers();
    let small = covers
        .key(&item("s1", Some("tag")), Size::new(10, 8))
        .unwrap();
    let large = covers
        .key(&item("s1", Some("tag")), Size::new(20, 16))
        .unwrap();
    assert_ne!(small, large);

    covers.store(small.clone(), Some(protocol()));
    assert!(covers.protocol(&small).is_some());
    assert!(covers.protocol(&large).is_none());
}

#[test]
fn a_cover_is_claimed_once_while_in_flight_and_once_it_has_landed() {
    let mut covers = covers();
    let key = key("s1");
    assert!(covers.claim(&key));
    assert!(!covers.claim(&key), "a second claim is a second request");
    covers.store(key.clone(), Some(protocol()));
    assert!(!covers.claim(&key));
}

#[test]
fn an_image_the_server_does_not_have_is_not_asked_for_again() {
    let mut covers = covers();
    let key = key("s1");
    assert!(covers.claim(&key));
    covers.store(key.clone(), None);
    assert!(!covers.claim(&key));
    assert!(covers.protocol(&key).is_none());
}

#[test]
fn a_failed_request_is_not_asked_for_again() {
    // A blank tile is what starts a request, so retrying one would be a
    // request per throttle window for as long as the row is on screen.
    let mut covers = covers();
    let key = key("s1");
    assert!(covers.claim(&key));
    covers.give_up(&key);
    assert!(!covers.claim(&key));
}

#[test]
fn the_cache_drops_its_oldest_covers_rather_than_growing_with_the_library() {
    let mut covers = covers();
    for index in 0..CACHE_CAPACITY + 8 {
        covers.store(key(&format!("s{index}")), Some(protocol()));
    }
    assert!(covers.protocol(&key("s0")).is_none());
    assert!(
        covers
            .protocol(&key(&format!("s{}", CACHE_CAPACITY + 7)))
            .is_some()
    );
}

#[test]
fn a_terminal_that_reports_no_pixel_size_is_left_alone() {
    // tmux and a plain xterm leave the fields at zero, and halfblocks are what
    // they draw with anyway.
    assert_eq!(cell_size(window(Size::new(80, 24), Size::new(0, 0))), None);
    assert_eq!(
        cell_size(window(Size::new(0, 0), Size::new(800, 480))),
        None
    );
    assert_eq!(
        cell_size(window(Size::new(80, 24), Size::new(800, 480))),
        Some(Size::new(10, 20))
    );
}

#[test]
fn a_display_of_another_scale_encodes_against_it_and_drops_the_old_grid() {
    // The columns and rows do not have to move: the same cell box on a 1.5x
    // display is half again as many pixels, so the cached encoding is wrong.
    let mut covers = covers();
    let box_ = Size::new(10, 8);
    let before = covers.key(&item("s1", Some("tag")), box_).unwrap();
    covers.store(before.clone(), Some(protocol()));

    covers.set_cell_size(Some(Size::new(15, 30)));
    assert_eq!(covers.font_size().width, 15);
    let after = covers.key(&item("s1", Some("tag")), box_).unwrap();
    assert_ne!(before, after);
    assert!(covers.protocol(&after).is_none());
    assert!(
        covers.protocol(&before).is_none(),
        "the old grid is dropped"
    );
}

#[test]
fn the_terminals_padding_is_not_mistaken_for_a_display_scale() {
    // The window is a few pixels wider than the cells it holds, so re-encoding
    // on that would cost a round trip each time it moved by a pixel.
    let mut covers = covers();
    let key = covers
        .key(&item("s1", Some("tag")), Size::new(10, 8))
        .unwrap();
    covers.store(key.clone(), Some(protocol()));

    covers.set_cell_size(cell_size(window(Size::new(80, 24), Size::new(816, 488))));
    assert_eq!(covers.font_size().width, 10);
    assert!(covers.protocol(&key).is_some());
}

#[test]
fn a_librarys_box_is_a_banner_rather_than_the_poster_its_kind_suggests() {
    // A box sized for the 2:3 poster a CollectionFolder would otherwise get
    // leaves the text stranded half a screen below the picture.
    let library = crate::test_support::item(serde_json::json!({
        "Id": "l1", "Name": "Movies", "Type": "CollectionFolder",
        "PrimaryImageAspectRatio": 1.777_777_777_777_777_7
    }));
    assert!((primary_aspect(&library) - 16.0 / 9.0).abs() < 0.001);

    // A library with no artwork comes back without the ratio.
    let bare = crate::test_support::item(serde_json::json!({
        "Id": "l2", "Name": "Shows", "Type": "CollectionFolder"
    }));
    assert!((primary_aspect(&bare) - 16.0 / 9.0).abs() < 0.001);

    // `/Items` leaves it out, so the kind still has to answer for these.
    assert!((primary_aspect(&item("s1", None)) - 2.0 / 3.0).abs() < 0.001);
    let episode = crate::test_support::item(serde_json::json!({
        "Id": "e1", "Type": "Episode", "PrimaryImageAspectRatio": null
    }));
    assert!((primary_aspect(&episode) - 16.0 / 9.0).abs() < 0.001);
}

/// A 2x2 lossless WebP, the container the server answers `format=Webp` with.
const TINY_WEBP: &[u8] = &[
    0x52, 0x49, 0x46, 0x46, 0x1e, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x4c,
    0x11, 0x00, 0x00, 0x00, 0x2f, 0x01, 0x40, 0x00, 0x00, 0x07, 0x50, 0x9e, 0x22, 0x17, 0xa5, 0xff,
    0x81, 0x88, 0xe8, 0x7f, 0x00, 0x00,
];

/// Which decoders `image` compiles in is a Cargo feature, so a tidied manifest
/// turns every cover blank at runtime with nothing in the build to say so.
#[test]
fn the_decoders_the_server_can_answer_with_are_compiled_in() {
    image::load_from_memory(TINY_WEBP).expect("webp");

    let mut jpeg = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 2)
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .expect("encoding a jpeg to decode");
    image::load_from_memory(jpeg.get_ref()).expect("jpeg");
}

/// `covers` holding a solid red cover for `item` at `size`, encoded by `picker`.
fn red_cover(mut covers: Covers, picker: &Picker, item: &Item, size: Size) -> Covers {
    let red = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        400,
        400,
        image::Rgb([255, 0, 0]),
    ));
    let protocol = picker.new_protocol(red, size, Resize::Fit(None)).unwrap();
    covers.store(covers.key(item, size).unwrap(), Some(protocol));
    covers
}

fn drawn_clipped(covers: &Covers, item: &Item) -> ratatui::buffer::Buffer {
    crate::test_support::render_buffer(10, 8, |frame| {
        covers.draw_clipped(frame, item, Rect::new(0, 0, 8, 6), Rect::new(0, 0, 8, 2));
    })
}

fn untouched_below(buffer: &ratatui::buffer::Buffer, row: u16) -> bool {
    (row..buffer.area.height)
        .all(|y| (0..buffer.area.width).all(|x| buffer[(x, y)] == ratatui::buffer::Cell::default()))
}

#[test]
fn a_clipped_cover_draws_its_top_rows_and_nothing_below() {
    let picker = Picker::halfblocks();
    let series = item("s1", Some("tag"));
    let covers = red_cover(covers(), &picker, &series, Size::new(8, 6));
    let buffer = drawn_clipped(&covers, &series);

    let red = ratatui::style::Color::Rgb(255, 0, 0);
    for y in 0..2 {
        assert!(
            (0..8).any(|x| buffer[(x, y)].fg == red || buffer[(x, y)].bg == red),
            "row {y} of the visible strip shows no cover"
        );
    }
    assert!(
        untouched_below(&buffer, 2),
        "the cover spilled past its strip"
    );
}

#[test]
fn a_protocol_that_cannot_clip_fills_the_strip_with_a_placeholder() {
    let mut picker = Picker::halfblocks();
    picker.set_protocol_type(ratatui_image::picker::ProtocolType::Sixel);
    let series = item("s1", Some("tag"));
    let covers = Covers::new(picker.clone(), CoverDisk::disabled());
    let covers = red_cover(covers, &picker, &series, Size::new(8, 6));
    let buffer = drawn_clipped(&covers, &series);

    for y in 0..2 {
        for x in 0..8 {
            assert_eq!(buffer[(x, y)].bg, crate::view::DIM, "({x}, {y})");
        }
    }
    assert!(
        untouched_below(&buffer, 2),
        "the placeholder spilled past its strip"
    );
}
