//! The runtime driving a real mpv through its own autoplay. Headless and
//! `--no-config`, as in `mpv/integration_test.rs`.

use crate::media::streams::StreamMaps;
use crate::media::track::TrackId;
use crate::media::{PreparedPlay, TrackKind};
use crate::mpv::{MpvEvent, MpvSession};
use crate::runtime::state::Runtime;
use jellysink_core::config::{Config, Credentials, Paths};
use jellysink_core::control::Origin;
use jellysink_core::jellyfin::auth::Api;
use jellysink_core::status::PlayerStatus;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::time::timeout;

/// Generous so a loaded CI box does not fail the suite.
const SETTLE: Duration = Duration::from_secs(10);

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    assert!(
        path.exists(),
        "missing fixture {}; run tests/fixtures/make-fixtures.sh",
        path.display()
    );
    path.to_string_lossy().into_owned()
}

fn offline_runtime(paths: Paths) -> Runtime {
    jellysink_core::install_crypto_provider();
    let creds = Credentials {
        server: "http://jelly.example".into(),
        username: "admin".into(),
        user_id: "u1".into(),
        access_token: "secret-token".into(),
        device_id: "d1".into(),
    };
    let (status_tx, _) = watch::channel(PlayerStatus::idle(
        creds.server.clone(),
        creds.username.clone(),
    ));
    let (event_tx, _) = broadcast::channel(16);
    let (report_tx, _) = mpsc::unbounded_channel();
    Runtime::new(
        Api::from_credentials(&creds).unwrap(),
        Config::default(),
        paths,
        report_tx,
        creds.username,
        status_tx,
        event_tx,
    )
}

fn subtitle(index: i64, language: &str) -> TrackId {
    TrackId {
        index,
        language: Some(language.into()),
        codec: Some("subrip".into()),
        ..TrackId::default()
    }
}

/// A fixture as an episode whose server lists its two subtitles (sids 1 and 2)
/// as streams 3 and 4, in the languages given.
fn episode(
    item_id: &str,
    file: &str,
    languages: [&str; 2],
    subtitle_stream_index: i64,
) -> PreparedPlay {
    PreparedPlay {
        item_id: item_id.into(),
        url: fixture(file),
        media_source_id: item_id.into(),
        play_session_id: "play-session".into(),
        live_stream_id: None,
        maps: StreamMaps {
            audio_track_id_by_stream_index: HashMap::from([(1, 1), (2, 2)]),
            subtitle_track_id_by_stream_index: HashMap::from([(3, 1), (4, 2)]),
            subtitles: vec![subtitle(3, languages[0]), subtitle(4, languages[1])],
            ..StreamMaps::default()
        },
        audio_stream_index: Some(1),
        subtitle_stream_index: Some(subtitle_stream_index),
        uses_auth_header: false,
        run_time_ticks: None,
        title: item_id.into(),
    }
}

/// Feeds mpv's events to the runtime, the way `run_session` does, through the
/// next `file-loaded`.
async fn run_until_file_loaded(rt: &mut Runtime) {
    loop {
        let mpv = rt.mpv.as_mut().expect("mpv is running");
        let event = timeout(SETTLE, mpv.next_event())
            .await
            .unwrap_or_else(|_| panic!("no file-loaded within {SETTLE:?}"));
        assert!(!matches!(event, MpvEvent::Exited), "mpv exited");
        let loaded = matches!(event, MpvEvent::FileLoaded);
        rt.on_mpv_event(event).await;
        if loaded {
            return;
        }
    }
}

/// Regression: mpv picked the next episode's default subtitle before
/// `file-loaded`, and the runtime adopted it against the previous episode.
#[tokio::test]
async fn an_autoplayed_episode_is_not_read_against_the_previous_ones_streams() {
    let dir = TempDir::new().unwrap();
    let paths = Paths::from_override(Some(dir.path().to_path_buf())).unwrap();
    let args: Vec<String> = ["--no-config", "--vo=null", "--ao=null", "--really-quiet"]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
    let mut mpv = MpvSession::spawn("mpv", &args, paths.mpv_socket())
        .await
        .expect("spawning mpv (is it installed?)");
    mpv.set_keep_open().await.unwrap();
    mpv.observe_track(TrackKind::Subtitle).await.unwrap();
    // Left over from an earlier episode. Applying "a"'s default over it makes mpv
    // auto-select in "b" rather than keep sid 1.
    mpv.set_track_id(TrackKind::Subtitle, Some(2))
        .await
        .unwrap();
    mpv.loadfile(&fixture("sample.mkv"), Some("a"))
        .await
        .unwrap();
    mpv.loadlist(&[("b", fixture("reordered.mkv"))], None)
        .await
        .unwrap();

    let mut rt = offline_runtime(paths);
    rt.mpv = Some(mpv);
    rt.window.replace(vec!["a".into(), "b".into()], 0);
    rt.window.note_appended(1);
    // English is the default in both, but sid 1 in "a" and sid 2 in "b", where
    // "a" has Czech.
    rt.current = Some(episode("a", "sample.mkv", ["eng", "ces"], 3));
    rt.prepared
        .insert("b".into(), episode("b", "reordered.mkv", ["ces", "eng"], 4));
    // As `start_current` does for the play that spawned mpv.
    rt.begin_load(Some("a".into()), Origin::Daemon);

    run_until_file_loaded(&mut rt).await;
    rt.mpv.as_mut().unwrap().seek_absolute(2.9).await.unwrap();
    run_until_file_loaded(&mut rt).await;

    let current = rt.current.as_ref().unwrap();
    assert_eq!(current.item_id, "b");
    assert_eq!(current.subtitle_stream_index, Some(4), "b's English");
    assert_eq!(rt.subtitle.remembered, None, "nobody picked a track");
}
