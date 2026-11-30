use super::{Action, App, Caret};
use crate::online::{self, PLATFORMS, QUALITIES, Source, Track};
use crossterm::event::{KeyCode, KeyEvent};
use serde_json::Value;
use std::sync::{Arc, mpsc};
use termune::{Result, stream::AudioStream};

#[derive(Clone, Copy, PartialEq)]
pub enum OnlineInput {
    Search,
    Import,
}

#[derive(Clone)]
pub(super) struct OnlineQueue {
    tracks: Arc<[Track]>,
    index: usize,
    history: Vec<usize>,
}

type Job<T> = Option<mpsc::Receiver<Result<T>>>;
type Playback = (AudioStream, &'static str);

pub struct Online {
    pub visible: bool,
    pub input: Option<OnlineInput>,
    pub text: String,
    pub caret: Caret,
    pub sources_open: bool,
    pub query: String,
    pub platform: Option<&'static str>,
    pub tracks: Arc<[Track]>,
    pub selected: usize,
    pub source_selected: usize,
    pub playing_quality: Option<&'static str>,
    pub message: String,
    pub failed: bool,
    capabilities: Value,
    import: Job<Source>,
    enable: Job<(usize, Value)>,
    search: Job<(Vec<Track>, Vec<&'static str>)>,
    playback: Job<(u64, Playback)>,
    lyrics: Job<(u64, String)>,
    pub(super) queue: Option<OnlineQueue>,
}

fn job<T: Send + 'static>(run: impl FnOnce() -> Result<T> + Send + 'static) -> Job<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(run());
    });
    Some(rx)
}

fn poll<T>(job: &mut Job<T>) -> Option<Result<T>> {
    let reply = match job.as_ref()?.try_recv() {
        Ok(reply) => reply,
        Err(mpsc::TryRecvError::Empty) => return None,
        Err(mpsc::TryRecvError::Disconnected) => Err("在线后台任务已停止".into()),
    };
    *job = None;
    Some(reply)
}

impl Online {
    pub(super) fn new(config: &crate::config::Config) -> Self {
        let enable = config.online_source.and_then(|index| {
            let source = config.online_sources.get(index)?.clone();
            job(move || Ok((index, online::capabilities(&source)?)))
        });
        Self {
            visible: false,
            input: None,
            text: String::new(),
            caret: Caret::default(),
            sources_open: false,
            query: String::new(),
            platform: None,
            tracks: Arc::default(),
            selected: 0,
            source_selected: 0,
            playing_quality: None,
            message: String::new(),
            failed: false,
            capabilities: Value::Null,
            import: None,
            enable,
            search: None,
            playback: None,
            lyrics: None,
            queue: None,
        }
    }

    pub fn platforms(&self) -> impl Iterator<Item = &'static str> + '_ {
        PLATFORMS.into_iter().map(|(key, _)| key).filter(|key| {
            self.capabilities[*key]["actions"]
                .as_array()
                .is_some_and(|actions| actions.iter().any(|action| action == "musicUrl"))
        })
    }

    fn report(&mut self, message: impl Into<String>, failed: bool) {
        self.message = message.into();
        self.failed = failed;
    }
}

impl App {
    pub(super) fn show_online(&mut self, visible: bool) {
        if self.online.visible == visible {
            return;
        }
        self.last_click = None;
        self.online.visible = visible;
        self.playback_menu = None;
        self.settings = None;
        self.help = false;
        self.close_search();
        self.seek_drag = None;
        self.cancel_volume_drag();
    }

    pub(super) fn online_input(&mut self, input: OnlineInput) {
        if input == OnlineInput::Search {
            self.online.sources_open = false;
        }
        self.online.input = Some(input);
        self.online.text = match input {
            OnlineInput::Search => self.online.query.clone(),
            OnlineInput::Import => String::new(),
        };
        self.online.caret = Caret::default();
    }

    fn submit_online_input(&mut self, input: OnlineInput) {
        let value = self.online.text.trim().to_owned();
        if value.is_empty() {
            return;
        }
        self.online.input = None;
        match input {
            OnlineInput::Import if self.online.import.is_none() => {
                self.online.import = job(move || Source::import(value));
                self.online
                    .report(self.text("正在导入音源…", "Importing source…"), false);
            }
            OnlineInput::Search => self.search_online(value),
            _ => {}
        }
    }

