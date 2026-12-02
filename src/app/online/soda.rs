use super::{App, OnlineQueue, Track, job, poll};
use crate::online::{self, PLATFORMS};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::SystemTime};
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
    pub failed: bool,
}

#[derive(Default)]
pub(crate) struct DetailView {
    pub selected: usize,
    pub offset: usize,
    pub songs: Option<Cached<Song>>,
    pub matches: HashMap<usize, Option<Track>>,
    pending: super::Job<Cached<Song>>,
    pub failed: bool,
}

#[derive(Default)]
pub(crate) struct Soda {
    pub visible: bool,
    pub category: usize,
    pub views: HashMap<usize, CategoryView>,
    matching: super::Job<Option<Track>>,
    match_target: Option<(usize, String, Song)>,
}

impl Soda {
    pub(crate) fn available() -> bool {
        cfg!(feature = "soda") && !CATEGORIES.is_empty()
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

fn data(path: &str, body: Value, proxy: Option<&str>) -> Result<Value> {
    let response = online::http(true, proxy)?
        .post(format!("https://beta-luna.douyin.com{path}"))
        .header("User-Agent", "Luna/19.1.0 Android")
        .json(&body)
        .send()
        .map_err(termune::network_error)?;
    let data = termune::response_json(response)?;
    if data["status_code"].as_i64().unwrap_or_default() != 0 {
        return Err("汽水音乐没有返回推荐数据".into());
    }
    Ok(data)
}

fn valid_playlist_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn playlists(channel: u16, proxy: Option<&str>) -> Result<Vec<Playlist>> {
    let data = data(
        "/luna/discover/mix",
        json!({"block_type":"discover_playlist","sub_channel_id":channel,"count":20}),
        proxy,
    )?;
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

fn songs(id: &str, proxy: Option<&str>) -> Result<Vec<Song>> {
    let mut cursor = String::new();
    let mut seen = std::collections::HashSet::new();
    let mut songs = Vec::new();
    loop {
        let data = data(
            "/luna/playlist/detail",
            json!({"playlist_id":id,"count":30,"cursor":cursor}),
            proxy,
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

    pub(in crate::app) fn toggle_soda(&mut self) {
        if !Soda::available() || self.online.local.is_some() {
            return;
        }
        self.cancel_soda_match();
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
            self.cancel_soda_match();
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
        let proxy = self.config.active_online_proxy();
        if let Some(id) = view.opened.clone() {
            let path = cache_path(&self.config, &format!("playlist-{id}"));
            let detail = view.detail.entry(id.clone()).or_default();
            if detail.pending.is_none() {
                if detail.songs.is_none() {
                    detail.songs = read_cache(path.as_ref());
                }
                detail.failed = false;
                detail.pending = cached_job(path, move || songs(&id, proxy.as_deref()));
            }
        } else if view.pending.is_none() {
            let path = cache_path(&self.config, &format!("category-{channel}"));
            if view.playlists.is_none() {
                view.playlists = read_cache(path.as_ref());
            }
            view.failed = false;
            view.pending = cached_job(path, move || playlists(channel, proxy.as_deref()));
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
            let Some(song) = detail.songs.as_ref().and_then(|data| data.entries.get(row)) else {
                return;
            };
            detail.selected = row;
            if !open {
                return;
            }
            let requested = (category, id, song.clone());
            if self.online.soda.match_target.as_ref() == Some(&requested) {
                return;
            }
            let matched = detail.matches.get(&row).and_then(Clone::clone);
            let title = song.title.clone();
            let artists = song.artists.clone();
            self.cancel_soda_match();
            let Some(lead_artist) = artists
                .first()
                .filter(|artist| !normalize(artist).is_empty())
            else {
                return;
            };
            if normalize(&title).is_empty()
                || artists.iter().any(|artist| normalize(artist).is_empty())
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
            if let Some(track) =
                matched.filter(|track| platforms.contains(&track.platform.as_str()))
            {
                self.play_online(OnlineQueue {
                    tracks: Arc::from([track]),
                    index: 0,
                    history: Vec::new(),
                });
                return;
            }
            let proxy = self.config.active_online_proxy();
            self.online.soda.match_target = Some(requested);
            self.online.soda.matching = job(move || {
                let target = normalize(&title);
                let artists_normalized = artists
                    .iter()
                    .map(|artist| normalize(artist))
                    .collect::<Vec<_>>();
                let mut incomplete = false;
                for query in [query_with_artist, title] {
                    let result = match &cloud {
                        Some(cloud) => cloud.search(query, platforms.clone()),
                        None => online::search(&query, platforms.clone(), proxy.as_deref()),
                    };
                    let Ok((tracks, failures)) = result else {
                        incomplete = true;
                        continue;
                    };
                    incomplete |= !failures.is_empty();
                    if let Some(found) = tracks.into_iter().find(|track| {
                        normalize(&track.title) == target
                            && matching_artists(&track.artist, &artists_normalized)
                    }) {
                        return Ok(Some(found));
                    }
                }
                if incomplete {
                    Err("部分音源搜索失败，请重试".into())
                } else {
                    Ok(None)
                }
            });
            self.online
                .report(self.text("正在匹配音源…", "Matching track…"), false);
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
                self.cancel_soda_match();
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
                if key.kind == KeyEventKind::Press
                    && let Some(view) = self.online.soda.views.get(&category)
                {
                    let selected = view
                        .opened
                        .as_ref()
                        .and_then(|id| view.detail.get(id))
                        .map_or(view.selected, |detail| detail.selected);
                    self.soda_row(selected, true);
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
            .is_some_and(|(category, id, song)| {
                !active
                    || !self.online.soda.visible
                    || *category != self.online.soda.category
                    || self.online.soda.views.get(category).is_none_or(|view| {
                        view.opened.as_ref() != Some(id)
                            || view.detail.get(id).and_then(|detail| {
                                detail.songs.as_ref()?.entries.get(detail.selected)
                            }) != Some(song)
                    })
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
                    Err(_) => view.failed = true,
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
                        Err(_) => detail.failed = true,
                    }
                }
            }
        }
        if let Some(result) = poll(&mut soda.matching)
            && let Some((category, id, song)) = soda.match_target.take()
            && let Some(view) = soda.views.get_mut(&category)
            && let Some(detail) = view.detail.get_mut(&id)
        {
            let still_selected = detail
                .songs
                .as_ref()
                .and_then(|list| list.entries.get(detail.selected))
                == Some(&song);
            if let Ok(track) = &result
                && still_selected
            {
                detail.matches.insert(detail.selected, track.clone());
            }
            let matching_message = self.text("正在匹配音源…", "Matching track…");
            if self.online.message == matching_message {
                self.online.report("", false);
            }
            match result {
                Ok(track) if still_selected => {
                    if let Some(track) = track {
                        self.play_online(OnlineQueue {
                            tracks: Arc::from([track]),
                            index: 0,
                            history: Vec::new(),
                        });
                    } else {
                        self.online.report(
                            self.text(
                                "自有音源未匹配到这首歌",
                                "No matching track in your sources",
                            ),
                            true,
                        );
                    }
                }
                Err(error) if still_selected => self.online.report(error, true),
                _ => {}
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
        app.online.soda.match_target = Some((0, id, song));
        app.online.soda.matching = Some(rx);
        app.online
            .report(app.text("正在匹配音源…", "Matching track…"), false);
        app.soda_replies();
        assert!(app.online.soda.matching.is_some());

        app.online.sources_open = true;
        app.soda_replies();
        app.online.sources_open = false;
        assert!(tx.send(Ok(None)).is_err());
        assert!(app.online.soda.match_target.is_none());
        assert!(app.online.message.is_empty());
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
