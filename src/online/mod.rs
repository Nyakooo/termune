pub mod cloud;
pub mod discovery;
mod script;
pub mod storage;

use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{io::Read, time::Duration};
use termune::Result;
use url::Url;

pub use script::Session;
pub(crate) use script::network::runtime;

pub const QUALITIES: [&str; 4] = ["128k", "320k", "flac", "flac24bit"];
pub const PLATFORMS: [(&str, &str); 2] = [("kw", "酷我 / Kuwo"), ("wy", "网易云 / NetEase")];
const SCRIPT_LIMIT: u64 = 1024 * 1024;
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36";

pub type SearchFailure = (&'static str, String);
pub type SearchReply = (Vec<Track>, Vec<SearchFailure>);

#[derive(Clone, Serialize, Deserialize)]
pub struct Source {
    pub name: String,
    pub author: String,
    pub version: String,
    pub origin: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    homepage: String,
    code: String,
}

impl Source {
    pub fn import(origin: String, proxy: Option<&str>) -> Result<Self> {
        let reader: Box<dyn Read> = if origin.contains("://") {
            let url = web_url(&origin)?;
            if url.scheme() != "https" {
                return Err("音源导入需要 HTTPS 链接".into());
            }
            Box::new(
                http(true, proxy)?
                    .get(url)
                    .send()
                    .and_then(|r| r.error_for_status())
                    .map_err(|_| "无法下载音源脚本")?,
            )
        } else {
            let path = std::path::Path::new(&origin);
            let home_path = origin
                .strip_prefix("~/")
                .or_else(|| origin.strip_prefix("~\\"))
                .and_then(|relative| {
                    directories::BaseDirs::new().map(|dirs| dirs.home_dir().join(relative))
                });
            let path = home_path.as_deref().unwrap_or(path);
            if !path.is_file() {
                return Err("音源路径必须指向常规文件".into());
            }
            Box::new(std::fs::File::open(path).map_err(|_| "无法打开音源文件")?)
        };
        let mut code = String::new();
        reader
            .take(SCRIPT_LIMIT + 1)
            .read_to_string(&mut code)
            .map_err(|_| "音源脚本必须为 UTF-8")?;
        if code.len() as u64 > SCRIPT_LIMIT {
            return Err("音源脚本超过 1 MiB".into());
        }
        let name = script_metadata(&code, "name");
        if name.is_empty() {
            return Err("音源脚本头部缺少 @name".into());
        }
        Ok(Self {
            name,
            author: script_metadata(&code, "author"),
            version: script_metadata(&code, "version"),
            origin,
            description: script_metadata(&code, "description"),
            homepage: script_metadata(&code, "homepage"),
            code,
        })
    }

    pub fn same_origin(&self, origin: &str) -> bool {
        if self.origin == origin {
            return true;
        }
        let https_origin = |value: &str| {
            let mut url = web_url(value).ok()?;
            if url.scheme() != "https" {
                return None;
            }
            url.set_fragment(None);
            Some(url)
        };
        https_origin(&self.origin)
            .is_some_and(|saved| https_origin(origin).as_ref() == Some(&saved))
    }

    pub fn same_script(&self, other: &Self) -> bool {
        let normalize = |code: &str| {
            code.trim_start_matches('\u{feff}')
                .trim()
                .replace("\r\n", "\n")
        };
        normalize(&self.code) == normalize(&other.code)
    }

    fn original_name(&self) -> String {
        script_metadata(&self.code, "name")
    }
}

fn script_metadata(code: &str, key: &str) -> String {
    let prefix = format!("@{key}");
    code.trim_start_matches('\u{feff}')
        .trim_start()
        .strip_prefix("/*")
        .and_then(|header| header.split_once("*/"))
        .and_then(|(header, _)| {
            header.lines().find_map(|line| {
                let rest = line
                    .trim()
                    .trim_start_matches('*')
                    .trim()
                    .strip_prefix(&prefix)?;
                rest.starts_with(char::is_whitespace)
                    .then(|| rest.trim().chars().take(256).collect::<String>())
            })
        })
        .unwrap_or_default()
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Track {
    pub platform: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_metadata: Option<SourceMetadata>,
    #[serde(with = "json_metadata")]
    info: Value,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SourceMetadata {
    pub name: String,
    pub author: String,
    pub version: String,
    pub origin: String,
}

impl From<&Source> for SourceMetadata {
    fn from(source: &Source) -> Self {
        Self {
            name: source.name.clone(),
            author: source.author.clone(),
            version: source.version.clone(),
            origin: source.origin.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Collection {
    pub name: String,
    pub tracks: Vec<Track>,
}

mod json_metadata {
    use super::*;

    pub fn serialize<S: serde::Serializer>(
        value: &Value,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Value, D::Error> {
        serde_json::from_str(&String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

impl Track {
    pub(crate) fn local(title: String) -> Self {
        Self {
            platform: String::new(),
            title,
            artist: String::new(),
            album: String::new(),
            source_metadata: None,
            info: Value::Null,
        }
    }

    pub fn same_song(&self, other: &Self) -> bool {
        self.platform == other.platform && self.info["songmid"] == other.info["songmid"]
    }
}

pub fn web_url(value: &str) -> Result<Url> {
    let url = Url::parse(value).map_err(|_| "无效的网络地址")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("需要 HTTP(S) 地址".into());
    }
    Ok(url)
}

pub(crate) fn http(https_only: bool, proxy: Option<&str>) -> Result<Client> {
    let builder = termune::blocking_http_builder()
        .https_only(https_only)
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::limited(4))
        .user_agent(USER_AGENT);
    let builder = if let Some(address) = proxy {
        let proxy = reqwest::Proxy::all(address).map_err(|_| "无效的洛雪代理地址")?;
        builder.proxy(proxy)
    } else {
        builder
    };
    builder
        .build()
        .map_err(|_| "在线 HTTP 客户端初始化失败".into())
}

pub fn search(
    query: &str,
    platforms: Vec<&'static str>,
    proxy: Option<&str>,
) -> Result<SearchReply> {
    search_page(query, platforms, proxy, 0)
}

fn search_page(
    query: &str,
    platforms: Vec<&'static str>,
    proxy: Option<&str>,
    page: usize,
) -> Result<SearchReply> {
    let client = http(true, proxy)?;
    let mut tracks = Vec::new();
    let mut failures = Vec::new();
    std::thread::scope(|scope| {
        let jobs: Vec<_> = platforms
            .into_iter()
            .map(|platform| {
                let client = &client;
                (
                    platform,
                    scope.spawn(move || search_platform(client, platform, query, page)),
                )
            })
            .collect();
        for (platform, job) in jobs {
            match job.join() {
                Ok(Ok(found)) => tracks.extend(found),
                Ok(Err(error)) => failures.push((platform, error)),
                Err(_) => failures.push((platform, "搜索线程异常".into())),
            }
        }
    });
    Ok((tracks, failures))
}

fn search_platform(
    client: &Client,
    platform: &'static str,
    query: &str,
    page: usize,
) -> Result<Vec<Track>> {
    let page_number = page.to_string();
    let offset = page.saturating_mul(30).to_string();
    let request = match platform {
        "kw" => client
            .get("https://search.kuwo.cn/r.s")
            .header("Referer", "https://www.kuwo.cn/")
            .query(&[
                ("client", "kt"),
                ("all", query),
                ("pn", page_number.as_str()),
                ("rn", "30"),
                ("ft", "music"),
                ("encoding", "utf8"),
                ("rformat", "json"),
                ("vermerge", "1"),
                ("mobi", "1"),
            ]),
        "wy" => client
            .get("https://music.163.com/api/search/get/web")
            .header("Referer", "https://music.163.com/")
            .query(&[
                ("s", query),
                ("type", "1"),
                ("limit", "30"),
                ("offset", offset.as_str()),
            ]),
        _ => return Err("暂未支持此搜索平台".into()),
    };
    let response = request.send().map_err(termune::network_error)?;
    let data = termune::response_json(response)?;
    parse_search(platform, &data)
}

fn parse_search(platform: &'static str, data: &Value) -> Result<Vec<Track>> {
    let rows = if platform == "kw" {
        &data["abslist"]
    } else {
        &data["result"]["songs"]
    };
    if rows.is_null()
        && (data["TOTAL"] == "0"
            || data["result"]["songCount"] == 0
            || data["result"]["songCount"].is_number())
    {
        return Ok(Vec::new());
    }
    let rows = rows.as_array().ok_or("平台搜索响应格式错误")?;
    Ok(parse_tracks(platform, &rows[..rows.len().min(30)]))
}

fn parse_tracks(platform: &'static str, rows: &[Value]) -> Vec<Track> {
    rows.iter()
        .filter_map(|row| {
            let (id, title, artist, album, album_id) = if platform == "kw" {
                (
                    json!(row["MUSICRID"].as_str()?.strip_prefix("MUSIC_")?),
                    row["SONGNAME"].as_str()?,
                    row["ARTIST"].as_str()?.to_owned(),
                    row["ALBUM"].as_str().unwrap_or_default(),
                    row["ALBUMID"].clone(),
                )
            } else {
                (
                    json!(row["id"].as_u64()?),
                    row["name"].as_str()?,
                    row["artists"]
                        .as_array()?
                        .iter()
                        .filter_map(|artist| artist["name"].as_str())
                        .collect::<Vec<_>>()
                        .join("、"),
                    row["album"]["name"].as_str().unwrap_or_default(),
                    row["album"]["id"].clone(),
                )
            };
            let mut qualities = serde_json::Map::new();
            if platform == "kw" {
                for option in row["N_MINFO"].as_str().unwrap_or_default().split(';') {
                    let fields: std::collections::HashMap<_, _> = option
                        .split(',')
                        .filter_map(|entry| entry.split_once(':'))
                        .collect();
                    let quality = match fields.get("bitrate").copied() {
                        Some("128") => "128k",
                        Some("320") => "320k",
                        Some("2000") => "flac",
                        Some("4000") => "flac24bit",
                        _ => continue,
                    };
                    qualities.insert(quality.into(), json!({"size": fields.get("size")}));
                }
            }
            let types: Vec<_> = QUALITIES
                .iter()
                .filter_map(|key| {
                    let info = qualities.get(*key)?;
                    Some(json!({"type": key, "size": info["size"]}))
                })
                .collect();
            let seconds = if platform == "kw" {
                row["DURATION"]
                    .as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0)
            } else {
                row["duration"].as_u64().unwrap_or(0) / 1000
            };
            let info = json!({
                "songmid": id, "name": title, "singer": artist, "albumName": album,
                "albumId": album_id, "source": platform, "types": types, "_types": qualities,
                "interval": format!("{:02}:{:02}", seconds / 60, seconds % 60),
                "img": row["album"]["picUrl"], "lrc": null, "typeUrl": {}
            });
            Some(Track {
                platform: platform.into(),
                title: title.into(),
                artist,
                album: album.into(),
                source_metadata: None,
                info,
            })
        })
        .collect()
}

pub async fn lyrics(track: &Track, proxy: Option<&str>) -> Option<String> {
    let client = script::network::client_builder(proxy)
        .ok()?
        .https_only(true)
        .timeout(Duration::from_secs(15))
        .build()
        .ok()?;
    let id = &track.info["songmid"];
    let request = match track.platform.as_str() {
        "wy" => client
            .get("https://music.163.com/api/song/lyric")
            .query(&[("id", id.to_string()), ("lv", "1".into())]),
        "kw" => client
            .get("https://m.kuwo.cn/newh5/singles/songinfoandlrc")
            .query(&[("musicId", id.as_str()?)]),
        _ => return None,
    };
    let mut response = request.send().await.ok()?.error_for_status().ok()?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > 1024 * 1024 {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    let data: Value = serde_json::from_slice(&body).ok()?;
    if track.platform == "wy" {
        return data["lrc"]["lyric"].as_str().map(str::to_owned);
    }
    let lines: Vec<_> = data["data"]["lrclist"]
        .as_array()?
        .iter()
        .filter_map(|line| {
            let time = line["time"]
                .as_f64()
                .or_else(|| line["time"].as_str()?.parse().ok())?;
            if !time.is_finite() || time < 0.0 {
                return None;
            }
            Some(format!(
                "[{:02}:{:05.2}]{}",
                (time / 60.0) as u64,
                time % 60.0,
                line["lineLyric"].as_str()?
            ))
        })
        .collect();
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
        time::Instant,
    };

    #[test]
    fn search_reports_when_the_http_proxy_rejects_the_tunnel() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = format!("http://localhost:{}", listener.local_addr().unwrap().port());
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            assert!(request.starts_with(b"CONNECT search.kuwo.cn:443 "));
            socket
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
        });
        let (_, failures) = search("fixture", vec!["kw"], Some(&proxy)).unwrap();
        server.join().unwrap();
        assert_eq!(failures, vec![("kw", "代理拒绝建立 HTTPS 隧道".into())]);
    }

    #[test]
    fn lx_source_import_catalog_and_audio_share_the_player_pipeline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let tone = include_bytes!("../../tests/fixtures/audio/tone.mp3");
            for path in ["/unavailable", "/resolve", "/tone.mp3"]
                .into_iter()
                .cycle()
                .take(9)
            {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with(&format!("GET {path} ")));
                let url;
                let (status, content_type, body): (_, _, &[u8]) = match path {
                    "/unavailable" => ("200 OK", "text/html", b"<html>Unavailable</html>"),
                    "/resolve" => {
                        url = json!({"url": format!("http://{address}/tone.mp3")}).to_string();
                        ("200 OK", "application/json", url.as_bytes())
                    }
                    _ => {
                        assert!(request.to_ascii_lowercase().contains("range: bytes=0-"));
                        ("200 OK", "audio/mpeg", tone)
                    }
                };
                write!(socket, "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                socket.write_all(body).unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.js");
        let code = r#"/**
 * @name Fixture
 * @author Termune
 * @version 1.0.0
 */
const { on, send, request, EVENT_NAMES } = lx;
on(EVENT_NAMES.request, async ({source, action, info}) => {
  if (source !== 'kw' || action !== 'musicUrl' || info.musicInfo.songmid !== '42' || lx.currentScriptInfo.name !== 'Fixture') {
    throw new Error('invalid musicInfo');
  }
  if (info.type === '320k') return 'http://ADDRESS/unavailable';
  return new Promise((ok, fail) => {
    request('http://ADDRESS/resolve', {}, (err, response) => {
      if (err) fail(err);
      else ok(response.body.url);
    });
  });
});
send(EVENT_NAMES.inited, { sources: {
  kw: { type: 'music', actions: ['musicUrl'], qualitys: ['128k', '320k'] }
}});
"#;
        std::fs::write(&path, code.replace("ADDRESS", &address.to_string())).unwrap();
        let mut source = Source::import(path.to_string_lossy().into_owned(), None).unwrap();
        assert_eq!(source.author, "Termune");
        assert_eq!(source.name, "Fixture");
        source.name = "Display alias".into();
        let config = crate::config::Config {
            online_sources: vec![source],
            online_source: Some(0),
            ..Default::default()
        };
        let config: crate::config::Config =
            toml::from_str(&toml::to_string_pretty(&config).unwrap()).unwrap();
        let source = &config.online_sources[0];
        assert_eq!(source.name, "Display alias");
        assert_eq!(
            Session::default().capabilities(source, None).unwrap()["kw"]["qualitys"][1],
            "320k"
        );
        let response = json!({"abslist": [{"MUSICRID": "MUSIC_42", "SONGNAME": "Fixture",
            "ARTIST": "Termune", "ALBUM": "Test", "ALBUMID": "1"}]});
        let track = &parse_search("kw", &response).unwrap()[0];
        let (stream, quality) = Session::default().resolve(source, track, 1, None).unwrap();
        assert_eq!(quality, "128k");
        let mut player =
            crate::player::Player::start_online(stream, track.title.clone(), 0, 100).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(result) = player.poll() {
                result.unwrap();
                break;
            }
            assert!(Instant::now() < deadline, "test audio did not finish");
            thread::sleep(Duration::from_millis(10));
        }
        let settings = storage::Storage {
            download_path: dir.path().join("downloads").to_string_lossy().into_owned(),
            filename: "{platform}/{title} - {artist}".into(),
        };
        let bytes = include_bytes!("../../tests/fixtures/audio/tone.mp3");

        let mut progress = Vec::new();
        let saved = storage::download(source, track, &settings, None, |update| {
            progress.push(update)
        })
        .unwrap();
        assert_eq!(progress.first().unwrap().written, 0);
        assert!(
            progress
                .iter()
                .all(|update| update.total == Some(bytes.len() as u64))
        );
        assert!(
            progress
                .windows(2)
                .all(|updates| updates[0].written < updates[1].written)
        );
        assert_eq!(progress.last().unwrap().written, bytes.len() as u64);
        assert_eq!(saved.file_name().unwrap(), "kw_Fixture - Termune.mp3");
        assert_eq!(std::fs::read(&saved).unwrap(), bytes);
        let duplicate = storage::download(source, track, &settings, None, |_| {}).unwrap();
        assert_ne!(duplicate, saved);
        assert_eq!(std::fs::read(duplicate).unwrap(), bytes);
        server.join().unwrap();

        let mut saved_track = track.clone();
        saved_track.source_metadata = Some(SourceMetadata::from(source));
        let portable = crate::config::Config {
            online_collections: vec![Collection {
                name: "My songs".into(),
                tracks: vec![saved_track],
            }],
            online_sources: vec![source.clone()],
            online_source: Some(0),
            online_storage: settings,
            ..Default::default()
        };
        let legacy = toml::to_string_pretty(&portable).unwrap().replace(
            "[online_storage]\n",
            "[online_storage]\ncache_enabled = true\ncache_path = 'old-cache'\n",
        );
        let copied: crate::config::Config = toml::from_str(&legacy).unwrap();
        assert_eq!(
            copied.online_storage.download_dir().unwrap(),
            dir.path().join("downloads")
        );
        let saved_config = toml::to_string_pretty(&copied).unwrap();
        assert!(!saved_config.contains("cache_enabled"));
        assert!(!saved_config.contains("cache_path"));
        assert_eq!(copied.online_collections[0].name, "My songs");
        let saved_track = &copied.online_collections[0].tracks[0];
        assert!(saved_track.same_song(track));
        assert_eq!(saved_track.info, track.info);
        assert_eq!(
            saved_track.source_metadata.as_ref().unwrap().name,
            "Display alias"
        );
        assert_eq!(
            copied.online_storage.filename,
            "{platform}/{title} - {artist}"
        );
    }

    #[test]
    fn imports_script_metadata_without_running_the_script() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.js");
        std::fs::write(&path, "/** @name Inactive */\nthrow new Error('fixture');").unwrap();
        let source = Source::import(path.to_string_lossy().into_owned(), None).unwrap();
        assert_eq!(source.name, "Inactive");
        assert!(Session::default().capabilities(&source, None).is_err());
    }
}
