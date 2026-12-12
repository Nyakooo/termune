use super::{App, OnlineQueue, Track, job, poll};
use crate::online::{
    self, PLATFORMS,
    cloud::{Call, Cloud},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::SystemTime,
};
use termune::Result;

// The channel ID is the cache key, so entries can be added, removed, or reordered.
pub(crate) const CATEGORIES: &[(u16, &str, &str)] = &[
    (0, "每日推荐", "Daily"),
    (14, "流行", "Pop"),
    (8, "华语", "Mandarin"),
    (9, "欧美", "Western"),
    (20, "国风", "Chinese style"),
    (18, "民谣", "Folk"),
    (15, "摇滚", "Rock"),
    (38, "说唱", "Rap"),
    (16, "电子", "Electronic"),
    (19, "R&B", "R&B"),
    (69, "治愈", "Chill"),
    (45, "睡前", "Sleep"),
    (40, "学习", "Study"),
];

#[derive(Serialize, Deserialize)]
pub(crate) struct Playlist {
    pub id: String,
    pub title: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Song {
    pub title: String,
    pub artists: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Cached<T> {
    pub updated: SystemTime,
    pub entries: Vec<T>,
}

#[derive(Default)]
pub(crate) struct CategoryView {
    pub selected: usize,
    pub offset: usize,
    pub opened: Option<String>,
    pub playlists: Option<Cached<Playlist>>,
    pub detail: HashMap<String, DetailView>,
    pending: super::Job<Cached<Playlist>>,
    pub error: Option<String>,
}

#[derive(Default)]
pub(crate) struct DetailView {
    pub selected: usize,
    pub offset: usize,
    pub songs: Option<Cached<Song>>,
    pub matches: HashMap<usize, Vec<Track>>,
    pending: super::Job<Cached<Song>>,
    pub error: Option<String>,
}

#[derive(Default)]
pub(crate) struct Soda {
    pub visible: bool,
    pub category: usize,
    pub views: HashMap<usize, CategoryView>,
    matching: super::Job<Vec<Track>>,
    pub(in crate::app) playback_alternatives: VecDeque<Track>,
    match_target: Option<SodaRequest>,
    pub(super) queue: Option<SodaQueue>,
}

#[derive(Clone)]
pub(super) struct SodaQueue {
    category: usize,
    playlist: String,
    songs: Arc<[Song]>,
    index: usize,
    history: Vec<usize>,
}

struct SodaRequest {
    queue: SodaQueue,
    follow_selection: bool,
}

impl Soda {
    pub(super) fn pending_queue(&self) -> Option<&SodaQueue> {
        self.match_target.as_ref().map(|target| &target.queue)
    }

    pub(crate) fn available() -> bool {
        cfg!(feature = "soda") && !CATEGORIES.is_empty()
    }

    pub fn selected_song(&self) -> Option<&Song> {
        let view = self.views.get(&self.category)?;
        let detail = view.detail.get(view.opened.as_ref()?)?;
        detail.songs.as_ref()?.entries.get(detail.selected)
    }
}

impl CategoryView {
    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }
}
impl DetailView {
    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }
}

enum SodaPage<'a> {
    Playlists(u16),
    Playlist { id: &'a str, cursor: &'a str },
}

fn data(cloud: Option<&Cloud>, proxy: Option<&str>, page: SodaPage<'_>) -> Result<Value> {
    let data = if let Some(cloud) = cloud {
        let call = match page {
            SodaPage::Playlists(channel) => Call::SodaPlaylists { channel },
            SodaPage::Playlist { id, cursor } => Call::SodaPlaylist {
                playlist_id: id.into(),
                cursor: cursor.into(),
            },
        };
        cloud.call(call).map_err(|error| {
            if error == "未知云端音源操作" {
                "云端服务版本不支持汽水，请更新洛雪云端服务".into()
            } else {
                error
            }
        })?
    } else {
        let (path, body) = match page {
            SodaPage::Playlists(channel) => (
                "/luna/discover/mix",
                json!({"block_type":"discover_playlist","sub_channel_id":channel,"count":20}),
            ),
            SodaPage::Playlist { id, cursor } => (
                "/luna/playlist/detail",
                json!({"playlist_id":id,"count":30,"cursor":cursor}),
            ),
        };
        local_data(path, body, proxy)?
    };
    if data["status_code"].as_i64().unwrap_or_default() != 0 {
        return Err("汽水音乐没有返回推荐数据".into());
    }
    Ok(data)
}

