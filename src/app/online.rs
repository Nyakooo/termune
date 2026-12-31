mod features;
pub(crate) mod soda;
mod sources;
use super::{Action, App, Caret};
use crate::online::cloud::{Call, Cloud, Recommendations, Status};
use crate::online::discovery::{FEEDS, Feed, RankedArtist, Recommendation};
use crate::online::{self, Collection, PLATFORMS, QUALITIES, Source, Track, storage};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
pub use features::CollectionView;
use serde_json::Value;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use termune::Result;

#[derive(Clone, Copy, PartialEq)]
pub enum OnlineInput {
    Search,
    Import,
    Edit(usize),
    Rename(usize),
    Delete(usize),
    DeleteCollection(usize),
    RemoveCollectionTrack(usize, usize),
    CollectionName,
    StorageField(usize),
    Proxy,
    Cloud,
}

#[derive(Clone)]
pub(super) struct OnlineQueue {
    tracks: Arc<[Track]>,
    index: usize,
    history: Vec<usize>,
    local_files: Option<Vec<PathBuf>>,
}

impl OnlineQueue {
    pub(super) fn current_track(&self) -> Option<&Track> {
        self.tracks.get(self.index)
    }
}

fn next_online_index(
    mode: crate::queue::Mode,
    index: usize,
    count: usize,
    history: &mut Vec<usize>,
    forward: bool,
    automatic: bool,
) -> Option<usize> {
    let random = termune::random_id()
        .ok()
        .and_then(|id| u64::from_str_radix(&id[..16], 16).ok())
        .unwrap_or(0);
    let previous = if mode == crate::queue::Mode::Shuffle && !forward {
        history.pop()
    } else {
        None
    };
    let next = previous.or_else(|| {
        mode.target(index as u64, count as u64, forward, automatic, random)
            .map(|index| index as usize)
    })?;
    if mode == crate::queue::Mode::Shuffle && forward {
        if history.len() == 100 {
            history.remove(0);
        }
        history.push(index);
    }
    Some(next)
}

type Job<T> = Option<mpsc::Receiver<Result<T>>>;
type Playback = (u64, storage::Input, Option<Source>);

enum DiscoveryReply {
    Tracks(Vec<Track>),
    Recommended(Vec<Track>, Recommendation),
    CloudRecommended(Recommendations),
    Artists(Vec<RankedArtist>),
}

#[derive(Default)]
pub struct Discovery {
    pub cursor: usize,
    pub choosing: bool,
    pub feed: Option<usize>,
    pub resolved: Option<Feed>,
    tracks: Arc<[Track]>,
    pending: Job<DiscoveryReply>,
    recommendation: Option<Recommendation>,
    cloud_next: Option<String>,
    pub artists: Vec<RankedArtist>,
    pub artist_open: Option<(usize, usize)>,
    search_selection: (usize, usize),
}

impl Discovery {
    pub fn showing_artists(&self) -> bool {
        matches!(self.resolved, Some(Feed::Artists)) && self.artist_open.is_none()
    }

    pub fn has_more(&self) -> bool {
        self.pending.is_none()
            && (self.cloud_next.is_some()
                || self
                    .recommendation
                    .as_ref()
                    .is_some_and(Recommendation::has_more))
    }
}

enum AfterCloudStatus {
    Search(String),
    RefreshRecommendations,
}

#[derive(Default)]
pub struct LocalSearch {
    pub active: bool,
    pub query: String,
    pub caret: Caret,
    pub matches: Vec<usize>,
    pub current: Option<usize>,
    origin: usize,
}

pub struct Online {
    pub visible: bool,
    pub local: Option<(PathBuf, Vec<PathBuf>)>,
    pub local_search: LocalSearch,
    local_parents: Vec<PathBuf>,
    local_folder_count: usize,
    pub input: Option<OnlineInput>,
    pub text: String,
    pub proxy_error: Option<String>,
    pub caret: Caret,
    pub sources_open: bool,
    pub collections: Option<CollectionView>,
    pub collection_selected: usize,
    pub storage_row: Option<usize>,
    pending_favorite: Option<Track>,
    favorite_from: Option<usize>,
    playing_source: Option<Source>,
    playing_cloud: Option<Cloud>,
    cloud: Option<Cloud>,
    cloud_status: Job<Status>,
    after_cloud_status: Option<AfterCloudStatus>,
    pub cloud_name: Option<String>,
    download: Job<PathBuf>,
    download_progress: Option<Arc<Mutex<storage::DownloadProgress>>>,
    pub query: String,
    pub platform: Option<&'static str>,
    pub tracks: Arc<[Track]>,
    pub selected: usize,
    pub discovery: Option<Discovery>,
    pub(crate) soda: soda::Soda,
    previous_discovery: Option<(Discovery, usize, usize)>,
    discovery_views: HashMap<usize, (Discovery, usize, usize)>,
    pub result_offset: usize,
    pub source_selected: usize,
    pub message: String,
    pub error_until: Option<Instant>,
    session: online::Session,
    backup_session: online::Session,
    probe: Option<sources::Probe>,
    capabilities: Value,
    import: Job<(Option<usize>, Source)>,
    enable: Job<(usize, Value)>,
    search: Job<crate::online::SearchReply>,
    playback: Job<Playback>,
    lyrics: Job<(u64, String)>,
    lyric_task: Option<tokio::task::JoinHandle<()>>,
    stream_stop: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub(super) queue: Option<OnlineQueue>,
}

fn job<T: Send + 'static>(run: impl FnOnce() -> Result<T> + Send + 'static) -> Job<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(run());
    });
    Some(rx)
}

fn recommendation_job(mut state: Recommendation, proxy: Option<String>) -> Job<DiscoveryReply> {
    job(move || {
        let tracks = state.next(proxy.as_deref())?;
        Ok(DiscoveryReply::Recommended(tracks, state))
    })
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
        let mut state = Self::empty(config.start_online);
        if let Some(cloud) = config
            .online_cloud_server
            .as_deref()
            .and_then(|url| Cloud::parse(url).ok())
        {
            state.cloud = Some(cloud.clone());
            state.cloud_status = job(move || cloud.status());
        } else if let Some(index) = config.online_source
            && let Some(source) = config.online_sources.get(index)
        {
            state.load_source(index, source.clone(), config.active_online_proxy());
        }
        state
    }

    fn load_source(&mut self, index: usize, source: Source, proxy: Option<String>) {
        let session = self.session.clone();
        self.enable = job(move || Ok((index, session.capabilities(&source, proxy.as_deref())?)));
    }

    fn empty(visible: bool) -> Self {
        Self {
            visible,
            local: None,
            local_search: LocalSearch::default(),
            local_parents: Vec::new(),
            local_folder_count: 0,
            input: None,
            text: String::new(),
            proxy_error: None,
            caret: Caret::default(),
            sources_open: false,
            collections: None,
            collection_selected: 0,
            storage_row: None,
            pending_favorite: None,
            favorite_from: None,
            playing_source: None,
            playing_cloud: None,
            cloud: None,
            cloud_status: None,
            after_cloud_status: None,
            cloud_name: None,
            download: None,
            download_progress: None,
            query: String::new(),
            platform: None,
            tracks: Arc::default(),
            selected: 0,
            discovery: None,
            soda: soda::Soda::default(),
            previous_discovery: None,
            discovery_views: HashMap::new(),
            result_offset: 0,
            source_selected: 0,
            message: String::new(),
            error_until: None,
            session: online::Session::default(),
            backup_session: online::Session::default(),
            probe: None,
            capabilities: Value::Null,
            import: None,
            enable: None,
            search: None,
            playback: None,
            lyrics: None,
            lyric_task: None,
            stream_stop: None,
            queue: None,
        }
    }

    pub(super) fn local(directory: PathBuf) -> Result<Self> {
        let mut files = Vec::new();
        let mut folders = Vec::new();
        let entries = std::fs::read_dir(&directory)
            .map_err(|error| format!("无法打开本地目录 {}：{error}", directory.display()))?;
        for entry in entries {
            let path = entry
                .map_err(|error| format!("无法读取本地目录：{error}"))?
                .path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            if path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "mp3"
                            | "flac"
                            | "wav"
                            | "m4a"
                            | "aac"
                            | "ogg"
                            | "oga"
                            | "opus"
                            | "aif"
                            | "aiff"
                            | "caf"
                            | "mka"
                            | "mp4"
                    )
                })
                && path.is_file()
            {
                files.push(path);
            }
        }
        files.sort_unstable();
        folders.sort_unstable();
        let folder_count = folders.len();
        folders.extend(files);
        let files = folders;
        let mut online = Self::empty(true);
        online.tracks = files
            .iter()
            .enumerate()
            .map(|(index, path)| {
                Track::local(if index < folder_count {
                    format!(
                        "📁 {}",
                        path.file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy()
                    )
                } else {
                    path.file_stem()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                        .into_owned()
                })
            })
            .collect();
        online.local = Some((directory, files));
        online.local_folder_count = folder_count;
        Ok(online)
    }

    pub fn download_progress(&self) -> Option<storage::DownloadProgress> {
        self.download_progress
            .as_ref()
            .map(|state| *state.lock().unwrap_or_else(|error| error.into_inner()))
    }

    pub fn has_playback_track(&self) -> bool {
        self.playing_source.is_some() || self.playing_cloud.is_some()
    }

    fn refresh_cloud_status(&mut self) {
        if self.cloud_status.is_none()
            && let Some(cloud) = self.cloud.clone()
        {
            self.cloud_status = job(move || cloud.status());
        }
    }

    pub fn showing_soda(&self) -> bool {
        self.soda.visible && self.collections.is_none() && !self.sources_open
    }

    pub fn cloud_enabled(&self) -> bool {
        self.cloud.is_some()
    }

    pub fn platforms(&self) -> impl Iterator<Item = &'static str> + '_ {
        PLATFORMS.into_iter().map(|(key, _)| key).filter(|key| {
            self.capabilities[*key]["actions"]
                .as_array()
                .is_some_and(|actions| actions.iter().any(|action| action == "musicUrl"))
        })
    }

    pub fn track_qualities(&self, platform: &str) -> Vec<&'static str> {
        let Some(available) = self.capabilities[platform]["qualitys"].as_array() else {
            return Vec::new();
        };
        QUALITIES
            .into_iter()
            .filter(|quality| available.iter().any(|value| value == *quality))
            .collect()
    }

    pub(super) fn local_selection_is_folder(&self) -> bool {
        self.local.is_some() && self.selected < self.local_folder_count
    }

    pub(super) fn report(&mut self, message: impl Into<String>, failed: bool) {
        self.message = message.into();
        self.error_until = failed.then(|| Instant::now() + Duration::from_secs(8));
    }
}

