use super::{Track, http, parse_tracks, search_page};
use reqwest::blocking::{Client, RequestBuilder};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::{
    io::Read,
    net::SocketAddr,
    time::{SystemTime, UNIX_EPOCH},
};
use termune::Result;

#[derive(Clone, Copy)]
pub enum Feed {
    Kuwo,
    NetEase,
    Daily,
    Recommended,
    Artists,
    Style(&'static str, &'static str),
}

pub const FEEDS: [Feed; 14] = [
    Feed::Kuwo,
    Feed::NetEase,
    Feed::Artists,
    Feed::Daily,
    Feed::Recommended,
    Feed::Style("华语", "Mandarin"),
    Feed::Style("粤语", "Cantonese"),
    Feed::Style("摇滚", "Rock"),
    Feed::Style("电子", "Electronic"),
    Feed::Style("民谣", "Folk"),
    Feed::Style("说唱", "Rap"),
    Feed::Style("工作", "Work"),
    Feed::Style("运动", "Workout"),
    Feed::Style("学习", "Study"),
];

impl Feed {
    pub fn key(self) -> &'static str {
        match self {
            Self::Kuwo => "kuwo-short-video",
            Self::NetEase => "netease-rising",
            Self::Artists => "netease-artists",
            Self::Daily => "daily-style",
            Self::Recommended => "recommended",
            Self::Style(category, _) => category,
        }
    }

    pub fn label(self, english: bool) -> &'static str {
        let (zh, en) = match self {
            Self::Kuwo => ("短视频酷我排行榜", "Kuwo Short Video Chart"),
            Self::NetEase => ("网易云飙升榜", "NetEase Rising Chart"),
            Self::Daily => ("今日风格", "Daily Style"),
            Self::Recommended => ("今日推荐", "Recommended"),
            Self::Artists => ("歌手热度榜", "Artist Chart"),
            Self::Style(zh, en) => (zh, en),
        };
        if english { en } else { zh }
    }

    pub fn is_chart(self) -> bool {
        matches!(self, Self::Kuwo | Self::NetEase)
    }

    pub fn current(self) -> Self {
        if !matches!(self, Self::Daily) {
            return self;
        }
        let days = (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            + 8 * 3600)
            / 86_400;
        let styles = &FEEDS[5..11];
        styles[days as usize % styles.len()]
    }

    pub fn load(self, proxy: Option<SocketAddr>) -> Result<Vec<Track>> {
        let client = http(true, proxy)?;
        match self {
            Self::Kuwo => {
                let page = html(client.get("https://m.kuwo.cn/newh5app/ranklist_detail/158"))?;
                parse_kuwo(&page)
            }
            Self::NetEase => netease_playlist(&client, 19723756),
            Self::Daily => self.current().load(proxy),
            Self::Recommended => Self::Daily.load(proxy),
            Self::Artists => Err("请先选择歌手".into()),
            Self::Style(style, _) => netease_style(&client, style),
        }
    }
}

#[derive(Clone)]
pub struct Recommendation {
    artists: Vec<String>,
    artist: usize,
    page: usize,
    seen: HashSet<(String, String)>,
    platforms: Vec<&'static str>,
    fallback: Option<Vec<u64>>,
    fallback_index: usize,
    finished: bool,
}

impl Recommendation {
    pub fn new(favorites: impl Iterator<Item = Track>, mut platforms: Vec<&'static str>) -> Self {
        if platforms.is_empty() {
            platforms = super::PLATFORMS.iter().map(|(key, _)| *key).collect();
        }
        let mut seen = HashSet::new();
        let mut counts = BTreeMap::new();
        for track in favorites {
            if seen.insert(song_key(&track)) {
                for artist in artists(&track) {
                    *counts.entry(artist.to_owned()).or_insert(0) += 1;
                }
            }
        }
        let mut artists: Vec<_> = counts.into_iter().collect();
        artists.sort_by(|(a, ac), (b, bc)| bc.cmp(ac).then_with(|| a.cmp(b)));
        Self {
            artists: artists.into_iter().map(|(artist, _)| artist).collect(),
            artist: 0,
            page: 0,
            seen,
            platforms,
            fallback: None,
            fallback_index: 0,
            finished: false,
        }
    }

