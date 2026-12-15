//! The long-lived player state, and the command dispatch over it.

use super::loading::Load;
use super::queue::Fill;
use super::window::{EndFileAction, PlaylistWindow, end_file_action, ignore_stop_for_playlist};
use crate::media::{PlayRequest, PreparedPlay, TrackKind, TrackPreference};
use crate::mpv::{EndFileReason, MpvEvent, MpvSession, SelectedTrack};
use crate::report::Report;
use color_eyre::eyre::eyre;
use jellysink_core::cast::CastEvent;
use jellysink_core::config::{Config, Paths};
use jellysink_core::control::{Event, Origin};
use jellysink_core::jellyfin::auth::Api;
use std::collections::HashMap;
use tokio::sync::broadcast;

/// Audio and subtitles go through the same [`TrackKind`]-parameterised code,
/// so they are two values of one type rather than four separate fields.
#[derive(Debug, Default)]
pub(super) struct TrackState {
    /// mpv's selection as of the last time it was *ours*. A property change
    /// reporting anything else is the user picking a track in the mpv window.
    pub(super) settled: SelectedTrack,
    /// The track the user last picked by hand, re-applied to the next episode
    /// by identity rather than by index. In memory only, and never cleared.
    pub(super) remembered: Option<TrackPreference>,
}

/// Where PlayNext / PlayLast put their items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Enqueue {
    Next,
    Last,
}

pub(super) struct Runtime {
    pub(super) api: Api,
    pub(super) config: Config,
    pub(super) paths: Paths,
    pub(super) window: PlaylistWindow,
    pub(super) mpv: Option<MpvSession>,
    pub(super) current: Option<PreparedPlay>,
    pub(super) volume: i64,
    pub(super) muted: bool,
    pub(super) paused: bool,
    pub(super) last_ticks: i64,
    /// Jellyfin subtitle stream index → mpv subtitle track id for `sub-add`ed files.
    pub(super) external_subtitle_track_ids: HashMap<i64, i64>,
    /// `aid`; see [`TrackState`].
    pub(super) audio: TrackState,
    /// `sid`; see [`TrackState`].
    pub(super) subtitle: TrackState,
    pub(super) report_tx: tokio::sync::mpsc::UnboundedSender<Report>,
    /// Gates mpv's `end-file` and track changes while we are the ones replacing
    /// the file.
    pub(super) loading: Option<Load>,
    /// Between mpv's `start-file` and `file-loaded`, including mpv's own
    /// autoplay: `current` still describes the previous file.
    pub(super) between_files: bool,
    /// `run_session` is between its connect and its end.
    pub(super) server_connected: bool,
    /// When true, playlist stubs leave the token off their URLs — mpv persists
    /// playlist entries to its watch_later files.
    pub(super) mpv_auth_header_set: bool,
    pub(super) pending_start_ticks: Option<i64>,

    pub(super) prepared: HashMap<String, PreparedPlay>,
    /// Item id → display title, for the playlist fill; `PlaybackInfo` is
    /// fetched only once an item actually starts.
    pub(super) titles: HashMap<String, String>,

    /// The logged-in username, for `jellysink status`.
    pub(super) username: String,
    /// Published on every state change; read by control clients without ever
    /// reaching into a running `Runtime` directly.
    pub(super) status_tx: tokio::sync::watch::Sender<jellysink_core::status::PlayerStatus>,
    pub(super) event_tx: broadcast::Sender<Event>,
}

impl Runtime {
    pub(super) fn new(
        api: Api,
        config: Config,
        paths: Paths,
        report_tx: tokio::sync::mpsc::UnboundedSender<Report>,
        username: String,
        status_tx: tokio::sync::watch::Sender<jellysink_core::status::PlayerStatus>,
        event_tx: broadcast::Sender<Event>,
    ) -> Self {
        Self {
            api,
            config,
            paths,
            window: PlaylistWindow::default(),
            mpv: None,
            current: None,
            volume: 100,
            muted: false,
            paused: false,
            last_ticks: 0,
            external_subtitle_track_ids: HashMap::new(),
            audio: TrackState::default(),
            subtitle: TrackState::default(),
            report_tx,
            loading: None,
            between_files: false,
            server_connected: false,
            mpv_auth_header_set: false,
            pending_start_ticks: None,
            prepared: HashMap::new(),
            titles: HashMap::new(),
            username,
            status_tx,
            event_tx,
        }
    }