impl App {
    pub(super) fn show_online(&mut self, visible: bool) {
        if self.online.visible == visible {
            return;
        }
        self.last_click = None;
        self.online.visible = visible;
        if visible {
            self.online.refresh_cloud_status();
        }
        self.online.input = None;
        self.online.storage_row = None;
        self.playback_menu = None;
        self.settings = None;
        self.help = false;
        self.close_search();
        self.seek_drag = None;
        self.cancel_volume_drag();
        self.config.start_online = visible;
        self.restore_on_fn_entry();
        self.save();
    }

    pub(super) fn online_input(&mut self, input: OnlineInput) {
        if self.online.cloud_enabled()
            && matches!(
                input,
                OnlineInput::Import
                    | OnlineInput::Edit(_)
                    | OnlineInput::Rename(_)
                    | OnlineInput::Delete(_)
            )
        {
            self.online.report(
                self.text("请在服务器管理音源", "Manage sources on the server"),
                false,
            );
            return;
        }
        if input == OnlineInput::Search {
            self.online.sources_open = false;
            self.online.collections = None;
            self.online.pending_favorite = None;
            self.online.favorite_from = None;
        }
        let value = match input {
            OnlineInput::Search | OnlineInput::Import | OnlineInput::CollectionName => {
                String::new()
            }
            OnlineInput::DeleteCollection(index) => {
                let Some(collection) = self.config.online_collections.get(index) else {
                    return;
                };
                collection.name.clone()
            }
            OnlineInput::RemoveCollectionTrack(index, track) => {
                let Some(track) = self
                    .config
                    .online_collections
                    .get(index)
                    .and_then(|c| c.tracks.get(track))
                else {
                    return;
                };
                track.title.clone()
            }
            OnlineInput::Proxy => {
                self.online.proxy_error = None;
                self.config.online_proxy_address()
            }
            OnlineInput::Cloud => {
                self.online.proxy_error = None;
                self.config.online_cloud_server.clone().unwrap_or_default()
            }
            OnlineInput::StorageField(row) => {
                let storage = &self.config.online_storage;
                match row {
                    0 => storage.download_path.clone(),
                    _ => storage.filename.clone(),
                }
            }
            OnlineInput::Edit(index) | OnlineInput::Rename(index) | OnlineInput::Delete(index) => {
                let Some(source) = self.config.online_sources.get(index) else {
                    return;
                };
                if self.online.import.is_some() || self.online.enable.is_some() {
                    return;
                }
                match input {
                    OnlineInput::Edit(_) => source.origin.clone(),
                    _ => source.name.clone(),
                }
            }
        };
        self.online.input = Some(input);
        self.online.text = value;
        self.online.caret = Caret::default();
    }

    fn submit_online_input(&mut self, input: OnlineInput) {
        let value = self.online.text.trim().to_owned();
        if value.is_empty()
            && !matches!(
                input,
                OnlineInput::StorageField(_)
                    | OnlineInput::Proxy
                    | OnlineInput::Cloud
                    | OnlineInput::DeleteCollection(_)
                    | OnlineInput::RemoveCollectionTrack(_, _)
            )
        {
            return;
        }
        self.online.input = None;
        match input {
            OnlineInput::Import | OnlineInput::Edit(_) if self.online.import.is_none() => {
                let index = if let OnlineInput::Edit(index) = input {
                    Some(index)
                } else {
                    None
                };
                if self.reject_duplicate_online_source(index, &value, None) {
                    return;
                }
                let proxy = self.config.active_online_proxy();
                self.online.import =
                    job(move || Ok((index, Source::import(value, proxy.as_deref())?)));
                self.online
                    .report(self.text("正在读取音源…", "Reading source…"), false);
            }
            OnlineInput::Rename(index) => {
                if let Some(source) = self.config.online_sources.get_mut(index) {
                    source.name = value.chars().take(256).collect();
                    self.save();
                }
            }
            OnlineInput::Delete(index) => {
                if index >= self.config.online_sources.len() {
                    return;
                }
                if self.config.online_source == Some(index) {
                    self.disable_online_source();
                } else if let Some(active) = &mut self.config.online_source
                    && *active > index
                {
                    *active -= 1;
                }
                self.online.probe = None;
                let removed = self.config.online_sources.remove(index);
                if self.config.online_backup.as_deref() == Some(&removed.origin) {
                    self.config.online_backup = None;
                    self.online.backup_session.reset();
                }
                self.online.source_selected =
                    index.min(self.config.online_sources.len().saturating_sub(1));
                if self.save() {
                    self.online
                        .report(self.text("音源已删除", "Source deleted"), false);
                }
            }
            OnlineInput::DeleteCollection(index) => {
                if index >= self.config.online_collections.len() {
                    return;
                }
                let removed = self.config.online_collections.remove(index);
                if self.save() {
                    self.online.collection_selected =
                        index.min(self.config.online_collections.len().saturating_sub(1));
                    self.online
                        .report(self.text("已删除歌单", "Playlist deleted"), false);
                } else {
                    self.config.online_collections.insert(index, removed);
                }
            }
            OnlineInput::RemoveCollectionTrack(index, track) => {
                let Some(collection) = self.config.online_collections.get_mut(index) else {
                    return;
                };
                if track >= collection.tracks.len() {
                    return;
                }
                let removed = collection.tracks.remove(track);
                if self.save() {
                    self.online.selected = track.min(
                        self.config.online_collections[index]
                            .tracks
                            .len()
                            .saturating_sub(1),
                    );
                    self.online.report(
                        self.text("已从歌单移除歌曲", "Track removed from playlist"),
                        false,
                    );
                } else {
                    self.config.online_collections[index]
                        .tracks
                        .insert(track, removed);
                }
            }
            OnlineInput::Proxy => {
                let proxy = if value.is_empty() {
                    None
                } else if let Some(address) = crate::config::parse_online_proxy(&value) {
                    Some(address)
                } else {
                    self.online.input = Some(input);
                    self.online.proxy_error = Some(
                        self.text("请输入有效的代理地址", "Enter a valid proxy address")
                            .into(),
                    );
                    return;
                };
                let enabled = self.config.active_online_proxy().is_some();
                let previous_mode = self.config.online_proxy_enabled.replace(enabled);
                let previous = std::mem::replace(&mut self.config.online_proxy, proxy);
                match self.config.save() {
                    Ok(()) => {
                        self.online.proxy_error = None;
                        self.online
                            .report(self.text("代理设置已保存", "Proxy setting saved"), false);
                        self.settings = Some(super::LAN_HTTP_SETTING);
                    }
                    Err(error) => {
                        self.config.online_proxy = previous;
                        self.config.online_proxy_enabled = previous_mode;
                        self.online.input = Some(input);
                        self.online.proxy_error = Some(error);
                    }
                }
            }
            OnlineInput::Cloud => {
                if !value.is_empty()
                    && let Err(error) = Cloud::parse(&value)
                {
                    self.online.input = Some(input);
                    self.online.proxy_error = Some(error);
                    return;
                }
                let previous = std::mem::replace(
                    &mut self.config.online_cloud_server,
                    (!value.is_empty()).then_some(value),
                );
                if let Err(error) = self.config.save() {
                    self.config.online_cloud_server = previous;
                    self.online.input = Some(input);
                    self.online.proxy_error = Some(error);
                    return;
                }
                if self.online.queue.is_some() {
                    self.stop_audio();
                }
                self.online = Online::new(&self.config);
                self.online.visible = true;
                let message = if self.online.cloud_enabled() {
                    self.text("正在连接云端音源…", "Connecting to cloud sources…")
                } else {
                    self.text("已切回本地音源", "Switched to local sources")
                };
                self.online.report(message, false);
            }
            OnlineInput::Search => self.search_online(value),
            OnlineInput::CollectionName => self.create_online_collection(value),
            OnlineInput::StorageField(row) => self.edit_online_storage(row, value),
            _ => {}
        }
    }

    pub(super) fn toggle_discovery(&mut self) {
        if self.online.discovery.is_some()
            && !self.online.sources_open
            && self.online.collections.is_none()
        {
            self.close_discovery();
            return;
        }
        self.online.sources_open = false;
        self.online.collections = None;
        self.online.pending_favorite = None;
        self.online.favorite_from = None;
        self.online.search = None;
        self.online.after_cloud_status = None;
        if self.online.discovery.is_some() {
            return;
        }
        let search_selection = (self.online.selected, self.online.result_offset);
        if let Some((mut discovery, selected, offset)) = self.online.previous_discovery.take() {
            discovery.search_selection = search_selection;
            discovery.choosing = false;
            discovery.cursor = discovery.feed.unwrap_or_default();
            self.online.discovery = Some(discovery);
            (self.online.selected, self.online.result_offset) = (selected, offset);
            self.online.report("", false);
            return;
        }
        self.online.discovery = Some(Discovery {
            search_selection,
            ..Default::default()
        });
        let index = self
            .config
            .last_discovery_feed
            .as_deref()
            .and_then(|saved| FEEDS.iter().position(|feed| feed.key() == saved))
            .unwrap_or(0);
        self.open_discovery_feed(index);
    }

    pub(super) fn close_discovery(&mut self) {
        if let Some(discovery) = self.online.discovery.take() {
            let (selected, offset) = (self.online.selected, self.online.result_offset);
            (self.online.selected, self.online.result_offset) = discovery.search_selection;
            self.online.previous_discovery = Some((discovery, selected, offset));
            self.online.report("", false);
        }
    }