    pub fn has_more(&self) -> bool {
        !self.finished
    }

    pub fn next(&mut self, proxy: Option<SocketAddr>) -> Result<Vec<Track>> {
        // Bound each request burst even if several pages only contain duplicates.
        for _ in 0..3 {
            let Some(artist) = self.artists.get(self.artist) else {
                break;
            };
            let (tracks, failures) = search_page(artist, self.platforms.clone(), proxy, self.page)?;
            if failures.len() == self.platforms.len() {
                return Err(failures.into_iter().next().unwrap().1);
            }
            let matches = tracks
                .iter()
                .any(|track| artists(track).any(|name| name.eq_ignore_ascii_case(artist)));
            let full = self.platforms.iter().any(|platform| {
                tracks
                    .iter()
                    .filter(|track| &track.platform == platform)
                    .count()
                    >= 30
            });
            let fresh = new_by_artist(tracks, artist, &mut self.seen);
            if matches && full {
                self.page += 1;
            } else {
                self.artist += 1;
                self.page = 0;
            }
            if !fresh.is_empty() {
                return Ok(fresh);
            }
        }
        if self.artists.get(self.artist).is_some() {
            return Ok(Vec::new());
        }
        if !self.platforms.contains(&"wy") {
            let tracks = Feed::Kuwo.load(proxy)?;
            self.finished = true;
            return Ok(tracks
                .into_iter()
                .filter(|track| self.seen.insert(song_key(track)))
                .collect());
        }
        let client = http(true, proxy)?;
        if self.fallback.is_none() {
            let Feed::Style(style, _) = Feed::Daily.current() else {
                unreachable!()
            };
            self.fallback = Some(style_playlists(&client, style)?);
        }
        let ids = self.fallback.as_ref().unwrap();
        for _ in 0..3 {
            let Some(&id) = ids.get(self.fallback_index) else {
                break;
            };
            let tracks = netease_playlist(&client, id)?;
            self.fallback_index += 1;
            self.finished = self.fallback_index == ids.len();
            let fresh: Vec<_> = tracks
                .into_iter()
                .filter(|track| self.seen.insert(song_key(track)))
                .collect();
            if !fresh.is_empty() {
                return Ok(fresh);
            }
        }
        self.finished = self.fallback_index >= ids.len();
        Ok(Vec::new())
    }
}

#[derive(Clone)]
pub struct RankedArtist {
    pub id: u64,
    pub name: String,
}

pub fn artist_chart(proxy: Option<SocketAddr>) -> Result<Vec<RankedArtist>> {
    let client = http(true, proxy)?;
    let reply = termune::response_json(
        client
            .get("https://music.163.com/api/toplist/artist")
            .query(&[("type", 1)])
            .send()
            .map_err(termune::network_error)?,
    )?;
    let rows = reply["list"]["artists"]
        .as_array()
        .ok_or("网易云歌手榜响应格式错误")?;
    rows.iter()
        .map(|row| {
            let id = row["id"].as_u64().ok_or("歌手榜缺少歌手 ID")?;
            let name = row["name"].as_str().ok_or("歌手榜缺少名称")?;
            Ok(RankedArtist {
                id,
                name: name.into(),
            })
        })
        .collect()
}

pub fn artist_tracks(id: u64, proxy: Option<SocketAddr>) -> Result<Vec<Track>> {
    let client = http(true, proxy)?;
    let reply = termune::response_json(
        client
            .get(format!("https://music.163.com/api/artist/{id}"))
            .send()
            .map_err(termune::network_error)?,
    )?;
    let rows = reply["hotSongs"]
        .as_array()
        .ok_or("网易云歌手歌曲响应格式错误")?;
    tracks("wy", rows)
}

fn artists(track: &Track) -> impl Iterator<Item = &str> {
    track
        .artist
        .split(['、', '&'])
        .map(str::trim)
        .filter(|artist| !artist.is_empty())
}

fn song_key(track: &Track) -> (String, String) {
    let mut names = artists(track).map(str::to_lowercase).collect::<Vec<_>>();
    names.sort_unstable();
    (track.title.trim().to_lowercase(), names.join("、"))
}