fn local_data(path: &str, body: Value, proxy: Option<&str>) -> Result<Value> {
    let response = online::http(true, proxy)?
        .post(format!("https://beta-luna.douyin.com{path}"))
        .header("User-Agent", "Luna/19.1.0 Android")
        .json(&body)
        .send()
        .map_err(termune::network_error)?;
    termune::response_json(response)
}

fn valid_playlist_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn playlists(channel: u16, cloud: Option<&Cloud>, proxy: Option<&str>) -> Result<Vec<Playlist>> {
    let data = data(cloud, proxy, SodaPage::Playlists(channel))?;
    let mut seen = std::collections::HashSet::new();
    let mut playlists = Vec::new();
    for block in data["inner_block"].as_array().into_iter().flatten() {
        for resource in block["resources"].as_array().into_iter().flatten() {
            let entity = resource
                .pointer("/entity/playlist")
                .unwrap_or(&resource["playlist"]);
            if let (Some(id), Some(title)) = (entity["id"].as_str(), entity["title"].as_str())
                && valid_playlist_id(id)
                && !title.trim().is_empty()
                && seen.insert(id)
            {
                playlists.push(Playlist {
                    id: id.into(),
                    title: title.into(),
                });
            }
        }
    }
    Ok(playlists)
}

fn songs(id: &str, cloud: Option<&Cloud>, proxy: Option<&str>) -> Result<Vec<Song>> {
    let mut cursor = String::new();
    let mut seen = std::collections::HashSet::new();
    let mut songs = Vec::new();
    loop {
        let data = data(
            cloud,
            proxy,
            SodaPage::Playlist {
                id,
                cursor: &cursor,
            },
        )?;
        let Some(resources) = data["media_resources"].as_array() else {
            return Err("汽水音乐没有返回歌单曲目".into());
        };
        if data["playlist"]["id"].as_str() != Some(id) {
            return Err("汽水音乐返回了其他歌单".into());
        }
        songs.extend(resources.iter().filter_map(|row| {
            let track = row
                .pointer("/entity/track_wrapper/track")
                .or_else(|| row.pointer("/entity/track"))
                .unwrap_or(&row["track"]);
            let title = track["name"]
                .as_str()
                .or_else(|| track["title"].as_str())?
                .to_owned();
            let artists = track["artists"]
                .as_array()?
                .iter()
                .filter_map(|artist| artist["name"].as_str())
                .filter(|name| !normalize(name).is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            (!normalize(&title).is_empty() && !artists.is_empty())
                .then_some(Song { title, artists })
        }));
        let Some(next) = next_playlist_cursor(&data, &mut seen)? else {
            return Ok(songs);
        };
        cursor = next;
    }
}

fn next_playlist_cursor(
    data: &Value,
    seen: &mut std::collections::HashSet<String>,
) -> Result<Option<String>> {
    if data["has_more"].as_bool() != Some(true) {
        return Ok(None);
    }
    let next = data["next_cursor"]
        .as_str()
        .filter(|value| !value.is_empty());
    match next {
        Some(next) if seen.len() < 100 && seen.insert(next.to_owned()) => Ok(Some(next.to_owned())),
        _ => Err("汽水歌单分页中断，请重试".into()),
    }
}

fn cached_job<T: Serialize + Send + 'static>(
    path: Option<PathBuf>,
    fetch: impl FnOnce() -> Result<Vec<T>> + Send + 'static,
) -> super::Job<Cached<T>> {
    job(move || {
        let entries = fetch()?;
        if entries.is_empty() {
            return Err("汽水音乐返回了空列表".into());
        }
        let cached = Cached {
            updated: SystemTime::now(),
            entries,
        };
        if let Some(path) = path
            && let Some(dir) = path.parent()
            && std::fs::create_dir_all(dir).is_ok()
            && let Ok(mut file) = tempfile::NamedTempFile::new_in(dir)
            && serde_json::to_writer(file.as_file_mut(), &cached).is_ok()
        {
            let _ = file.persist(path);
        }
        Ok(cached)
    })
}