    fn discovery_key(&mut self, key: KeyEvent) -> bool {
        if self.online.showing_soda()
            || self.online.sources_open
            || self.online.collections.is_some()
        {
            return false;
        }
        let Some(discovery) = &mut self.online.discovery else {
            return false;
        };
        match key.code {
            KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'H' | 'l' | 'L') => {
                let left = matches!(key.code, KeyCode::Left | KeyCode::Char('h' | 'H'));
                let index =
                    (discovery.cursor + if left { FEEDS.len() - 1 } else { 1 }) % FEEDS.len();
                self.switch_discovery_feed(index);
            }
            KeyCode::Tab | KeyCode::BackTab => {
                discovery.choosing = !discovery.choosing;
                discovery.cursor = discovery.feed.unwrap_or_default();
            }
            KeyCode::Enter if discovery.choosing => {
                if key.kind == KeyEventKind::Press {
                    let index = discovery.cursor;
                    discovery.choosing = false;
                    if discovery.feed != Some(index) {
                        self.switch_discovery_feed(index);
                    }
                }
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Char('j' | 'J' | 'k' | 'K') => {
                if discovery.choosing {
                    discovery.choosing = false;
                    discovery.cursor = discovery.feed.unwrap_or_default();
                } else {
                    let up = matches!(key.code, KeyCode::Up | KeyCode::Char('k' | 'K'));
                    self.move_online_selection(if up { -1 } else { 1 });
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn switch_discovery_feed(&mut self, index: usize) {
        let (Some(discovery), Some(feed)) = (&mut self.online.discovery, FEEDS.get(index)) else {
            return;
        };
        if discovery.feed == Some(index) {
            discovery.cursor = index;
            discovery.choosing = false;
            return;
        }

        let search_selection = discovery.search_selection;
        if let Some(previous) = discovery.feed {
            let saved = std::mem::take(discovery);
            self.online.discovery_views.insert(
                previous,
                (saved, self.online.selected, self.online.result_offset),
            );
        }
        if let Some((mut saved, selected, offset)) = self.online.discovery_views.remove(&index)
            && saved
                .resolved
                .is_some_and(|resolved| resolved.key() == feed.current().key())
        {
            saved.search_selection = search_selection;
            saved.cursor = index;
            saved.choosing = false;
            let pending = saved.pending.is_some();
            *discovery = saved;
            (self.online.selected, self.online.result_offset) = (selected, offset);
            let message = if pending {
                self.text("正在加载…", "Loading…")
            } else {
                ""
            };
            self.online.report(message, false);
            self.remember_discovery_feed(*feed);
        } else {
            discovery.search_selection = search_selection;
            self.open_discovery_feed(index);
        }
    }

    pub(super) fn open_discovery_feed(&mut self, index: usize) {
        let (Some(discovery), Some(feed)) = (&mut self.online.discovery, FEEDS.get(index).copied())
        else {
            return;
        };
        let resolved = feed.current();
        discovery.cursor = index;
        discovery.choosing = false;
        discovery.feed = Some(index);
        discovery.resolved = Some(resolved);
        discovery.tracks = Arc::default();
        discovery.artists.clear();
        discovery.artist_open = None;
        discovery.recommendation = None;
        discovery.cloud_next = None;
        self.online.selected = 0;
        self.online.result_offset = 0;
        let proxy = self.config.active_online_proxy();
        let cloud = self.online.cloud.clone();
        self.online.discovery.as_mut().unwrap().pending = match (cloud, resolved) {
            (Some(cloud), Feed::Recommended) => {
                let tracks = self
                    .config
                    .online_collections
                    .iter()
                    .flat_map(|collection| collection.tracks.iter().cloned())
                    .take(500)
                    .collect();
                let platforms = self.online.platforms().map(str::to_owned).collect();
                job(move || {
                    cloud
                        .call(Call::Recommend { tracks, platforms })
                        .map(DiscoveryReply::CloudRecommended)
                })
            }
            (Some(cloud), Feed::Artists) => {
                job(move || cloud.artists().map(DiscoveryReply::Artists))
            }
            (Some(cloud), feed) => job(move || {
                cloud
                    .call(Call::Feed {
                        key: feed.key().into(),
                    })
                    .map(DiscoveryReply::Tracks)
            }),

            (None, Feed::Recommended) => {
                let favorites = self
                    .config
                    .online_collections
                    .iter()
                    .flat_map(|collection| collection.tracks.iter().cloned());
                let platforms = self.online.platforms().collect();
                recommendation_job(Recommendation::new(favorites, platforms), proxy)
            }
            (None, Feed::Artists) => job(move || {
                online::discovery::artist_chart(proxy.as_deref()).map(DiscoveryReply::Artists)
            }),
            _ => job(move || resolved.load(proxy.as_deref()).map(DiscoveryReply::Tracks)),
        };
        let loading = self.text("正在加载…", "Loading…");
        self.online.report(loading, false);
        self.remember_discovery_feed(feed);
    }

    fn remember_discovery_feed(&mut self, feed: Feed) {
        if self.config.last_discovery_feed.as_deref() != Some(feed.key()) {
            let previous = self.config.last_discovery_feed.replace(feed.key().into());
            if !self.save() {
                self.config.last_discovery_feed = previous;
            }
        }
    }

    pub(super) fn more_recommendations(&mut self) {
        let Some(discovery) = &mut self.online.discovery else {
            return;
        };
        if !discovery.has_more() {
            return;
        }
        discovery.pending = if let (Some(cloud), Some(ticket)) =
            (self.online.cloud.clone(), discovery.cloud_next.clone())
        {
            job(move || {
                cloud
                    .call(Call::More { ticket })
                    .map(DiscoveryReply::CloudRecommended)
            })
        } else if let Some(state) = discovery.recommendation.clone() {
            recommendation_job(state, self.config.active_online_proxy())
        } else {
            return;
        };
        self.online
            .report(self.text("正在加载更多…", "Loading more…"), false);
    }

    pub(super) fn open_ranked_artist(&mut self, index: usize) {
        let Some(discovery) = &mut self.online.discovery else {
            return;
        };
        let Some(artist) = discovery.artists.get(index) else {
            return;
        };
        let id = artist.id;
        let rank_offset = discovery
            .artist_open
            .map_or(self.online.result_offset, |(_, offset)| offset);
        discovery.artist_open = Some((index, rank_offset));
        discovery.choosing = false;
        discovery.tracks = Arc::default();
        self.online.selected = 0;
        self.online.result_offset = 0;
        let proxy = self.config.active_online_proxy();
        let cloud = self.online.cloud.clone();
        discovery.pending = job(move || match cloud {
            Some(cloud) => cloud.call(Call::Artist { id }).map(DiscoveryReply::Tracks),
            None => {
                online::discovery::artist_tracks(id, proxy.as_deref()).map(DiscoveryReply::Tracks)
            }
        });
        self.online.report(
            self.text("正在加载歌手歌曲…", "Loading artist tracks…"),
            false,
        );
    }

    pub(super) fn discovery_back(&mut self) {
        if let Some(discovery) = &mut self.online.discovery
            && let Some((index, offset)) = discovery.artist_open.take()
        {
            discovery.pending = None;
            discovery.tracks = Arc::default();
            (self.online.selected, self.online.result_offset) = (index, offset);
            self.online.report("", false);
        } else {
            self.close_discovery();
        }
    }

    fn discovery_reply(&mut self) {
        let Some(discovery) = &mut self.online.discovery else {
            return;
        };
        let Some(reply) = poll(&mut discovery.pending) else {
            return;
        };
        let count = match reply {
            Ok(DiscoveryReply::Tracks(tracks)) => {
                let count = tracks.len();
                discovery.tracks = tracks.into();
                count
            }
            Ok(DiscoveryReply::Recommended(tracks, state)) => {
                discovery.recommendation = Some(state);
                Self::append_recommendations(discovery, &mut self.online.queue, tracks)
            }
            Ok(DiscoveryReply::CloudRecommended(reply)) => {
                discovery.cloud_next = reply.next;
                Self::append_recommendations(discovery, &mut self.online.queue, reply.tracks)
            }

            Ok(DiscoveryReply::Artists(artists)) => {
                let count = artists.len();
                discovery.artists = artists;
                let unit = self.text("位歌手", "artists");
                self.online.report(format!("{count} {unit}"), false);
                return;
            }
            Err(error) => {
                self.online.report(error, true);
                return;
            }
        };
        let unit = self.text("首歌曲", "tracks");
        self.online.report(format!("{count} {unit}"), false);
    }

    fn append_recommendations(
        discovery: &mut Discovery,
        queue: &mut Option<OnlineQueue>,
        tracks: Vec<Track>,
    ) -> usize {
        if !tracks.is_empty() {
            let mut combined = discovery.tracks.to_vec();
            combined.extend(tracks);
            let combined: Arc<[Track]> = combined.into();
            if let Some(queue) = queue
                && Arc::ptr_eq(&queue.tracks, &discovery.tracks)
            {
                queue.tracks = combined.clone();
            }
            discovery.tracks = combined;
        }
        discovery.tracks.len()
    }

    fn search_online(&mut self, query: String) {
        if self.online.search.is_some()
            || matches!(
                self.online.after_cloud_status,
                Some(AfterCloudStatus::Search(_))
            )
        {
            return;
        }
        if self.online.cloud_enabled() {
            self.online.soda.visible = false;
            self.close_discovery();
            self.online.query = query.clone();
            self.online.after_cloud_status = Some(AfterCloudStatus::Search(query));
            self.online.refresh_cloud_status();
            self.online
                .report(self.text("正在搜索…", "Searching…"), false);
            return;
        }
        self.start_online_search(query);
    }

    fn start_online_search(&mut self, query: String) {
        let platforms: Vec<_> = self
            .online
            .platforms()
            .filter(|key| self.online.platform.is_none_or(|active| *key == active))
            .collect();
        if platforms.is_empty() && !self.online.cloud_enabled() {
            self.online.report(
                self.text(
                    "请先启用支持酷我或网易云的音源",
                    "Enable a source supporting Kuwo or NetEase first",
                ),
                true,
            );
            return;
        }
        if !self.online.cloud_enabled() {
            self.online.soda.visible = false;
            self.close_discovery();
            self.online.query = query.clone();
        }
        let proxy = self.config.active_online_proxy();
        let cloud = self.online.cloud.clone();
        let platform = self.online.platform;
        self.online.search = job(move || match cloud {
            Some(cloud) => {
                let platforms = if platforms.is_empty() {
                    online::PLATFORMS
                        .into_iter()
                        .map(|(key, _)| key)
                        .filter(|key| platform.is_none_or(|selected| selected == *key))
                        .collect()
                } else {
                    platforms
                };
                cloud.search(query, platforms)
            }
            None => online::search(&query, platforms, proxy.as_deref()),
        });
        self.online
            .report(self.text("正在搜索…", "Searching…"), false);
    }

    pub(super) fn cycle_online_platform(&mut self) {
        if self.online.discovery.is_some() {
            return;
        }
        if self.online.search.is_some()
            || matches!(
                self.online.after_cloud_status,
                Some(AfterCloudStatus::Search(_))
            )
        {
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

    fn reject_duplicate_online_source(
        &mut self,
        editing: Option<usize>,
        origin: &str,
        source: Option<&Source>,
    ) -> bool {
        let same_current_origin = editing
            .and_then(|row| self.config.online_sources.get(row))
            .is_some_and(|current| current.same_origin(origin));
        let duplicate = self
            .config
            .online_sources
            .iter()
            .enumerate()
            .find_map(|(index, saved)| {
                (editing != Some(index)
                    && ((!same_current_origin && saved.same_origin(origin))
                        || source.is_some_and(|source| saved.same_script(source))))
                .then_some(index)
            });
        if let Some(index) = duplicate {
            self.online.sources_open = true;
            self.online.collections = None;
            self.online.source_selected = index;
            self.online
                .report(self.text("音源已存在", "Source already exists"), true);
            true
        } else {
            false
        }
    }

    pub(super) fn enable_online_source(&mut self, index: usize) {
        if self.online.enable.is_some() || self.online.import.is_some() {
            return;
        }
        self.online.source_selected = index;
        if let Some(source) = self.config.online_sources.get(index).cloned() {
            self.reset_online_source();
            self.online
                .load_source(index, source, self.config.active_online_proxy());
            self.online
                .report(self.text("正在启用音源…", "Enabling source…"), false);
        }
    }

    fn reset_online_source(&mut self) {
        if self.online.playback.is_some() && self.online.playing_source.is_some() {
            self.stop_audio();
        } else {
            self.online.session.reset();
            self.online.backup_session.reset();
        }
    }

    pub(super) fn disable_online_source(&mut self) {
        self.reset_online_source();
        self.online.enable = None;
        self.online.capabilities = Value::Null;
        self.online.search = None;
        self.online.tracks = Arc::default();
        if let Some(discovery) = &mut self.online.discovery {
            discovery.search_selection = (0, 0);
        } else {
            self.online.selected = 0;
        }
        self.online.platform = None;
        self.config.online_source = None;
        self.online
            .report(self.text("音源已停用", "Source disabled"), false);
    }

    pub(super) fn select_online_track(&mut self, index: usize) {
        if let Some((_, files)) = &self.online.local
            && let Some(path) = files.get(index)
            && index < self.online.local_folder_count
        {
            let path = path.clone();
            self.open_local_directory(path, false);
            return;
        }
        let tracks = match self.online.collections {
            Some(CollectionView::Tracks(collection)) => {
                let Some(collection) = self.config.online_collections.get(collection) else {
                    return;
                };
                Arc::from(collection.tracks.clone())
            }
            None => match &self.online.discovery {
                Some(discovery) => discovery.tracks.clone(),
                None => self.online.tracks.clone(),
            },
            _ => return,
        };
        if index >= tracks.len() {
            return;
        }
        if self.online.discovery.is_some()
            && !self.online.cloud_enabled()
            && self.config.backup_source().is_none()
            && !self
                .online
                .platforms()
                .any(|platform| platform == tracks[index].platform)
        {
            self.online.report(
                self.text(
                    "请启用支持这首歌的平台音源",
                    "Enable a source supporting this track’s platform",
                ),
                true,
            );
            return;
        }
        self.online.selected = index;
        let (tracks, index, local_files) = if let Some((_, files)) = &self.online.local {
            let selected = &files[index];
            let audio: Vec<_> = files
                .iter()
                .skip(self.online.local_folder_count)
                .cloned()
                .collect();
            let index = audio.iter().position(|path| path == selected).unwrap_or(0);
            let tracks = Arc::from(
                audio
                    .iter()
                    .map(|path| {
                        Track::local(
                            path.file_stem()
                                .unwrap_or(path.as_os_str())
                                .to_string_lossy()
                                .into_owned(),
                        )
                    })
                    .collect::<Vec<_>>(),
            );
            (tracks, index, Some(audio))
        } else {
            (tracks, index, None)
        };
        self.play_online(OnlineQueue {
            tracks,
            index,
            history: Vec::new(),
            local_files,
        });
    }

    fn play_online(&mut self, queue: OnlineQueue) {
        if self.online.playback.is_some()
            && self.online.queue.as_ref().is_some_and(|current| {
                current.index == queue.index && Arc::ptr_eq(&current.tracks, &queue.tracks)
            })
        {
            return;
        }
        let track = queue.tracks[queue.index].clone();
        if let Some(files) = &queue.local_files {
            let path = files[queue.index].clone();
            self.stop_audio();
            self.media = crate::media::Media {
                title: track.title.clone(),
                ..Default::default()
            };
            self.lyric_scroll = 0;
            self.follow_lyrics();
            self.online.queue = Some(queue);
            self.audio_loading = Some(track.title);
            let id = self.audio_generation;
            let lyric_path = path.clone();
            self.online.playback = job(move || {
                let file = std::fs::File::open(&path)
                    .map_err(|error| format!("无法打开本地歌曲 {}：{error}", path.display()))?;
                Ok((id, storage::Input::new(file), None))
            });
            self.online.lyrics =
                job(move || Ok((id, read_local_lyrics(&lyric_path).unwrap_or_default())));
            return;
        }
        let cloud = self.online.cloud.clone();
        let source = cloud
            .is_none()
            .then_some(self.config.online_source)
            .flatten()
            .and_then(|index| self.config.online_sources.get(index))
            .cloned();
        let supported = self.config.backup_source().is_some()
            || self
                .online
                .platforms()
                .any(|platform| platform == track.platform);
        if cloud.is_none() && self.online.queue.is_none() && (source.is_none() || !supported) {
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
        if let Some(cloud) = cloud {
            self.online.playing_cloud = Some(cloud.clone());
            let id = self.audio_generation;
            self.audio_loading = Some(track.title.clone());
            let audio = cloud.clone();
            let audio_track = track.clone();
            self.online.playback = job(move || {
                audio
                    .audio(audio_track)
                    .map(|stream| (id, storage::Input::new(stream), None))
            });
            self.online.lyrics = job(move || {
                cloud
                    .call(Call::Lyrics { track })
                    .map(|lyrics| (id, lyrics))
            });
            self.online.report(
                self.text("正在从云端获取音频…", "Loading audio from the cloud…"),
                false,
            );
            return;
        }
        let Some(source) = source.filter(|_| supported) else {
            self.online.report(self.text("启用的音源不支持这首歌的平台，可跳过或切换音源", "The active source cannot play this platform. Skip the track or switch sources."), true);
            self.show_status(self.online.message.clone(), true);
            self.status_hidden_online = true;
            return;
        };
        self.resolve_local_track(source, track.clone());
        let proxy = self.config.active_online_proxy();
        let id = self.audio_generation;
        self.audio_loading = Some(track.title.clone());
        if let Ok(runtime) = online::runtime() {
            let (tx, rx) = mpsc::channel();
            self.online.lyrics = Some(rx);
            self.online.lyric_task = Some(runtime.spawn(async move {
                let text = online::lyrics(&track, proxy.as_deref())
                    .await
                    .unwrap_or_default();
                let _ = tx.send(Ok((id, text)));
            }));
        }
        self.online
            .report(self.text("正在解析播放链接…", "Resolving audio…"), false);
    }

    pub(super) fn advance_online(&mut self, forward: bool, automatic: bool) {
        if automatic && self.online.playback.is_some() {
            return;
        }
        if self.online.soda.queue.is_some() || self.online.soda.pending_queue().is_some() {
            self.advance_soda(forward, automatic);
            return;
        }
        let Some(mut queue) = self.online.queue.clone() else {
            if !automatic {
                if self.online.showing_soda() {
                    if self.online.soda.selected_song().is_some() {
                        self.open_soda_selection();
                    }
                } else if !self.online.local_selection_is_folder() {
                    self.select_online_track(self.online.selected);
                }
            }
            return;
        };
        let Some(index) = next_online_index(
            self.config.playback_mode,
            queue.index,
            queue.tracks.len(),
            &mut queue.history,
            forward,
            automatic,
        ) else {
            return;
        };
        queue.index = index;
        if let (Some(files), Some((_, visible))) = (&queue.local_files, &self.online.local)
            && let Some(selected) = visible.iter().position(|path| path == &files[index])
        {
            self.online.selected = selected;
        }
        let visible_tracks = self
            .online
            .discovery
            .as_ref()
            .map_or(&self.online.tracks, |discovery| &discovery.tracks);
        if self.online.visible
            && !self.online.sources_open
            && self.online.collections.is_none()
            && Arc::ptr_eq(&queue.tracks, visible_tracks)
        {
            self.online.selected = index;
        }
        self.play_online(queue);
    }

    pub(super) fn online_replies(&mut self) {
        if self
            .online
            .error_until
            .is_some_and(|until| Instant::now() >= until)
        {
            self.online.report("", false);
        }
        self.probe_reply();
        self.soda_replies();
        if let Some(status) = poll(&mut self.online.cloud_status) {
            match status {
                Ok(status) => {
                    self.online.capabilities = status.capabilities;
                    if self.online.platform.is_some_and(|selected| {
                        !self.online.platforms().any(|platform| platform == selected)
                    }) {
                        self.online.platform = None;
                    }
                    self.online.cloud_name = status.source;
                    let message = self.online.cloud_name.clone().unwrap_or_else(|| {
                        self.text(
                            "服务器还没有启用音源",
                            "Enable a source on the server first",
                        )
                        .into()
                    });
                    self.online
                        .report(message, self.online.cloud_name.is_none());
                }
                Err(error) => self.online.report(error, true),
            }
            match self.online.after_cloud_status.take() {
                Some(AfterCloudStatus::Search(query)) => self.start_online_search(query),
                Some(AfterCloudStatus::RefreshRecommendations)
                    if self.online.visible
                        && !self.online.soda.visible
                        && !self.online.sources_open
                        && self.online.collections.is_none() =>
                {
                    if let Some(discovery) = self.online.discovery.as_ref()
                        && discovery.pending.is_none()
                        && matches!(discovery.resolved, Some(Feed::Recommended))
                        && let Some(index) = discovery.feed
                    {
                        self.open_discovery_feed(index);
                    }
                }
                _ => {}
            }
        }
        self.online_download_reply();
        self.discovery_reply();
        if let Some(reply) = poll(&mut self.online.import) {
            match reply {
                Ok((index, source))
                    if !self.reject_duplicate_online_source(
                        index,
                        &source.origin,
                        Some(&source),
                    ) =>
                {
                    let active = self.config.online_source;
                    let replacing_active = index.is_some() && active == index;
                    let (selected, previous) = if let Some(index) = index {
                        let Some(current) = self.config.online_sources.get_mut(index) else {
                            return;
                        };
                        (index, Some(std::mem::replace(current, source)))
                    } else {
                        let index = self.config.online_sources.len();
                        self.config.online_sources.push(source);
                        (index, None)
                    };
                    let backup = self.config.online_backup.clone();
                    if previous
                        .as_ref()
                        .is_some_and(|s| backup.as_deref() == Some(&s.origin))
                    {
                        self.config.online_backup = None;
                        self.online.backup_session.reset();
                    }
                    self.online.probe = None;
                    if replacing_active {
                        self.config.online_source = None;
                    }
                    self.online.sources_open = true;
                    if self.save() {
                        if replacing_active {
                            self.disable_online_source();
                        }
                        self.online.source_selected = selected;
                        let message = if index.is_some() {
                            self.text(
                                "音源已更新，按 Enter 启用",
                                "Source updated. Press Enter to enable.",
                            )
                        } else {
                            self.text(
                                "已导入，按 Enter 启用",
                                "Source imported. Press Enter to enable.",
                            )
                        };
                        self.online.report(message, false);
                    } else {
                        self.config.online_source = active;
                        self.config.online_backup = backup;
                        if let Some(previous) = previous {
                            self.config.online_sources[selected] = previous;
                        } else {
                            self.config.online_sources.pop();
                        }
                        if let (Some(message), _, _) = self.footer_messages() {
                            self.online.report(message.to_owned(), true);
                        }
                    }
                }
                Ok(_) => {}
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
                    if !changed || self.save() {
                        self.online
                            .report(self.text("音源已启用", "Source enabled"), false);
                    }
                    if changed && self.online.discovery.is_none() {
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
                        let failed = failures
                            .iter()
                            .map(|(platform, error)| format!("{platform}：{error}"))
                            .collect::<Vec<_>>()
                            .join("；");
                        format!("{} · {}", self.text("搜索失败", "Search failed"), failed)
                    };
                    self.online.report(message, !failures.is_empty());
                }
                Err(error) => self.online.report(error, true),
            }
        }
        if let Some(reply) = poll(&mut self.online.playback) {
            if reply.is_err() && self.retry_soda_playback() {
                return;
            }
            let result = reply.and_then(|(id, stream, source)| {
                if id != self.audio_generation {
                    return Ok(None);
                }
                if let Some(source) = source {
                    self.online.playing_source = Some(source);
                }
                let title = self.audio_loading.take().unwrap_or_default();
                let player = crate::player::Player::start_online(
                    stream,
                    title,
                    self.config.audio_effect,
                    self.volume(),
                )?;
                Ok(Some(player))
            });
            match result {
                Ok(Some(player)) => {
                    self.player = Some(player);
                    self.online.report(self.text("正在播放", "Playing"), false);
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
        self.forget_failed_soda_matches();
        self.online.report(error.clone(), true);
        self.show_status(error, true);
        self.status_hidden_online = true;
    }

    pub(super) fn cancel_online_audio(&mut self) {
        if self.online.playback.is_some() && self.online.playing_source.is_some() {
            self.online.session.reset();
            self.online.backup_session.reset();
        }
        self.online.queue = None;
        self.online.playing_source = None;
        self.online.playing_cloud = None;
        self.online.playback = None;
        self.online.soda.playback_alternatives.clear();
        self.online.soda.queue = None;
        self.cancel_soda_match();
        self.online.lyrics = None;
        if let Some(stop) = self.online.stream_stop.take() {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(task) = self.online.lyric_task.take() {
            task.abort();
        }
    }

    pub(super) fn copy_online_proxy(&mut self) {
        use std::io::Write;

        #[cfg(windows)]
        let result = (|| {
            use std::process::{Command, Stdio};
            let mut child = Command::new("clip.exe").stdin(Stdio::piped()).spawn()?;
            let written = child
                .stdin
                .take()
                .unwrap()
                .write_all(self.online.text.as_bytes());
            let status = child.wait()?;
            written?;
            if !status.success() {
                return Err(std::io::Error::other("clip.exe failed"));
            }
            Ok(())
        })();
        #[cfg(not(windows))]
        let result = (|| {
            use base64::{Engine, engine::general_purpose::STANDARD};
            let mut output = std::io::stdout().lock();
            write!(
                output,
                "\x1b]52;c;{}\x07",
                STANDARD.encode(&self.online.text)
            )?;
            output.flush()
        })();
        if result.is_err() {
            self.online.report(
                self.text("无法复制代理地址", "Could not copy proxy address"),
                true,
            );
        }
    }

    fn open_local_directory(&mut self, path: PathBuf, back: bool) {
        match Online::local(path) {
            Ok(next) => {
                if back {
                    self.online.local_parents.pop();
                } else if let Some((directory, _)) = &self.online.local {
                    self.online.local_parents.push(directory.clone());
                }
                self.online.local = next.local;
                self.online.local_folder_count = next.local_folder_count;
                self.online.local_search = LocalSearch::default();
                self.online.tracks = next.tracks;
                self.online.selected = 0;
                self.online.result_offset = 0;
                self.clear_status();
            }
            Err(error) => self.show_status(error, true),
        }
    }

    pub(super) fn update_local_search(&mut self) {
        let needle = self.online.local_search.query.trim().to_lowercase();
        if needle.is_empty() {
            self.online.local_search.matches.clear();
            self.online.local_search.current = None;
            self.online.selected = self
                .online
                .local_search
                .origin
                .min(self.online.tracks.len().saturating_sub(1));
            return;
        }
        let matches: Vec<usize> = self
            .online
            .tracks
            .iter()
            .enumerate()
            .filter_map(|(i, track)| {
                let title = track.title.strip_prefix("📁 ").unwrap_or(&track.title);
                title.to_lowercase().contains(&needle).then_some(i)
            })
            .collect();
        if matches.is_empty() {
            self.online.local_search.matches = matches;
            self.online.local_search.current = None;
            return;
        }
        let pos = matches
            .iter()
            .position(|&index| index >= self.online.local_search.origin)
            .unwrap_or(0);
        self.online.selected = matches[pos];
        self.online.local_search.matches = matches;
        self.online.local_search.current = Some(pos);
    }

    fn step_local_search(&mut self, forward: bool) {
        let len = self.online.local_search.matches.len();
        if len == 0 {
            return;
        }
        let next = match self.online.local_search.current {
            Some(pos) if forward => (pos + 1) % len,
            Some(pos) => (pos + len - 1) % len,
            None => 0,
        };
        self.online.local_search.current = Some(next);
        self.online.selected = self.online.local_search.matches[next];
    }

    pub(super) fn online_key(&mut self, key: KeyEvent) {
        if self.online.local.is_some() && self.online.local_search.active {
            match key.code {
                KeyCode::Enter => {
                    self.online.local_search.active = false;
                }
                KeyCode::Esc => {
                    self.online.selected = self
                        .online
                        .local_search
                        .origin
                        .min(self.online.tracks.len().saturating_sub(1));
                    self.online.local_search = LocalSearch::default();
                }
                KeyCode::Down | KeyCode::Tab => self.step_local_search(true),
                KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.step_local_search(true);
                }
                KeyCode::Up | KeyCode::BackTab => self.step_local_search(false),
                KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.step_local_search(false);
                }
                _ => {
                    self.online
                        .local_search
                        .caret
                        .key(&mut self.online.local_search.query, key);
                    self.update_local_search();
                }
            }
            return;
        }
        if self.online.local.is_some() && key.kind == KeyEventKind::Press {
            match key.code {
                KeyCode::Char('/')
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    self.online.local_search = LocalSearch {
                        active: true,
                        origin: self.online.selected,
                        ..Default::default()
                    };
                    return;
                }
                KeyCode::Char('n')
                    if key.modifiers == KeyModifiers::NONE
                        && !self.online.local_search.matches.is_empty() =>
                {
                    self.step_local_search(true);
                    return;
                }
                KeyCode::Char('N')
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && !self.online.local_search.matches.is_empty() =>
                {
                    self.step_local_search(false);
                    return;
                }
                _ => {}
            }
        }
        if self.online.local.is_some()
            && key.modifiers == KeyModifiers::NONE
            && matches!(key.code, KeyCode::Esc | KeyCode::Backspace | KeyCode::Left)
        {
            if let Some(path) = self.online.local_parents.last().cloned() {
                self.open_local_directory(path, true);
            }
            return;
        }
        let local_seek = key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT)
            && matches!(
                key.code,
                KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l')
            );
        let half_page = self.track_half_page(key);
        if self.online.local.is_some()
            && !local_seek
            && half_page.is_none()
            && !matches!(
                key.code,
                KeyCode::Home
                    | KeyCode::End
                    | KeyCode::PageUp
                    | KeyCode::PageDown
                    | KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::Enter
                    | KeyCode::Char(
                        'j' | 'J'
                            | 'k'
                            | 'K'
                            | ' '
                            | '['
                            | ']'
                            | '+'
                            | '='
                            | '-'
                            | 's'
                            | 'S'
                            | 'o'
                            | 'O'
                            | 'e'
                            | 'E'
                            | 'm'
                            | 'M'
                            | 'q'
                            | 'Q'
                    )
            )
        {
            return;
        }
        if let Some(input) = self.online.input {
            let code =
                if input == OnlineInput::Proxy && matches!(key.code, KeyCode::Char('q' | 'Q')) {
                    if key.kind != KeyEventKind::Press {
                        return;
                    }
                    KeyCode::Esc
                } else {
                    key.code
                };
            match code {
                KeyCode::Enter
                    if input != OnlineInput::Proxy || key.kind == KeyEventKind::Press =>
                {
                    self.submit_online_input(input)
                }
                KeyCode::Char('j')
                    if input == OnlineInput::Proxy
                        && key.kind == KeyEventKind::Press
                        && key.modifiers == KeyModifiers::CONTROL =>
                {
                    self.submit_online_input(input)
                }
                KeyCode::Esc => {
                    self.online.input = None;
                    if input == OnlineInput::Proxy {
                        self.settings = Some(super::LAN_HTTP_SETTING);
                    }
                }
                _ if !matches!(
                    input,
                    OnlineInput::Delete(_)
                        | OnlineInput::DeleteCollection(_)
                        | OnlineInput::RemoveCollectionTrack(_, _)
                ) =>
                {
                    self.online.caret.key(&mut self.online.text, key)
                }
                _ => {}
            }
            return;
        }
        if let Some(row) = self.online.storage_row {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q' | 'Q') if key.kind == KeyEventKind::Press => {
                    self.online.storage_row = None;
                    self.settings = Some(super::DISCONNECT_SETTING + usize::from(self.connected));
                }
                KeyCode::Up | KeyCode::Char('k' | 'K') => {
                    self.online.storage_row = Some(row.saturating_sub(1));
                }
                KeyCode::Down | KeyCode::Char('j' | 'J') => {
                    self.online.storage_row = Some((row + 1).min(1));
                }
                KeyCode::Enter => self.choose_online_storage(row),
                _ => {}
            }
            return;
        }
        if matches!(key.code, KeyCode::Char('m' | 'M'))
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            if key.kind == KeyEventKind::Press {
                self.action(Action::ToggleMode);
            }
            return;
        }
        if matches!(key.code, KeyCode::Char('r' | 'R'))
            && key.kind == KeyEventKind::Press
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            self.online.refresh_cloud_status();
        }
        if self.soda_key(key) {
            return;
        }
        if let Some(delta) = half_page
            && !self.online.sources_open
            && match self.online.collections {
                Some(CollectionView::Tracks(_)) => true,
                Some(_) => false,
                None => self
                    .online
                    .discovery
                    .as_ref()
                    .is_none_or(|discovery| !discovery.choosing && !discovery.showing_artists()),
            }
        {
            self.move_online_selection(delta);
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Left | KeyCode::Char('h') => self.seek_relative(-5.0),
                KeyCode::Right | KeyCode::Char('l') => self.seek_relative(5.0),
                _ => {}
            }
            return;
        }
        if key.modifiers.contains(KeyModifiers::ALT) {
            match key.code {
                KeyCode::Up => self.action(Action::LyricsScroll(-1)),
                KeyCode::Down => self.action(Action::LyricsScroll(1)),
                KeyCode::Home => self.action(Action::FollowLyrics),
                _ => {}
            }
            return;
        }
        if self.discovery_key(key) {
            return;
        }
        match key.code {
            KeyCode::Char('z' | 'Z')
                if key.kind == KeyEventKind::Press && soda::Soda::available() =>
            {
                self.toggle_soda()
            }
            KeyCode::Esc if self.online.sources_open => self.action(Action::OnlineSources),
            KeyCode::Esc if self.online.collections.is_some() => self.back_online_collection(),
            KeyCode::Esc => self.discovery_back(),
            KeyCode::Char('v' | 'V') if key.kind == KeyEventKind::Press => self.toggle_discovery(),
            KeyCode::Char('r' | 'R') if self.online.discovery.is_some() => {
                if key.kind == KeyEventKind::Press
                    && let Some(index) = self
                        .online
                        .discovery
                        .as_ref()
                        .filter(|d| {
                            d.pending.is_none()
                                && self.online.collections.is_none()
                                && !self.online.sources_open
                        })
                        .and_then(|d| d.feed)
                {
                    if self.online.cloud_enabled()
                        && matches!(FEEDS.get(index), Some(Feed::Recommended))
                    {
                        if self.online.after_cloud_status.is_none() {
                            self.online.after_cloud_status =
                                Some(AfterCloudStatus::RefreshRecommendations);
                        }
                    } else if let Some((artist, _)) =
                        self.online.discovery.as_ref().and_then(|d| d.artist_open)
                    {
                        self.open_ranked_artist(artist);
                    } else {
                        self.open_discovery_feed(index);
                    }
                }
            }
            KeyCode::Char('b' | 'B') => self.action(Action::OnlineCollections),
            KeyCode::Char('a' | 'A') => self.action(Action::OnlineFavorite),
            KeyCode::Char('n' | 'N')
                if self.online.discovery.is_some()
                    && self.online.collections.is_none()
                    && !self.online.sources_open =>
            {
                self.more_recommendations();
            }
            KeyCode::Char('n' | 'N') if self.online.collections.is_some() => {
                self.action(Action::OnlineCreateCollection)
            }
            KeyCode::Delete | KeyCode::Char('d' | 'D')
                if key.kind == KeyEventKind::Press
                    && matches!(
                        self.online.collections,
                        Some(CollectionView::List | CollectionView::Tracks(_))
                    ) =>
            {
                self.action(Action::OnlineDeleteCollectionEntry)
            }
            KeyCode::Char('g' | 'G') if key.kind == crossterm::event::KeyEventKind::Press => {
                self.action(Action::OnlineDownload)
            }
            KeyCode::Enter
                if matches!(
                    self.online.collections,
                    Some(CollectionView::List | CollectionView::Pick)
                ) && key.kind == crossterm::event::KeyEventKind::Press =>
            {
                self.choose_online_collection(self.online.collection_selected);
            }
            KeyCode::Char('/') => self.action(Action::OnlineSearch),
            KeyCode::Char('y' | 'Y') if key.kind == KeyEventKind::Press => {
                self.action(Action::OnlineCloud)
            }
            KeyCode::Char('i' | 'I') => self.action(Action::OnlineImport),
            KeyCode::Char('f' | 'F') => self.action(Action::OnlineSources),
            KeyCode::Char('s' | 'S') => self.action(Action::Stop),
            KeyCode::Char('h' | 'H')
                if self.online.sources_open && key.kind == KeyEventKind::Press =>
            {
                self.action(Action::OnlineProbe)
            }
            KeyCode::Char('l' | 'L')
                if self.online.sources_open && key.kind == KeyEventKind::Press =>
            {
                self.action(Action::OnlineQuality)
            }
            KeyCode::Char('w' | 'W')
                if self.online.sources_open && key.kind == KeyEventKind::Press =>
            {
                self.action(Action::OnlineBackup)
            }
            KeyCode::Char('c' | 'C') if self.online.sources_open => {
                self.action(Action::OnlineRename)
            }
            KeyCode::Char('u' | 'U') if self.online.sources_open => self.action(Action::OnlineEdit),
            KeyCode::Char('d' | 'D')
                if self.online.sources_open
                    && key.kind == crossterm::event::KeyEventKind::Press =>
            {
                self.action(Action::OnlineDelete)
            }
            KeyCode::Char('x' | 'X') if self.online.sources_open => {
                self.action(Action::OnlineDisable)
            }
            KeyCode::Char('p' | 'P') => self.action(Action::Settings),
            KeyCode::Char('?') | KeyCode::F(1) => self.action(Action::Help),
            KeyCode::Char('t' | 'T') => self.cycle_online_platform(),
            KeyCode::Char('r' | 'R')
                if self.online.discovery.is_none() && !self.online.query.is_empty() =>
            {
                self.search_online(self.online.query.clone())
            }
            KeyCode::Home => self.move_online_selection(isize::MIN),
            KeyCode::End => self.move_online_selection(isize::MAX),
            KeyCode::PageUp => self.move_online_selection(-10),
            KeyCode::PageDown => self.move_online_selection(10),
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
            KeyCode::Enter
                if self.online.collections.is_none()
                    && self
                        .online
                        .discovery
                        .as_ref()
                        .is_some_and(Discovery::showing_artists) =>
            {
                self.open_ranked_artist(self.online.selected);
            }
            KeyCode::Enter => self.select_online_track(self.online.selected),
            KeyCode::Char(' ') => self.action(Action::Pause),
            KeyCode::Char('[') if key.kind == crossterm::event::KeyEventKind::Press => {
                self.action(Action::PreviousTrack)
            }
            KeyCode::Char(']') if key.kind == crossterm::event::KeyEventKind::Press => {
                self.action(Action::NextTrack)
            }
            KeyCode::Char('+') | KeyCode::Char('=') => self.action(Action::Volume(5)),
            KeyCode::Char('-') => self.action(Action::Volume(-5)),
            KeyCode::Char('o' | 'O') if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.action(Action::CycleModeBack)
            }
            KeyCode::Char('o' | 'O') => self.action(Action::CycleMode),
            KeyCode::Char('e' | 'E') if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.action(Action::CycleEffectBack)
            }
            KeyCode::Char('e' | 'E') => self.action(Action::CycleEffect),
            KeyCode::Char('q' | 'Q') if key.kind == KeyEventKind::Press => self.quit = true,
            _ => {}
        }
    }

    pub(super) fn toggle_online_sources(&mut self) {
        if self.online.cloud_enabled() {
            self.online_input(OnlineInput::Cloud);
            return;
        }
        self.online.sources_open = !self.online.sources_open;
        self.online.collections = None;
        self.online.pending_favorite = None;
        self.online.favorite_from = None;
    }

    pub(super) fn move_online_selection(&mut self, delta: isize) {
        let (selected, len) = if self.online.sources_open {
            (
                &mut self.online.source_selected,
                self.config.online_sources.len(),
            )
        } else {
            match self.online.collections {
                Some(CollectionView::List | CollectionView::Pick) => (
                    &mut self.online.collection_selected,
                    self.config.online_collections.len(),
                ),
                Some(CollectionView::Tracks(index)) => (
                    &mut self.online.selected,
                    self.config
                        .online_collections
                        .get(index)
                        .map_or(0, |collection| collection.tracks.len()),
                ),
                None => match &mut self.online.discovery {
                    Some(d) if d.showing_artists() => (&mut self.online.selected, d.artists.len()),
                    Some(d) => (&mut self.online.selected, d.tracks.len()),
                    None => (&mut self.online.selected, self.online.tracks.len()),
                },
            }
        };
        *selected = selected
            .saturating_add_signed(delta)
            .min(len.saturating_sub(1));
    }
}