    fn search_online(&mut self, query: String) {
        if self.online.search.is_some() {
            return;
        }
        let platforms: Vec<_> = self
            .online
            .platforms()
            .filter(|key| self.online.platform.is_none_or(|active| *key == active))
            .collect();
        if platforms.is_empty() {
            self.online.report(
                self.text(
                    "请先启用支持酷我或网易云的音源",
                    "Enable a source supporting Kuwo or NetEase first",
                ),
                true,
            );
            return;
        }
        self.online.query = query.clone();
        self.online.search = job(move || online::search(&query, platforms));
        self.online
            .report(self.text("正在搜索…", "Searching…"), false);
    }

    pub(super) fn cycle_online_platform(&mut self) {
        if self.online.search.is_some() {
            return;
        }
        let mut platforms = self.online.platforms().collect::<Vec<_>>().into_iter();
        self.online.platform = match self.online.platform {
            None => platforms.next(),
            Some(current) => platforms
                .find(|key| *key == current)
                .and_then(|_| platforms.next()),
        };
        if !self.online.query.is_empty() {
            self.online.tracks = Arc::default();
            self.online.selected = 0;
            self.search_online(self.online.query.clone());
        }
    }

    pub(super) fn cycle_online_quality(&mut self) {
        self.config.online_quality =
            (self.config.online_quality.min(QUALITIES.len() - 1) + 1) % QUALITIES.len();
        self.save();
    }

    pub(super) fn enable_online_source(&mut self, index: usize) {
        if self.online.enable.is_some() {
            return;
        }
        self.online.source_selected = index;
        if let Some(source) = self.config.online_sources.get(index).cloned() {
            self.online.enable = job(move || Ok((index, online::capabilities(&source)?)));
            self.online
                .report(self.text("正在启用音源…", "Enabling source…"), false);
        }
    }

    pub(super) fn disable_online_source(&mut self) {
        self.online.enable = None;
        self.online.capabilities = Value::Null;
        self.online.search = None;
        self.online.tracks = Arc::default();
        self.online.selected = 0;
        self.online.platform = None;
        self.config.online_source = None;
        self.save();
        self.online
            .report(self.text("音源已停用", "Source disabled"), false);
    }

    pub(super) fn select_online_track(&mut self, index: usize) {
        if index >= self.online.tracks.len() {
            return;
        }
        self.online.selected = index;
        self.play_online(OnlineQueue {
            tracks: self.online.tracks.clone(),
            index,
            history: Vec::new(),
        });
    }

    fn play_online(&mut self, queue: OnlineQueue) {
        if self.online.playback.is_some() {
            return;
        }
        let track = queue.tracks[queue.index].clone();
        let source = self
            .config
            .online_source
            .and_then(|index| self.config.online_sources.get(index))
            .cloned();
        let supported = self
            .online
            .platforms()
            .any(|platform| platform == track.platform);
        if self.online.queue.is_none() && (source.is_none() || !supported) {
            self.online.report(
                self.text(
                    "启用的音源不支持这首歌的平台",
                    "The active source does not support this track's platform",
                ),
                true,
            );
            return;
        }
        self.stop_audio();
        self.media_epoch = self.media_epoch.wrapping_add(1);
        self.media_busy = false;
        self.media = crate::media::Media {
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            ..Default::default()
        };
        self.follow_lyrics();
        self.online.queue = Some(queue);
        let Some(source) = source.filter(|_| supported) else {
            self.online.report(self.text("启用的音源不支持这首歌的平台，可跳过或切换音源", "The active source cannot play this platform. Skip the track or switch sources."), true);
            self.show_status(self.online.message.clone(), true);
            return;
        };
        let quality = self.config.online_quality;
        let id = self.audio_generation;
        self.audio_loading = Some(track.title.clone());
        self.online.playback = job({
            let track = track.clone();
            move || Ok((id, online::resolve(&source, &track, quality)?))
        });
        self.online.lyrics = job(move || Ok((id, online::lyrics(&track).unwrap_or_default())));
        self.online
            .report(self.text("正在解析播放链接…", "Resolving audio…"), false);
    }