fn read_cache<T: for<'de> Deserialize<'de>>(path: Option<&PathBuf>) -> Option<Cached<T>> {
    serde_json::from_reader(std::fs::File::open(path?).ok()?).ok()
}

fn cache_path(config: &crate::config::Config, key: &str) -> Option<PathBuf> {
    let config = config
        .path_override
        .clone()
        .or_else(|| crate::config::Config::path().ok())?;
    Some(
        config
            .parent()?
            .join("soda-cache")
            .join(format!("{key}.json")),
    )
}

fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn matching_artists(artist: &str, expected: &[String]) -> bool {
    if normalize(artist) == expected.concat() {
        return true;
    }
    let delimiters: &[char] = if artist.contains('、') {
        &['、']
    } else {
        &['，', ',', '/', ';', '&']
    };
    let credits: Vec<_> = artist.split(delimiters).map(normalize).collect();
    expected.iter().all(|name| credits.contains(name))
}

impl App {
    pub(in crate::app) fn cancel_soda_match(&mut self) {
        if self.online.soda.match_target.take().is_some() {
            self.online.soda.matching = None;
            if self.online.message == self.text("正在匹配音源…", "Matching track…") {
                self.online.report("", false);
            }
        }
    }

    fn cancel_soda_selection_match(&mut self) {
        if self
            .online
            .soda
            .match_target
            .as_ref()
            .is_some_and(|target| target.follow_selection)
        {
            self.cancel_soda_match();
        }
    }

    pub(in crate::app) fn toggle_soda(&mut self) {
        if !Soda::available() || self.online.local.is_some() {
            return;
        }
        self.cancel_soda_selection_match();
        self.online.soda.visible = !self.online.soda.visible
            || self.online.sources_open
            || self.online.collections.is_some();
        if self.online.soda.visible {
            self.online.sources_open = false;
            self.online.collections = None;
            self.soda_category(self.online.soda.category);
        }
    }

    pub(in crate::app) fn soda_category(&mut self, index: usize) {
        if !Soda::available() || !self.online.soda.visible || index >= CATEGORIES.len() {
            return;
        }
        if self.online.soda.category != index {
            self.cancel_soda_selection_match();
        }
        self.online.soda.category = index;
        if self
            .online
            .soda
            .views
            .get(&index)
            .is_none_or(|view| view.playlists.is_none() && !view.loading())
        {
            self.refresh_soda();
        }
    }

    fn refresh_soda(&mut self) {
        let index = self.online.soda.category;
        let Some(&(channel, _, _)) = CATEGORIES.get(index) else {
            return;
        };
        let view = self.online.soda.views.entry(index).or_default();
        let cloud = self.online.cloud.clone();
        let proxy = self.config.active_online_proxy();
        if let Some(id) = view.opened.clone() {
            let path = cache_path(&self.config, &format!("playlist-{id}"));
            let detail = view.detail.entry(id.clone()).or_default();
            if detail.pending.is_none() {
                if detail.songs.is_none() {
                    detail.songs = read_cache(path.as_ref());
                }
                detail.error = None;
                detail.pending =
                    cached_job(path, move || songs(&id, cloud.as_ref(), proxy.as_deref()));
            }
        } else if view.pending.is_none() {
            let path = cache_path(&self.config, &format!("category-{channel}"));
            if view.playlists.is_none() {
                view.playlists = read_cache(path.as_ref());
            }
            view.error = None;
            view.pending = cached_job(path, move || {
                playlists(channel, cloud.as_ref(), proxy.as_deref())
            });
        }
    }