const MAX_LOCAL_LYRIC_BYTES: u64 = 1024 * 1024;

fn find_local_lyrics(audio: &std::path::Path) -> Option<PathBuf> {
    let exact = audio.with_extension("lrc");
    if exact.is_file() {
        return Some(exact);
    }
    let stem = audio.file_stem()?;
    let parent = audio
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let mut matches: Vec<PathBuf> = std::fs::read_dir(parent)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.is_file()
                && path.file_stem() == Some(stem)
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("lrc"))
        })
        .collect();
    matches.sort_unstable();
    matches.into_iter().next()
}

fn read_local_lyrics(audio: &std::path::Path) -> Option<String> {
    use std::io::Read;

    let path = find_local_lyrics(audio)?;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_LOCAL_LYRIC_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(decode_lyric_bytes(&bytes))
}

fn decode_lyric_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_be_bytes)
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_status_updates_name_and_platform_without_restarting() {
        let config = crate::config::Config {
            start_online: true,
            online_cloud_server: Some("http://127.0.0.1:1".into()),
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        app.online.platform = Some("kw");
        app.online.cloud_name = Some("Old source".into());
        let (tx, rx) = mpsc::channel();
        app.online.cloud_status = Some(rx);
        tx.send(Ok(Status {
            source: Some("New source".into()),
            capabilities: serde_json::json!({"wy":{"actions":["musicUrl"]}}),
        }))
        .unwrap();

        app.online_replies();

        assert_eq!(app.online.cloud_name.as_deref(), Some("New source"));
        assert!(app.online.platform.is_none());
        assert_eq!(app.online.platforms().collect::<Vec<_>>(), vec!["wy"]);
    }

    #[test]
    fn cloud_recommendation_refresh_waits_for_source_status() {
        let config = crate::config::Config {
            start_online: true,
            online_cloud_server: Some("http://127.0.0.1:1".into()),
            last_discovery_feed: Some(Feed::Recommended.key().into()),
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        let index = FEEDS
            .iter()
            .position(|feed| matches!(feed, Feed::Recommended))
            .unwrap();
        app.online.discovery = Some(Discovery {
            feed: Some(index),
            resolved: Some(Feed::Recommended),
            ..Discovery::default()
        });
        let (tx, rx) = mpsc::channel();
        app.online.cloud_status = Some(rx);

        app.online_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        assert!(app.online.discovery.as_ref().unwrap().pending.is_none());
        assert!(matches!(
            app.online.after_cloud_status,
            Some(AfterCloudStatus::RefreshRecommendations)
        ));

        tx.send(Ok(Status {
            source: Some("New source".into()),
            capabilities: serde_json::json!({"wy":{"actions":["musicUrl"]}}),
        }))
        .unwrap();
        app.online_replies();

        assert_eq!(app.online.platforms().collect::<Vec<_>>(), vec!["wy"]);
        assert_eq!(app.online.discovery.as_ref().unwrap().cursor, index);
        assert!(app.online.after_cloud_status.is_none());
    }

    #[test]
    fn cloud_address_can_be_cleared_without_changing_local_proxy_settings() {
        let directory = tempfile::tempdir().unwrap();
        let config = crate::config::Config {
            start_online: true,
            online_proxy: Some("http://127.0.0.1:17890".into()),
            path_override: Some(directory.path().join("config.toml")),
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        app.online_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(app.online.input == Some(OnlineInput::Cloud));
        app.online.text = "http://127.0.0.1:1".into();
        app.online_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.online.cloud_enabled());
        assert_eq!(
            app.config.online_cloud_server.as_deref(),
            Some("http://127.0.0.1:1")
        );

        app.online_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        app.online.text.clear();
        app.online_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.online.cloud_enabled());
        assert_eq!(app.config.online_cloud_server, None);
        assert_eq!(
            app.config.active_online_proxy().as_deref(),
            Some("http://127.0.0.1:17890")
        );
    }

    #[test]
    fn discovery_refresh_retries_a_failed_category_save() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        std::fs::create_dir(&path).unwrap();
        let config = crate::config::Config {
            start_online: true,
            online_proxy: Some("127.0.0.1:1".parse().unwrap()),
            last_discovery_feed: Some(Feed::Kuwo.key().into()),
            path_override: Some(path.clone()),
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        let press = |app: &mut App, code| app.online_key(KeyEvent::new(code, KeyModifiers::NONE));
        press(&mut app, KeyCode::Char('v'));
        press(&mut app, KeyCode::Right);
        assert_eq!(
            app.config.last_discovery_feed.as_deref(),
            Some(Feed::Kuwo.key())
        );
        assert!(app.online.error_until.is_some());
        assert!(matches!(
            app.online.discovery.as_ref().unwrap().resolved,
            Some(Feed::NetEase)
        ));

        std::fs::remove_dir(&path).unwrap();
        app.online.discovery.as_mut().unwrap().pending = None;
        press(&mut app, KeyCode::Char('r'));
        let config: crate::config::Config =
            toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(
            config.last_discovery_feed.as_deref(),
            Some(Feed::NetEase.key())
        );
    }

    #[test]
    fn discovery_reopens_the_saved_category_after_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let config = crate::config::Config {
            start_online: true,
            online_proxy: Some("127.0.0.1:1".parse().unwrap()),
            path_override: Some(path.clone()),
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        let press = |app: &mut App, code| app.online_key(KeyEvent::new(code, KeyModifiers::NONE));
        press(&mut app, KeyCode::Char('v'));
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Right);
        let mut config: crate::config::Config =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        config.path_override = Some(path);
        let mut restarted = App::with_config(config, String::new(), false);
        press(&mut restarted, KeyCode::Char('v'));
        assert!(matches!(
            restarted.online.discovery.unwrap().resolved,
            Some(Feed::Artists)
        ));
    }

    #[test]
    fn download_progress_shows_speed_and_percentage_on_a_small_terminal() {
        let config = crate::config::Config {
            start_online: true,
            english: true,
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        let progress = Arc::new(Mutex::new(storage::DownloadProgress {
            written: 512,
            total: Some(1024),
            bytes_per_second: 12_300.0,
            last_write: Some(std::time::Instant::now()),
        }));
        app.online.download_progress = Some(progress.clone());
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(36, 20)).unwrap();
        let render =
            |app: &mut App, terminal: &mut ratatui::Terminal<ratatui::backend::TestBackend>| {
                terminal.draw(|frame| crate::ui::draw(frame, app)).unwrap();
                let buffer = terminal.backend().buffer();
                (0..36).map(|x| buffer[(x, 3)].symbol()).collect::<String>()
            };
        let status = render(&mut app, &mut terminal);
        assert!(status.contains("Downloading 12.3 KB/s"));
        assert!(status.contains("50%"));
        {
            let mut progress = progress.lock().unwrap();
            progress.total = None;
            progress.last_write = None;
        }
        let status = render(&mut app, &mut terminal);
        assert!(status.contains("Downloading 0.0 KB/s"));
        assert!(!status.contains('%'));
    }

    #[test]
    fn discovery_navigation_preserves_both_views() {
        let directory = tempfile::tempdir().unwrap();
        let config = crate::config::Config {
            start_online: true,
            path_override: Some(directory.path().join("config.toml")),
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        let track = |title: String| {
            serde_json::from_value::<Track>(serde_json::json!({
                "platform": "wy", "title": title, "artist": "", "album": "", "info": "null"
            }))
            .unwrap()
        };
        app.online.tracks = (0..50)
            .map(|index| track(format!("Search {index}")))
            .collect();
        app.online.selected = 17;
        app.online.result_offset = 12;
        let press = |app: &mut App, code| app.online_key(KeyEvent::new(code, KeyModifiers::NONE));

        app.online.previous_discovery = Some((
            Discovery {
                cursor: 0,
                choosing: false,
                feed: Some(0),
                resolved: Some(Feed::Kuwo),
                tracks: Arc::default(),
                pending: None,
                recommendation: None,
                cloud_next: None,
                artists: Vec::new(),
                artist_open: None,
                search_selection: (0, 0),
            },
            0,
            0,
        ));
        press(&mut app, KeyCode::Char('v'));
        press(&mut app, KeyCode::Right);
        let discovery = app.online.discovery.as_mut().unwrap();
        assert_eq!(discovery.cursor, 1);
        assert!(!discovery.choosing);
        assert_eq!(discovery.feed, Some(1));
        let (tx, rx) = mpsc::channel();
        discovery.pending = Some(rx);
        tx.send(Ok(DiscoveryReply::Tracks(vec![
            track("Chart track".into()),
            track("Second track".into()),
        ])))
        .unwrap();
        app.discovery_reply();
        assert_eq!(app.online_result_tracks()[0].title, "Chart track");
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(36, 20)).unwrap();
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        let selectors: Vec<_> = app
            .hits
            .iter()
            .filter_map(|(rect, action)| matches!(action, Action::OnlineFeed(_)).then_some(*rect))
            .collect();
        assert_eq!(selectors.len(), FEEDS.len());
        let track_row = app
            .hits
            .iter()
            .find_map(|(rect, action)| matches!(action, Action::OnlineTrack(0)).then_some(*rect))
            .unwrap();
        assert!(
            selectors
                .iter()
                .all(|selector| selector.bottom() <= track_row.y)
        );

        press(&mut app, KeyCode::Char('f'));
        assert!(app.online.sources_open);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.online_result_tracks()[0].title, "Chart track");
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.online.selected, 1);
        press(&mut app, KeyCode::Esc);
        assert!(app.online.discovery.is_none());
        assert_eq!((app.online.selected, app.online.result_offset), (17, 12));
        assert_eq!(
            app.online_result_tracks()[app.online.selected].title,
            "Search 17"
        );
        press(&mut app, KeyCode::Char('v'));
        assert_eq!(
            app.online_result_tracks()[app.online.selected].title,
            "Second track"
        );
        let discovery = app.online.discovery.as_mut().unwrap();
        let state = Recommendation::new(std::iter::empty(), vec!["wy"]);
        let (tx, rx) = mpsc::channel();
        discovery.pending = Some(rx);
        tx.send(Ok(DiscoveryReply::Recommended(
            vec![track("More".into())],
            state,
        )))
        .unwrap();
        app.discovery_reply();
        assert_eq!(app.online.selected, 1);
        assert_eq!(app.online_result_tracks()[2].title, "More");

        press(&mut app, KeyCode::Right);
        let discovery = app.online.discovery.as_mut().unwrap();
        assert!(discovery.showing_artists());
        discovery.pending = None;
        discovery.artists = vec![RankedArtist {
            id: 1,
            name: "Singer".into(),
        }];
        press(&mut app, KeyCode::Enter);
        let discovery = app.online.discovery.as_mut().unwrap();
        let (tx, rx) = mpsc::channel();
        discovery.pending = Some(rx);
        tx.send(Ok(DiscoveryReply::Tracks(vec![
            track("First artist track".into()),
            track("Second artist track".into()),
        ])))
        .unwrap();

        app.action(Action::OnlineFeed(1));
        assert_eq!(
            app.online_result_tracks()[app.online.selected].title,
            "Second track"
        );
        press(&mut app, KeyCode::Char('l'));
        assert_eq!(
            app.online.discovery.as_ref().unwrap().artist_open,
            Some((0, 0))
        );
        app.discovery_reply();
        press(&mut app, KeyCode::Char('j'));
        app.action(Action::OnlineFeed(1));
        press(&mut app, KeyCode::Right);
        assert_eq!(
            app.online_result_tracks()[app.online.selected].title,
            "Second artist track"
        );
        press(&mut app, KeyCode::Esc);
        assert!(app.online.discovery.as_ref().unwrap().showing_artists());
        assert_eq!(app.online.selected, 0);
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        assert!(
            app.hits
                .iter()
                .any(|(_, action)| matches!(action, Action::OnlineArtist(0)))
        );
    }

    #[test]
    fn switches_modes_without_resetting_nas_session_or_audio() {
        let dir = tempfile::tempdir().unwrap();
        let config = crate::config::Config {
            path_override: Some(dir.path().join("config.toml")),
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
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

    #[test]
    fn failed_source_save_keeps_existing_sources_and_active_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let original_path = dir.path().join("original.js");
        let replacement_path = dir.path().join("replacement.js");
        let config_path = dir.path().join("config.toml");
        std::fs::create_dir(&config_path).unwrap();
        std::fs::write(&original_path, "/** @name Original */").unwrap();
        std::fs::write(&replacement_path, "/** @name Replacement */").unwrap();
        let original = Source::import(original_path.to_string_lossy().into_owned(), None).unwrap();
        let replacement =
            Source::import(replacement_path.to_string_lossy().into_owned(), None).unwrap();
        let config = crate::config::Config {
            online_sources: vec![original],
            start_online: true,
            path_override: Some(config_path),
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        app.config.online_source = Some(0);
        let capabilities = serde_json::json!({"kw":{"actions":["musicUrl"]}});
        app.online.capabilities = capabilities.clone();

        for index in [None, Some(0)] {
            let (tx, rx) = mpsc::channel();
            tx.send(Ok((index, replacement.clone()))).unwrap();
            app.online.import = Some(rx);
            app.online_replies();
            assert!(app.online.error_until.is_some());
            assert_eq!(app.config.online_sources.len(), 1);
            assert_eq!(app.config.online_sources[0].name, "Original");
            assert_eq!(app.config.online_source, Some(0));
            assert_eq!(app.online.capabilities, capabilities);
        }
    }

    #[test]
    fn duplicate_source_import_skips_existing_origin_and_identical_script() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("first.js");
        let copy = dir.path().join("copy.js");
        let config_path = dir.path().join("config.toml");
        std::fs::write(&original, "/** @name Example */\n// Script\n").unwrap();
        std::fs::write(&copy, "\u{feff}/** @name Example */\r\n// Script\r\n").unwrap();
        let origin = original.to_string_lossy().into_owned();
        let saved = Source::import(origin.clone(), None).unwrap();
        let config = crate::config::Config {
            online_sources: vec![saved],
            path_override: Some(config_path.clone()),
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        app.config.online_source = Some(0);

        app.online.text = origin;
        app.submit_online_input(OnlineInput::Import);
        assert!(app.online.import.is_none());
        assert_eq!(app.online.message, "音源已存在");

        let source = Source::import(copy.to_string_lossy().into_owned(), None).unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(Ok((None, source))).unwrap();
        app.online.import = Some(rx);
        app.online_replies();
        assert_eq!(app.online.message, "音源已存在");
        assert_eq!(app.config.online_sources.len(), 1);
        assert_eq!(app.config.online_source, Some(0));
        assert!(!config_path.exists());
    }

    #[test]
    fn edits_and_deletes_saved_sources_without_changing_the_other_active_source() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("source.js");
        std::fs::write(&file, "/** @name Original */").unwrap();
        let origin = file.to_string_lossy().into_owned();
        let source = Source::import(origin.clone(), None).unwrap();
        let config = crate::config::Config {
            online_sources: vec![source.clone(), source],
            path_override: Some(dir.path().join("config.toml")),
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        app.config.online_source = Some(1);

        app.online_input(OnlineInput::Rename(0));
        app.online.text = "Renamed".into();
        app.submit_online_input(OnlineInput::Rename(0));
        assert_eq!(app.config.online_sources[0].name, "Renamed");

        std::fs::write(&file, "/** @name Replacement */").unwrap();
        app.online_input(OnlineInput::Edit(0));
        assert_eq!(app.online.text, origin);
        app.submit_online_input(OnlineInput::Edit(0));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while app.online.import.is_some() {
            app.online_replies();
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(app.config.online_sources[0].name, "Replacement");

        app.online_input(OnlineInput::Delete(0));
        assert_eq!(app.config.online_sources.len(), 2);
        app.submit_online_input(OnlineInput::Delete(0));
        assert_eq!(app.config.online_sources.len(), 1);
        assert_eq!(app.config.online_sources[0].name, "Original");
        assert_eq!(app.config.online_source, Some(0));

        app.online_input(OnlineInput::Delete(0));
        app.submit_online_input(OnlineInput::Delete(0));
        assert!(app.config.online_sources.is_empty());
        assert_eq!(app.config.online_source, None);
    }

    #[test]
    fn reopening_restores_the_last_mode_from_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let config: crate::config::Config = toml::from_str("").unwrap();
        let mut app = App::with_config(config, String::new(), false);
        assert!(!app.online.visible);
        for visible in [true, false] {
            app.config.path_override = Some(path.clone());
            app.show_online(visible);
            let saved = std::fs::read_to_string(&path).unwrap();
            app = App::with_config(toml::from_str(&saved).unwrap(), String::new(), false);
            assert_eq!(app.online.visible, visible);
        }
    }

    #[test]
    fn selecting_and_skipping_tracks_replaces_pending_source_requests() {
        let mut app = App::with_config(crate::config::Config::default(), String::new(), false);
        let source: Source = serde_json::from_value(serde_json::json!({
            "name":"Fixture", "author":"", "version":"1", "origin":"", "code":""
        }))
        .unwrap();
        app.config.online_sources.push(source);
        app.config.online_source = Some(0);
        app.online.capabilities = serde_json::json!({"kw":{"actions":["musicUrl"]}});
        app.online.visible = true;
        app.online.tracks = ["First", "Second", "Third"]
            .map(|title| {
                let mut track = Track::local(title.into());
                track.platform = "kw".into();
                track
            })
            .into();

        app.select_online_track(0);
        let (first, rx) = mpsc::channel();
        app.online.playback = Some(rx);
        app.select_online_track(1);
        assert!(first.send(Err("Late failure".into())).is_err());
        assert_eq!(app.audio_loading.as_deref(), Some("Second"));

        let (second, rx) = mpsc::channel();
        app.online.playback = Some(rx);
        app.advance_online(true, false);
        assert!(second.send(Err("Late failure".into())).is_err());
        assert_eq!(app.online.selected, 2);
        assert_eq!(app.audio_loading.as_deref(), Some("Third"));

        let (third, rx) = mpsc::channel();
        app.online.playback = Some(rx);
        app.disable_online_source();
        assert!(third.send(Err("Late failure".into())).is_err());
        assert!(app.audio_loading.is_none());
    }

    #[test]
    fn online_lyrics_sync_and_seek_use_online_playback_and_stop_clears_media() {
        let config = crate::config::Config {
            start_online: true,
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        let (mut player, _) = crate::player::Player::volume_probe(100);
        player.timeline.position = 3.0;
        app.player = Some(player);
        app.online.queue = Some(OnlineQueue {
            tracks: Arc::default(),
            index: 0,
            history: Vec::new(),
            local_files: None,
        });
        app.media.artist = "Fixture artist".into();
        app.media.lyrics = vec!["First".into(), "Second".into()];
        app.media.times = vec![Some(0.0), Some(2.0)];
        assert_eq!(app.active_lyric(), Some(1));

        app.action(Action::LyricLine(1));
        assert!(app.footer_messages().2.is_some());
        app.action(Action::Stop);
        assert!(app.media.artist.is_empty());
        assert!(app.media.lyrics.is_empty());
        assert_eq!(app.active_lyric(), None);
        assert!(!app.connected);
    }

    #[test]
    fn online_favorite_cancel_preserves_selection_and_origin_view() {
        let dir = tempfile::tempdir().unwrap();
        let track = |id: &str| -> Track {
            serde_json::from_value(serde_json::json!({
                "platform": "kw",
                "title": format!("Track {id}"),
                "artist": "Artist",
                "album": "Album",
                "info": format!("{{\"songmid\":\"{id}\"}}")
            }))
            .unwrap()
        };
        let config = crate::config::Config {
            start_online: true,
            path_override: Some(dir.path().join("config.toml")),
            online_collections: vec![
                Collection {
                    name: "First".into(),
                    tracks: vec![track("1"), track("2")],
                },
                Collection {
                    name: "Second".into(),
                    tracks: Vec::new(),
                },
            ],
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        app.online.tracks = Arc::from(vec![track("1"), track("2"), track("3")]);
        app.online.selected = 2;

        app.pick_online_collection();
        assert!(matches!(app.online.collections, Some(CollectionView::Pick)));
        app.back_online_collection();
        assert!(app.online.collections.is_none());
        assert_eq!(app.online.selected, 2);

        app.online.collections = Some(CollectionView::Tracks(0));
        app.online.selected = 1;
        app.pick_online_collection();
        app.back_online_collection();
        assert!(matches!(
            app.online.collections,
            Some(CollectionView::Tracks(0))
        ));
        assert_eq!(app.online.selected, 1);

        app.pick_online_collection();
        app.choose_online_collection(1);
        assert!(matches!(
            app.online.collections,
            Some(CollectionView::Tracks(0))
        ));
        assert_eq!(app.online.selected, 1);
        assert_eq!(app.config.online_collections[1].tracks.len(), 1);
    }
    #[test]
    fn collection_deletion_confirms_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let track: Track = serde_json::from_value(serde_json::json!({
            "platform": "kw", "title": "Track", "artist": "Artist", "album": "Album", "info": "{}"
        }))
        .unwrap();
        let config = crate::config::Config {
            start_online: true,
            path_override: Some(dir.path().join("config.toml")),
            online_collections: vec![Collection {
                name: "First".into(),
                tracks: vec![track],
            }],
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        app.online.collections = Some(CollectionView::Tracks(0));
        app.online_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        assert!(matches!(
            app.online.input,
            Some(OnlineInput::RemoveCollectionTrack(0, 0))
        ));
        app.online_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.config.online_collections[0].tracks.len(), 1);
        app.online_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
        app.online_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.config.online_collections[0].tracks.is_empty());
        app.online.collections = Some(CollectionView::List);
        app.online_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        assert!(matches!(
            app.online.input,
            Some(OnlineInput::DeleteCollection(0))
        ));
        app.online_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.config.online_collections.is_empty());
        let saved = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(!saved.contains("First"));
    }

    #[test]
    fn collection_deletion_rolls_back_on_save_failure_and_accepts_empty_title() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "file").unwrap();
        let track: Track = serde_json::from_value(serde_json::json!({
            "platform": "kw", "title": "", "artist": "Artist", "album": "Album", "info": "{}"
        }))
        .unwrap();
        let config = crate::config::Config {
            start_online: true,
            path_override: Some(blocker.join("config.toml")),
            online_collections: vec![Collection {
                name: "First".into(),
                tracks: vec![track],
            }],
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        app.online.collections = Some(CollectionView::Tracks(0));
        app.online_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        app.online_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.online.input.is_none());
        assert!(app.online.error_until.is_some());
        assert_eq!(app.config.online_collections[0].tracks.len(), 1);
        app.online.collections = Some(CollectionView::List);
        app.online_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        app.online_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.config.online_collections.len(), 1);
        assert_eq!(app.config.online_collections[0].tracks.len(), 1);
        app.config.path_override = Some(dir.path().join("config.toml"));
        app.online.collections = Some(CollectionView::Tracks(0));
        app.online_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        app.online_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.config.online_collections[0].tracks.is_empty());
    }
}