    pub(super) fn advance_online(&mut self, forward: bool, automatic: bool) {
        if self.online.playback.is_some() {
            return;
        }
        let Some(mut queue) = self.online.queue.clone() else {
            if !automatic {
                self.select_online_track(self.online.selected);
            }
            return;
        };
        let mode = self.config.playback_mode;
        let random = termune::random_id()
            .ok()
            .and_then(|id| u64::from_str_radix(&id[..16], 16).ok())
            .unwrap_or(0);
        let previous = if mode == crate::queue::Mode::Shuffle && !forward {
            queue.history.pop()
        } else {
            None
        };
        let Some(index) = previous.or_else(|| {
            mode.target(
                queue.index as u64,
                queue.tracks.len() as u64,
                forward,
                automatic,
                random,
            )
            .map(|index| index as usize)
        }) else {
            return;
        };
        if mode == crate::queue::Mode::Shuffle && forward {
            if queue.history.len() == 100 {
                queue.history.remove(0);
            }
            queue.history.push(queue.index);
        }
        queue.index = index;
        if self.online.visible && Arc::ptr_eq(&queue.tracks, &self.online.tracks) {
            self.online.selected = index;
        }
        self.play_online(queue);
    }

    pub(super) fn online_replies(&mut self) {
        if let Some(reply) = poll(&mut self.online.import) {
            match reply {
                Ok(source) => {
                    self.config.online_sources.push(source);
                    self.save();
                    self.online.sources_open = true;
                    self.online.source_selected = self.config.online_sources.len() - 1;
                    self.online.report(
                        self.text(
                            "已导入，选择音源后按 Enter 启用",
                            "Imported. Select the source and press Enter to enable it.",
                        ),
                        false,
                    );
                }
                Err(error) => self.online.report(error, true),
            }
        }
        if let Some(reply) = poll(&mut self.online.enable) {
            match reply {
                Ok((index, caps)) => {
                    self.online.capabilities = caps;
                    if self
                        .online
                        .platform
                        .is_some_and(|current| !self.online.platforms().any(|key| key == current))
                    {
                        self.online.platform = None;
                    }
                    let changed = self.config.online_source != Some(index);
                    self.config.online_source = Some(index);
                    self.online
                        .report(self.text("音源已启用", "Source enabled"), false);
                    if changed {
                        self.save();
                        self.online.search = None;
                        self.online.tracks = Arc::default();
                        self.online.selected = 0;
                        if !self.online.query.is_empty() {
                            self.search_online(self.online.query.clone());
                        }
                    }
                }
                Err(error) => self.online.report(error, true),
            }
        }
        if let Some(reply) = poll(&mut self.online.search) {
            match reply {
                Ok((tracks, failures)) => {
                    self.online.tracks = tracks.into();
                    self.online.selected = 0;
                    let message = if failures.is_empty() {
                        format!(
                            "{} · {} {}",
                            self.online.query,
                            self.online.tracks.len(),
                            self.text("首歌曲", "tracks")
                        )
                    } else {
                        format!(
                            "{} · {}",
                            self.text("搜索失败的平台", "Search failed on"),
                            failures.join(", ")
                        )
                    };
                    self.online.report(message, !failures.is_empty());
                }
                Err(error) => self.online.report(error, true),
            }
        }
        if let Some(reply) = poll(&mut self.online.playback) {
            let result = reply.and_then(|(id, (stream, quality))| {
                if id != self.audio_generation {
                    return Ok(None);
                }
                let title = self.audio_loading.take().unwrap_or_default();
                let player = crate::player::Player::start_online(
                    stream,
                    title,
                    self.config.audio_effect,
                    self.volume(),
                )?;
                Ok(Some((player, quality)))
            });
            match result {
                Ok(Some((player, quality))) => {
                    self.player = Some(player);
                    self.online.playing_quality = Some(quality);
                    self.online.report(
                        format!("{} · {quality}", self.text("播放音质", "Playback quality")),
                        false,
                    );
                }
                Ok(None) => {}
                Err(error) => {
                    self.audio_loading = None;
                    self.online_playback_error(error);
                }
            }
        }
        if let Some(Ok((id, lyrics))) = poll(&mut self.online.lyrics)
            && id == self.audio_generation
        {
            let data = crate::media::parse_lyrics(&lyrics);
            self.media.lyrics = data.lines;
            self.media.times = data.times;
        }
    }