    pub(in crate::app) fn soda_row(&mut self, row: usize, open: bool) {
        if !self.online.soda.visible {
            return;
        }
        let category = self.online.soda.category;
        let Some(view) = self.online.soda.views.get_mut(&category) else {
            return;
        };
        if let Some(id) = view.opened.clone() {
            let detail = view.detail.entry(id.clone()).or_default();
            let Some(songs) = detail
                .songs
                .as_ref()
                .filter(|songs| row < songs.entries.len())
            else {
                return;
            };
            detail.selected = row;
            if open {
                let queue = SodaQueue {
                    category,
                    playlist: id,
                    songs: songs.entries.clone().into(),
                    index: row,
                    history: Vec::new(),
                };
                self.request_soda_song(queue, true);
            }
        } else {
            let Some(playlist) = view
                .playlists
                .as_ref()
                .and_then(|data| data.entries.get(row))
            else {
                return;
            };
            view.selected = row;
            if open && valid_playlist_id(&playlist.id) {
                let id = playlist.id.clone();
                let needs_load = view
                    .detail
                    .get(&id)
                    .is_none_or(|detail| detail.songs.is_none() && !detail.loading());
                view.opened = Some(id);
                if needs_load {
                    self.refresh_soda();
                }
            }
        }
    }

    fn request_soda_song(&mut self, queue: SodaQueue, follow_selection: bool) {
        let same_request = |current: &SodaQueue| {
            current.category == queue.category
                && current.playlist == queue.playlist
                && current.index == queue.index
                && current.songs[current.index] == queue.songs[queue.index]
        };
        if self.online.soda.pending_queue().is_some_and(same_request)
            || (self.online.playback.is_some()
                && self.online.soda.queue.as_ref().is_some_and(same_request))
        {
            return;
        }
        let song = &queue.songs[queue.index];
        let matched = self
            .online
            .soda
            .views
            .get(&queue.category)
            .and_then(|view| view.detail.get(&queue.playlist))
            .and_then(|detail| {
                let songs = detail.songs.as_ref()?;
                let row = if songs.entries.get(queue.index) == Some(song) {
                    queue.index
                } else {
                    songs.entries.iter().position(|entry| entry == song)?
                };
                detail.matches.get(&row).cloned()
            });
        let title = song.title.clone();
        let artists = song.artists.clone();
        self.cancel_soda_match();
        let Some(lead_artist) = artists
            .first()
            .filter(|artist| !normalize(artist).is_empty())
        else {
            return;
        };
        if normalize(&title).is_empty() || artists.iter().any(|artist| normalize(artist).is_empty())
        {
            return;
        }
        let query_with_artist = format!("{title} {lead_artist}");
        let cloud = self.online.cloud.clone();
        let mut platforms = self.online.platforms().collect::<Vec<_>>();
        if platforms.is_empty() && cloud.is_some() {
            platforms = PLATFORMS.iter().map(|(key, _)| *key).collect();
        }
        if platforms.is_empty() {
            self.online.report(
                self.text("请先启用可播放的音源", "Enable a playback source first"),
                true,
            );
            return;
        }
        if self.online.playback.is_some() {
            self.stop_audio();
        }
        if let Some(mut tracks) = matched {
            tracks.retain(|track| platforms.contains(&track.platform.as_str()));
            if !tracks.is_empty() {
                self.play_soda_matches(Some(queue), tracks.into());
                return;
            }
        }
        let proxy = self.config.active_online_proxy();
        self.online.soda.match_target = Some(SodaRequest {
            queue,
            follow_selection,
        });
        self.online.soda.matching = job(move || {
            let target = normalize(&title);
            let artists_normalized = artists
                .iter()
                .map(|artist| normalize(artist))
                .collect::<Vec<_>>();
            let mut failure = None;
            let mut candidates: Vec<Track> = Vec::new();
            let search = |query: String| match &cloud {
                Some(cloud) => cloud.search(query, platforms.clone()),
                None => online::search(&query, platforms.clone(), proxy.as_deref()),
            };
            let results = std::thread::scope(|scope| {
                let with_artist = scope.spawn(|| search(query_with_artist));
                let by_title = search(title);
                [
                    with_artist
                        .join()
                        .unwrap_or_else(|_| Err("搜索线程异常".into())),
                    by_title,
                ]
            });
            for result in results {
                let (tracks, failures) = match result {
                    Ok(result) => result,
                    Err(error) => {
                        failure = Some(error);
                        continue;
                    }
                };
                if let Some((platform, error)) = failures.first() {
                    failure = Some(format!("{platform}: {error}"));
                }
                let previous_count = candidates.len();
                for track in tracks {
                    if normalize(&track.title) == target
                        && matching_artists(&track.artist, &artists_normalized)
                        && !candidates
                            .iter()
                            .any(|candidate| candidate.same_song(&track))
                        && candidates[previous_count..]
                            .iter()
                            .filter(|candidate| candidate.platform == track.platform)
                            .count()
                            < 2
                    {
                        candidates.push(track);
                    }
                }
            }
            if !candidates.is_empty() {
                return Ok(candidates);
            }
            match failure {
                Some(error) => Err(error),
                None => Ok(Vec::new()),
            }
        });
        self.online
            .report(self.text("正在匹配音源…", "Matching track…"), false);
    }

