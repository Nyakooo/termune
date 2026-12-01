use super::{Track, http, parse_tracks};
use reqwest::blocking::{Client, RequestBuilder};
use serde_json::{Value, json};
use std::collections::HashMap;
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
    Style(&'static str, &'static str),
}

pub const FEEDS: [Feed; 12] = [
    Feed::Kuwo,
    Feed::NetEase,
    Feed::Daily,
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
    pub fn label(self, english: bool) -> &'static str {
        let (zh, en) = match self {
            Self::Kuwo => ("短视频酷我排行榜", "Kuwo Short Video Chart"),
            Self::NetEase => ("网易云飙升榜", "NetEase Rising Chart"),
            Self::Daily => ("今日风格", "Daily Style"),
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
        let styles = &FEEDS[3..9];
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
            Self::Style(style, _) => netease_style(&client, style),
        }
    }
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
    let page = html(
        client
            .get("https://music.163.com/discover/playlist/")
            .query(&[("cat", style)]),
    )?;
    netease_playlist(client, playlist_id(&page)?)
}

fn playlist_id(page: &str) -> Result<u64> {
    let list = page
        .split_once("id=\"m-pl-container\"")
        .and_then(|(_, list)| list.split_once("</ul>"))
        .map(|(list, _)| list)
        .ok_or("找不到网易云风格歌单")?;
    list.split("href=\"/playlist?id=")
        .skip(1)
        .filter_map(|link| link.split_once('"')?.0.parse().ok())
        .next()
        .ok_or_else(|| "找不到网易云风格歌单".into())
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
        assert_eq!(playlist_id(page).unwrap(), 42);
    }

    #[test]
    #[ignore = "checks live provider responses"]
    fn live_feeds_resolve_to_tracks() {
        for feed in FEEDS {
            let tracks = feed
                .load(None)
                .unwrap_or_else(|error| panic!("{}: {error}", feed.label(false)));
            eprintln!("{}: {} tracks", feed.label(false), tracks.len());
            assert!(!tracks.is_empty(), "{}", feed.label(false));
        }
    }
}