fn new_by_artist(
    tracks: Vec<Track>,
    artist: &str,
    seen: &mut HashSet<(String, String)>,
) -> Vec<Track> {
    tracks
        .into_iter()
        .filter(|track| {
            artists(track).any(|name| name.eq_ignore_ascii_case(artist))
                && seen.insert(song_key(track))
        })
        .collect()
}

fn html(request: RequestBuilder) -> Result<String> {
    let response = request.send().map_err(termune::network_error)?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    const LIMIT: u64 = 1024 * 1024;
    let mut page = String::new();
    response
        .take(LIMIT + 1)
        .read_to_string(&mut page)
        .map_err(|_| "无法读取发现页")?;
    if page.len() as u64 > LIMIT {
        return Err("发现页超过 1 MiB".into());
    }
    Ok(page)
}

fn netease_style(client: &Client, style: &str) -> Result<Vec<Track>> {
    let ids = style_playlists(client, style)?;
    netease_playlist(client, ids[0])
}

fn style_playlists(client: &Client, style: &str) -> Result<Vec<u64>> {
    let page = html(
        client
            .get("https://music.163.com/discover/playlist/")
            .query(&[("cat", style)]),
    )?;
    playlist_ids(&page)
}

fn playlist_ids(page: &str) -> Result<Vec<u64>> {
    let list = page
        .split_once("id=\"m-pl-container\"")
        .and_then(|(_, list)| list.split_once("</ul>"))
        .map(|(list, _)| list)
        .ok_or("找不到网易云风格歌单")?;
    let mut seen = HashSet::new();
    let ids: Vec<_> = list
        .split("href=\"/playlist?id=")
        .skip(1)
        .filter_map(|link| link.split_once('"')?.0.parse().ok())
        .filter(|id| seen.insert(*id))
        .collect();
    if ids.is_empty() {
        return Err("找不到网易云风格歌单".into());
    }
    Ok(ids)
}

fn netease_playlist(client: &Client, id: u64) -> Result<Vec<Track>> {
    let response = client
        .get("https://music.163.com/api/playlist/detail")
        .header("Referer", "https://music.163.com/")
        .query(&[("id", id)])
        .send()
        .map_err(termune::network_error)?;
    let reply = termune::response_json(response)?;
    let rows = reply["result"]["tracks"]
        .as_array()
        .ok_or("网易云歌单响应格式错误")?;
    tracks("wy", rows)
}

fn parse_kuwo(page: &str) -> Result<Vec<Track>> {
    let state = page
        .split_once("window.__NUXT__=")
        .and_then(|(_, state)| state.split_once("</script>"))
        .map(|(state, _)| state)
        .ok_or("找不到酷我榜单数据")?;
    // Resolve the snapshot's shared string literals without executing its JavaScript.
    let strings = snapshot_strings(state);
    let mut rows = Vec::new();
    for row in state.split("]={id:").skip(1) {
        let (id, fields) = row.split_once(',').ok_or("酷我榜单数据格式变化")?;
        let id = id.parse::<u64>().map_err(|_| "酷我榜单曲目 ID 无效")?;
        let title = field(fields, "name:", &strings).ok_or("酷我榜单曲目名称无法读取")?;
        rows.push(json!({
            "MUSICRID": format!("MUSIC_{id}"), "SONGNAME": title,
            "ARTIST": field(fields, ",artist_name:", &strings).unwrap_or_default(),
            "ALBUM": field(fields, ",album_name:", &strings),
        }));
    }
    tracks("kw", &rows)
}

fn snapshot_strings(state: &str) -> HashMap<&str, String> {
    let Some((parameters, _)) = state
        .strip_prefix("(function(")
        .and_then(|state| state.split_once(')'))
    else {
        return HashMap::new();
    };
    let Some((_, mut arguments)) = state.rsplit_once("}(") else {
        return HashMap::new();
    };
    let mut strings = HashMap::new();
    for parameter in parameters.split(',') {
        arguments = arguments.trim_start();
        if arguments.starts_with('"') {
            let mut value = serde_json::Deserializer::from_str(arguments).into_iter::<String>();
            let Some(Ok(value_text)) = value.next() else {
                break;
            };
            strings.insert(parameter, value_text);
            arguments = &arguments[value.byte_offset()..];
        } else if let Some((value, _)) = arguments.split_once(',') {
            arguments = &arguments[value.len()..];
        }
        let Some(rest) = arguments.trim_start().strip_prefix(',') else {
            break;
        };
        arguments = rest;
    }
    strings
}