    pub(super) fn play_soda_matches(
        &mut self,
        queue: Option<SodaQueue>,
        mut tracks: VecDeque<Track>,
    ) {
        if self.online.playback.is_none()
            && let Some(track) = tracks.pop_front()
        {
            self.play_online(OnlineQueue {
                tracks: Arc::from([track]),
                index: 0,
                history: Vec::new(),
                local_files: None,
            });
            if self.online.playback.is_some() {
                self.online.soda.queue = queue;
                self.online.soda.playback_alternatives = tracks;
            }
        }
    }

    pub(in crate::app) fn retry_soda_playback(&mut self) -> bool {
        let soda = &mut self.online.soda;
        let alternatives = std::mem::take(&mut soda.playback_alternatives);
        if alternatives.is_empty() || soda.matching.is_some() {
            return false;
        }
        let queue = soda.queue.take();
        self.play_soda_matches(queue, alternatives);
        self.online.playback.is_some()
    }

    pub(super) fn forget_failed_soda_matches(&mut self) {
        let soda = &mut self.online.soda;
        let Some(queue) = &soda.queue else {
            return;
        };
        let Some(failed) = self
            .online
            .queue
            .as_ref()
            .and_then(OnlineQueue::current_track)
        else {
            return;
        };
        if let Some(detail) = soda
            .views
            .get_mut(&queue.category)
            .and_then(|view| view.detail.get_mut(&queue.playlist))
        {
            detail.matches.retain(|_, candidates| {
                !candidates
                    .iter()
                    .any(|candidate| candidate.same_song(failed))
            });
        }
    }

    pub(super) fn advance_soda(&mut self, forward: bool, automatic: bool) {
        let soda = &self.online.soda;
        if automatic && soda.matching.is_some() {
            return;
        }
        let Some(mut queue) = soda.pending_queue().or(soda.queue.as_ref()).cloned() else {
            return;
        };
        let Some(index) = super::next_online_index(
            self.config.playback_mode,
            queue.index,
            queue.songs.len(),
            &mut queue.history,
            forward,
            automatic,
        ) else {
            return;
        };
        queue.index = index;
        if self.online.showing_soda()
            && self.online.soda.category == queue.category
            && let Some(view) = self.online.soda.views.get_mut(&queue.category)
            && view.opened.as_ref() == Some(&queue.playlist)
            && let Some(detail) = view.detail.get_mut(&queue.playlist)
            && let Some(songs) = &detail.songs
            && let Some(row) = songs
                .entries
                .iter()
                .position(|song| song == &queue.songs[index])
        {
            detail.selected = row;
        }
        self.request_soda_song(queue, false);
    }