    pub(super) async fn handle(&mut self, ev: CastEvent, origin: Origin) -> color_eyre::Result<()> {
        match ev {
            CastEvent::PlayNow {
                item_ids,
                start_index,
                start_ticks,
                audio_stream_index,
                subtitle_stream_index,
                media_source_id,
            } => {
                tracing::info!(
                    n = item_ids.len(),
                    start_index,
                    audio_stream_index,
                    subtitle_stream_index,
                    ids = %item_ids.join(","),
                    "play now"
                );
                self.window.replace(item_ids, start_index);
                self.log_queue("play-now");
                self.start_current(
                    &PlayRequest {
                        start_ticks,
                        audio_stream_index,
                        subtitle_stream_index,
                        media_source_id,
                    },
                    origin,
                )
                .await?;
            }
            CastEvent::PlayNext { item_ids } => {
                self.enqueue(item_ids, Enqueue::Next, origin).await?
            }
            CastEvent::PlayLast { item_ids } => {
                self.enqueue(item_ids, Enqueue::Last, origin).await?
            }
            CastEvent::PlayPause => self.toggle_pause().await?,
            CastEvent::Pause => self.apply_pause(true).await?,
            CastEvent::Unpause => self.apply_pause(false).await?,
            CastEvent::Stop => {
                self.cancel_load(origin);
                self.stop_playback(true).await;
            }
            CastEvent::Seek { ticks } => self.seek_to(ticks).await?,
            CastEvent::Next => self.play_next_or_stop(false, origin).await,
            CastEvent::Previous => self.play_previous(origin).await?,
            CastEvent::SetVolume { volume } => self.apply_volume(volume).await?,
            CastEvent::VolumeUp => self.bump_volume(5).await?,
            CastEvent::VolumeDown => self.bump_volume(-5).await?,
            CastEvent::Mute => self.apply_mute(true).await?,
            CastEvent::Unmute => self.apply_mute(false).await?,
            CastEvent::ToggleMute => self.apply_mute(!self.muted).await?,
            CastEvent::SetAudio { stream_index } => {
                self.set_track(TrackKind::Audio, stream_index).await?
            }
            CastEvent::SetSubtitle { stream_index } => {
                self.set_track(TrackKind::Subtitle, stream_index).await?
            }
            CastEvent::ToggleFullscreen => {
                tracing::info!("toggle fullscreen");
                if let Some(mpv) = self.mpv.as_mut() {
                    mpv.toggle_fullscreen().await?;
                }
            }
        }
        Ok(())
    }

    /// PlayNext / PlayLast. With nothing playing these are just PlayNow.
    async fn enqueue(
        &mut self,
        item_ids: Vec<String>,
        where_: Enqueue,
        origin: Origin,
    ) -> color_eyre::Result<()> {
        tracing::info!(n = item_ids.len(), ?where_, ids = %item_ids.join(","), "enqueue");
        if self.mpv.is_none() {
            self.window.replace(item_ids, 0);
            return self.start_current(&PlayRequest::default(), origin).await;
        }
        match where_ {
            Enqueue::Next => {
                let mpv_pos = self.window.insert_next(item_ids.clone());
                self.log_queue("play-next-insert");
                // Unlike the prepend, no `loadfile ... replace` follows to wipe it.
                self.load_stub_rows(item_ids, Fill::InsertAt(mpv_pos)).await;
            }
            Enqueue::Last => {
                self.window.append(item_ids);
                self.log_queue("play-last-append");
                self.fill_forward_into_mpv().await;
            }
        }
        Ok(())
    }

    async fn seek_to(&mut self, ticks: i64) -> color_eyre::Result<()> {
        tracing::info!(
            position_s = jellysink_core::ticks::ticks_to_seconds(ticks),
            "seek"
        );
        if let Some(mpv) = self.mpv.as_mut() {
            mpv.seek_absolute(jellysink_core::ticks::ticks_to_seconds(ticks))
                .await?;
            // The next progress tick may sample mid-seek; report the target now.
            self.last_ticks = ticks;
            self.send_progress();
        }
        Ok(())
    }