fn field(fields: &str, key: &str, strings: &HashMap<&str, String>) -> Option<String> {
    let raw = if key.starts_with(',') {
        fields.split_once(key)?.1
    } else {
        fields.strip_prefix(key)?
    };
    if raw.starts_with('"') {
        serde_json::Deserializer::from_str(raw)
            .into_iter::<String>()
            .next()?
            .ok()
    } else {
        strings.get(raw.split([',', '}']).next()?).cloned()
    }
}

fn tracks(platform: &'static str, rows: &[Value]) -> Result<Vec<Track>> {
    let tracks = parse_tracks(platform, &rows[..rows.len().min(100)]);
    if tracks.is_empty() {
        return Err("没有找到可展示的歌曲".into());
    }
    Ok(tracks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommendations_keep_new_tracks_by_the_artist_once() {
        let track = |title: &str, artist: &str, platform: &str| Track {
            platform: platform.into(),
            title: title.into(),
            artist: artist.into(),
            album: String::new(),
            source_metadata: None,
            info: Value::Null,
        };
        let mut seen = HashSet::from([song_key(&track("Saved", "A、B", "wy"))]);
        let tracks = new_by_artist(
            vec![
                track("Saved", "B & A", "kw"),
                track("New", "A", "kw"),
                track("New", "A", "wy"),
                track("Unrelated", "AB", "wy"),
            ],
            "A",
            &mut seen,
        );
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "New");
    }

    #[test]
    fn parses_ranked_ids_and_keeps_version_names() {
        let page = r#"<script>window.__NUXT__=(function(s,a,b){s[0]={id:42,name:a,album_name:"Record",artist_name:b};s[1]={id:9,name:"Song",album_name:"Other",artist_name:"C"};return s}(Array(2),"Song (Live)","A\u0026B"));</script>"#;
        let rows = parse_kuwo(page).unwrap();
        assert_eq!(rows[0].info["songmid"], "42");
        assert_eq!(rows[0].title, "Song (Live)");
        assert_eq!(rows[0].artist, "A&B");
        assert_eq!(rows[1].info["songmid"], "9");
    }

    #[test]
    fn selects_a_playlist_inside_the_category_results() {
        let page = r#"<a href="/playlist?id=1">outside</a><ul id="m-pl-container"><li><a href="/playlist?id=42">inside</a></li></ul>"#;
        assert_eq!(playlist_ids(page).unwrap(), vec![42]);
    }

    #[test]
    #[ignore = "checks pagination against live song search"]
    fn live_recommendations_append_another_page_without_repeats() {
        let favorites = [Track {
            platform: "wy".into(),
            title: "晴天".into(),
            artist: "周杰伦".into(),
            album: String::new(),
            source_metadata: None,
            info: Value::Null,
        }];
        let mut recommendations = Recommendation::new(favorites.into_iter(), vec!["wy"]);
        let first = recommendations.next(None).unwrap();
        assert!(!first.is_empty());
        assert_eq!(recommendations.page, 1);
        let second = recommendations.next(None).unwrap();
        assert!(!second.is_empty());
        assert!(
            second
                .iter()
                .all(|track| artists(track).any(|name| name == "周杰伦"))
        );
        let keys: HashSet<_> = first.iter().map(song_key).collect();
        assert!(second.iter().all(|track| !keys.contains(&song_key(track))));
    }

    #[test]
    #[ignore = "checks live provider responses"]
    fn live_feeds_resolve_to_tracks() {
        let ranking = artist_chart(None).unwrap();
        assert!(!ranking.is_empty());
        assert!(!artist_tracks(ranking[0].id, None).unwrap().is_empty());
        for feed in FEEDS
            .into_iter()
            .filter(|feed| !matches!(feed, Feed::Artists))
        {
            let tracks = feed
                .load(None)
                .unwrap_or_else(|error| panic!("{}: {error}", feed.label(false)));
            eprintln!("{}: {} tracks", feed.label(false), tracks.len());
            assert!(!tracks.is_empty(), "{}", feed.label(false));
        }
    }
}