    pub(super) fn online_playback_error(&mut self, error: String) {
        self.online.playing_quality = None;
        self.online.report(error.clone(), true);
        self.show_status(error, true);
    }

    pub(super) fn cancel_online_audio(&mut self) {
        self.online.queue = None;
        self.online.playing_quality = None;
        self.online.playback = None;
        self.online.lyrics = None;
    }

    pub(super) fn online_key(&mut self, key: KeyEvent) {
        if let Some(input) = self.online.input {
            match key.code {
                KeyCode::Enter => self.submit_online_input(input),
                KeyCode::Esc => self.online.input = None,
                _ => self.online.caret.key(&mut self.online.text, key),
            }
            return;
        }
        match key.code {
            KeyCode::Esc if self.online.sources_open => self.action(Action::OnlineSources),
            KeyCode::Esc => self.show_online(false),
            KeyCode::Char('/') => self.action(Action::OnlineSearch),
            KeyCode::Char('i' | 'I') => self.action(Action::OnlineImport),
            KeyCode::Char('s' | 'S') => self.action(Action::OnlineSources),
            KeyCode::Char('d' | 'D') if self.online.sources_open => self.disable_online_source(),
            KeyCode::Char('p' | 'P') => self.cycle_online_platform(),
            KeyCode::Char('a' | 'A') => self.cycle_online_quality(),
            KeyCode::Up | KeyCode::Char('k' | 'K') => self.move_online_selection(-1),
            KeyCode::Down | KeyCode::Char('j' | 'J') => self.move_online_selection(1),
            KeyCode::Enter
                if self.online.sources_open
                    && key.kind == crossterm::event::KeyEventKind::Press =>
            {
                self.enable_online_source(self.online.source_selected)
            }
            KeyCode::Enter if self.online.sources_open => {}
            KeyCode::Enter if key.kind != crossterm::event::KeyEventKind::Press => {}
            KeyCode::Enter => self.select_online_track(self.online.selected),
            KeyCode::Char(' ') => self.action(Action::Pause),
            KeyCode::Char('[') if key.kind == crossterm::event::KeyEventKind::Press => {
                self.action(Action::PreviousTrack)
            }
            KeyCode::Char(']') if key.kind == crossterm::event::KeyEventKind::Press => {
                self.action(Action::NextTrack)
            }
            KeyCode::Char('x' | 'X') => self.action(Action::Stop),
            KeyCode::Char('+') | KeyCode::Char('=') => self.action(Action::Volume(5)),
            KeyCode::Char('-') => self.action(Action::Volume(-5)),
            KeyCode::Char('o' | 'O') => self.action(Action::CycleMode),
            KeyCode::Char('e' | 'E') => self.action(Action::CycleEffect),
            KeyCode::Char('q' | 'Q') => self.quit = true,
            _ => {}
        }
    }

    pub(super) fn toggle_online_sources(&mut self) {
        self.online.sources_open = !self.online.sources_open;
    }

    pub(super) fn move_online_selection(&mut self, delta: isize) {
        let (selected, len) = if self.online.sources_open {
            (
                &mut self.online.source_selected,
                self.config.online_sources.len(),
            )
        } else {
            (&mut self.online.selected, self.online.tracks.len())
        };
        *selected = selected
            .saturating_add_signed(delta)
            .min(len.saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_modes_without_resetting_nas_session_or_audio() {
        let mut app = App::with_config(crate::config::Config::default(), String::new(), false);
        app.connected = true;
        app.section = super::super::TRACKS;
        app.views[app.section].page = 3;
        app.views[app.section].table.select(Some(4));
        app.player = Some(crate::player::Player::volume_probe(60).0);
        app.online.query = "test".into();
        app.online.selected = 2;
        let generation = app.audio_generation;

        app.action(Action::ShowOnline(true));
        assert!(app.online.visible);
        app.action(Action::ShowOnline(false));
        assert!(!app.online.visible);
        assert!(app.connected);
        assert_eq!(app.view().page, 3);
        assert_eq!(app.view().table.selected(), Some(4));
        assert!(app.player.is_some());
        assert_eq!(app.audio_generation, generation);
        assert_eq!(app.online.query, "test");
        assert_eq!(app.online.selected, 2);
    }
}