    async fn play_previous(&mut self, origin: Origin) -> color_eyre::Result<()> {
        // Propagated rather than defaulted to 0, which would restart the
        // current item instead of stepping back.
        let playlist_pos = self.playlist_state().await?.map_or(0, |(pos, _)| pos);
        if self.mpv.is_none() || playlist_pos == 0 {
            self.window.previous();
            return self.start_current(&PlayRequest::default(), origin).await;
        }
        tracing::info!(playlist_pos, "playlist-prev");
        // No item id: the window adopts the item only once mpv has loaded it.
        self.begin_load(None, origin);
        let Some(mpv) = self.mpv.as_mut() else {
            return Ok(());
        };
        if let Err(e) = mpv.playlist_prev().await {
            tracing::error!("playlist-prev failed: {e:#}");
            // A load left up makes end_file_action ignore every later end-file.
            self.fail_load(&e);
        }
        Ok(())
    }

    async fn set_track(&mut self, kind: TrackKind, stream_index: i64) -> color_eyre::Result<()> {
        tracing::info!(kind = kind.as_str(), stream_index, "set stream");
        self.remember_track(kind, stream_index);
        self.apply_track(kind, stream_index).await?;
        self.send_progress();
        Ok(())
    }

    pub(super) async fn on_mpv_event(&mut self, ev: MpvEvent) {
        match ev {
            MpvEvent::StartFile => self.between_files = true,
            MpvEvent::FileLoaded => self.on_file_loaded().await,
            MpvEvent::TrackChanged(kind) => self.adopt_mpv_track(kind).await,
            MpvEvent::EndFile { reason } => self.on_end_file(reason).await,
            MpvEvent::Exited => self.stop_playback(true).await,
        }
    }

    /// Adopts whatever mpv actually loaded, since the user may have jumped in
    /// the playlist selector rather than us asking for this file.
    async fn on_file_loaded(&mut self) {
        self.between_files = false;
        if let Err(e) = self.adopt_playlist_pos().await {
            tracing::warn!("adopt playlist: {e:#}");
        }
        if let Err(e) = self.configure_streams().await {
            tracing::warn!("configure streams: {e:#}");
        }
        if let Some(ticks) = self.pending_start_ticks.take() {
            let seconds = jellysink_core::ticks::ticks_to_seconds(ticks);
            tracing::info!(position_s = seconds, "resuming");
            if let Some(mpv) = self.mpv.as_mut()
                && let Err(e) = mpv.seek_absolute(seconds).await
            {
                tracing::warn!("resume seek: {e:#}");
            }
        }
        self.finish_load();
    }

    async fn on_end_file(&mut self, reason: EndFileReason) {
        tracing::info!(
            reason = %reason,
            loading = self.loading.is_some(),
            has_next = self.window.has_next(),
            index = self.window.index(),
            queue = self.window.len(),
            origin = self.window.origin(),
            expected_pos = self.window.expected_pos(),
            "mpv end-file"
        );
        match end_file_action(self.loading.is_some(), reason) {
            EndFileAction::Ignore => {}
            EndFileAction::Advance => self.play_next_or_stop(true, Origin::Daemon).await,
            EndFileAction::Stop => self.stop_unless_playlist_moved(reason).await,
        }
    }

    /// `playlist-next` and an OSC jump both end the old file with `stop`, which
    /// is not a user Stop; a remaining playlist is what tells them apart.
    async fn stop_unless_playlist_moved(&mut self, reason: EndFileReason) {
        // A failed read means mpv has nothing left to hand us: fall through.
        let playlist_count = match self.playlist_state().await {
            Ok(state) => state.map_or(0, |(_, count)| count),
            Err(e) => {
                tracing::warn!("cannot read playlist-count: {e:#}");
                0
            }
        };
        if ignore_stop_for_playlist(reason, playlist_count) {
            tracing::debug!(
                playlist_count,
                "end-file stop while mpv still has a playlist; waiting for file-loaded"
            );
            return;
        }
        if reason == EndFileReason::Error {
            tracing::error!("mpv reported a playback error");
            self.fail_load(&eyre!("mpv could not play the file"));
        }
        self.stop_playback(true).await;
    }
}