    pub(in crate::app) fn soda_key(&mut self, key: KeyEvent) -> bool {
        if !Soda::available()
            || !self.online.soda.visible
            || self.online.sources_open
            || self.online.collections.is_some()
        {
            return false;
        }
        let category = self.online.soda.category;
        let page = self.track_half_page(key);
        if page.is_none()
            && key
                .modifiers
                .intersects(KeyModifiers::ALT | KeyModifiers::CONTROL)
        {
            return false;
        }
        match key.code {
            KeyCode::Char('v' | 'V') if key.kind == KeyEventKind::Press => {
                self.action(crate::app::Action::OnlineDiscovery)
            }
            KeyCode::Char('a' | 'A' | 'n' | 'N' | 't' | 'T') => {}
            KeyCode::Esc => {
                self.cancel_soda_selection_match();
                let closed_detail = self
                    .online
                    .soda
                    .views
                    .get_mut(&category)
                    .is_some_and(|view| view.opened.take().is_some());
                if !closed_detail {
                    self.online.soda.visible = false;
                }
            }
            KeyCode::Left | KeyCode::Char('h' | 'H') => {
                self.soda_category((category + CATEGORIES.len() - 1) % CATEGORIES.len())
            }
            KeyCode::Right | KeyCode::Char('l' | 'L') => {
                self.soda_category((category + 1) % CATEGORIES.len())
            }
            KeyCode::Char('r' | 'R') => {
                if key.kind == KeyEventKind::Press {
                    self.refresh_soda();
                }
            }
            KeyCode::Enter => {
                if key.kind == KeyEventKind::Press {
                    self.open_soda_selection();
                }
            }
            _ => {
                let delta = page.or(match key.code {
                    KeyCode::Up | KeyCode::Char('k' | 'K') => Some(-1),
                    KeyCode::Down | KeyCode::Char('j' | 'J') => Some(1),
                    KeyCode::PageUp => Some(-10),
                    KeyCode::PageDown => Some(10),
                    KeyCode::Home => Some(isize::MIN),
                    KeyCode::End => Some(isize::MAX),
                    _ => None,
                });
                if let Some(delta) = delta {
                    self.move_soda_selection(delta);
                } else {
                    return false;
                }
            }
        }
        true
    }

    pub(in crate::app) fn open_soda_selection(&mut self) {
        if let Some(view) = self.online.soda.views.get(&self.online.soda.category) {
            let selected = view
                .opened
                .as_ref()
                .and_then(|id| view.detail.get(id))
                .map_or(view.selected, |detail| detail.selected);
            self.soda_row(selected, true);
        }
    }

    pub(in crate::app) fn move_soda_selection(&mut self, delta: isize) {
        let Some(view) = self.online.soda.views.get_mut(&self.online.soda.category) else {
            return;
        };
        let (selected, len) =
            if let Some(detail) = view.opened.as_ref().and_then(|id| view.detail.get_mut(id)) {
                (
                    &mut detail.selected,
                    detail.songs.as_ref().map_or(0, |data| data.entries.len()),
                )
            } else {
                (
                    &mut view.selected,
                    view.playlists.as_ref().map_or(0, |data| data.entries.len()),
                )
            };
        *selected = selected
            .saturating_add_signed(delta)
            .min(len.saturating_sub(1));
    }

    pub(in crate::app) fn soda_replies(&mut self) {
        let active = self.online.visible
            && self.settings.is_none()
            && !self.help
            && self.online.input.is_none()
            && self.online.storage_row.is_none()
            && !self.online.sources_open
            && self.online.collections.is_none();
        if self
            .online
            .soda
            .match_target
            .as_ref()
            .is_some_and(|target| {
                let queue = &target.queue;
                target.follow_selection
                    && (!active
                        || !self.online.showing_soda()
                        || queue.category != self.online.soda.category
                        || self
                            .online
                            .soda
                            .views
                            .get(&queue.category)
                            .is_none_or(|view| {
                                view.opened.as_ref() != Some(&queue.playlist)
                                    || self.online.soda.selected_song()
                                        != Some(&queue.songs[queue.index])
                            }))
            })
        {
            self.cancel_soda_match();
        }
        let soda = &mut self.online.soda;
        for view in soda.views.values_mut() {
            if let Some(result) = poll(&mut view.pending) {
                match result {
                    Ok(data) => {
                        let selected_id = view
                            .playlists
                            .as_ref()
                            .and_then(|old| old.entries.get(view.selected))
                            .map(|playlist| &playlist.id);
                        view.selected = selected_id
                            .and_then(|id| {
                                data.entries.iter().position(|playlist| &playlist.id == id)
                            })
                            .unwrap_or_else(|| {
                                view.selected.min(data.entries.len().saturating_sub(1))
                            });
                        view.playlists = Some(data);
                    }
                    Err(error) => view.error = Some(error),
                }
            }
            for detail in view.detail.values_mut() {
                if let Some(result) = poll(&mut detail.pending) {
                    match result {
                        Ok(data) => {
                            let selected = detail
                                .songs
                                .as_ref()
                                .and_then(|old| old.entries.get(detail.selected));
                            detail.selected = selected
                                .and_then(|song| {
                                    data.entries.iter().position(|entry| entry == song)
                                })
                                .unwrap_or_else(|| {
                                    detail.selected.min(data.entries.len().saturating_sub(1))
                                });
                            detail.songs = Some(data);
                            detail.matches.clear();
                        }
                        Err(error) => detail.error = Some(error),
                    }
                }
            }
        }
        if let Some(result) = poll(&mut soda.matching)
            && let Some(SodaRequest {
                queue,
                follow_selection,
            }) = soda.match_target.take()
        {
            if let Ok(tracks) = &result
                && let Some(view) = soda.views.get_mut(&queue.category)
                && let Some(detail) = view.detail.get_mut(&queue.playlist)
                && let Some(songs) = &detail.songs
                && let Some(row) = songs
                    .entries
                    .iter()
                    .position(|song| song == &queue.songs[queue.index])
            {
                detail.matches.insert(row, tracks.clone());
            }
            let matching_message = self.text("正在匹配音源…", "Matching track…");
            if self.online.message == matching_message {
                self.online.report("", false);
            }
            if follow_selection
                && self.online.soda.selected_song() != Some(&queue.songs[queue.index])
            {
                return;
            }
            let no_match = result.as_ref().is_ok_and(Vec::is_empty);
            if !follow_selection && (no_match || result.is_err()) {
                self.online.soda.queue = Some(queue.clone());
            }
            match result {
                Ok(tracks) => {
                    if tracks.is_empty() {
                        self.online.report(
                            self.text(
                                "自有音源未匹配到这首歌",
                                "No matching track in your sources",
                            ),
                            true,
                        );
                    } else {
                        self.play_soda_matches(Some(queue), tracks.into());
                    }
                }
                Err(error) => self.online.report(error, true),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_artist_credits_without_splitting_names_or_matching_substrings() {
        assert!(matching_artists(
            "AC/DC、Guest",
            &["guest".into(), "acdc".into()]
        ));
        assert!(matching_artists(
            "Guest & DJ",
            &["dj".into(), "guest".into()]
        ));
        assert!(!matching_artists("Alicia、Guest", &["ali".into()]));
    }

    #[test]
    fn leaving_the_target_discards_pending_playback_and_clears_its_status() {
        let config = crate::config::Config {
            start_online: true,
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        let song = Song {
            title: "Track".into(),
            artists: vec!["Artist".into()],
        };
        let id = "123".to_owned();
        app.online.soda.visible = true;
        app.online.soda.views.insert(
            0,
            CategoryView {
                opened: Some(id.clone()),
                detail: HashMap::from([(
                    id.clone(),
                    DetailView {
                        songs: Some(Cached {
                            updated: SystemTime::now(),
                            entries: vec![song.clone()],
                        }),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
        );
        let (tx, rx) = std::sync::mpsc::channel();
        app.online.soda.match_target = Some(SodaRequest {
            queue: SodaQueue {
                category: 0,
                playlist: id,
                songs: Arc::from([song]),
                index: 0,
                history: vec![],
            },
            follow_selection: true,
        });
        app.online.soda.matching = Some(rx);
        app.online
            .report(app.text("正在匹配音源…", "Matching track…"), false);
        app.soda_replies();
        assert!(app.online.soda.matching.is_some());

        app.online.sources_open = true;
        app.soda_replies();
        app.online.sources_open = false;
        assert!(tx.send(Ok(Vec::new())).is_err());
        assert!(app.online.soda.match_target.is_none());
        assert!(app.online.message.is_empty());
    }

    #[test]
    fn skipping_soda_replaces_pending_playback_and_match() {
        let mut app = App::with_config(crate::config::Config::default(), String::new(), false);
        app.online.cloud = Some(online::cloud::Cloud::parse("http://127.0.0.1:1").unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        app.online.playback = Some(rx);
        app.online.soda.queue = Some(SodaQueue {
            category: 0,
            playlist: "123".into(),
            songs: ["First", "Second", "Third"]
                .map(|title| Song {
                    title: title.into(),
                    artists: vec!["Artist".into()],
                })
                .into(),
            index: 0,
            history: vec![],
        });
        app.advance_online(true, false);
        assert!(tx.send(Err("Late failure".into())).is_err());
        assert_eq!(app.online.soda.pending_queue().unwrap().index, 1);
        let (tx, rx) = std::sync::mpsc::channel();
        app.online.soda.matching = Some(rx);
        app.advance_online(true, false);
        assert!(tx.send(Err("Late match".into())).is_err());
        assert_eq!(app.online.soda.pending_queue().unwrap().index, 2);
    }

    #[test]
    fn failed_soda_playback_tries_the_next_matching_track() {
        let mut app = App::with_config(crate::config::Config::default(), String::new(), false);
        app.online.cloud = Some(online::cloud::Cloud::parse("http://127.0.0.1:1").unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Err("First source could not open audio".into()))
            .unwrap();
        app.online.playback = Some(rx);
        app.online
            .soda
            .playback_alternatives
            .push_back(Track::local("Second result".into()));

        app.online_replies();

        assert_eq!(
            app.online
                .queue
                .as_ref()
                .unwrap()
                .current_track()
                .unwrap()
                .title,
            "Second result"
        );
        assert!(app.online.playback.is_some());
        assert!(app.online.soda.playback_alternatives.is_empty());
    }

    #[test]
    fn category_load_keeps_the_underlying_error() {
        let mut app = App::with_config(crate::config::Config::default(), String::new(), false);
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Err("请求超时".into())).unwrap();
        app.online.soda.views.entry(0).or_default().pending = Some(rx);

        app.soda_replies();

        assert_eq!(app.online.soda.views[&0].error.as_deref(), Some("请求超时"));
    }

    #[test]
    fn playlist_pagination_handles_short_pages_and_rejects_repeated_cursors() {
        let mut seen = std::collections::HashSet::new();
        let page = json!({"has_more": true, "next_cursor": "30", "media_resources": []});
        assert_eq!(
            next_playlist_cursor(&page, &mut seen).unwrap().as_deref(),
            Some("30")
        );
        assert!(next_playlist_cursor(&page, &mut seen).is_err());
        assert!(next_playlist_cursor(&json!({"has_more":true}), &mut seen).is_err());
        assert_eq!(
            next_playlist_cursor(&json!({"has_more":false}), &mut seen).unwrap(),
            None
        );
    }
}
