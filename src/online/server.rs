use super::{
    Source, Track, capabilities,
    cloud::{Call, Recommendations, Status, platform_keys},
    discovery::{self, FEEDS, Recommendation},
    lyrics, script, search,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use reqwest::blocking::{Client, Response as Upstream};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::Sha256;
use std::{
    collections::HashMap,
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use termune::{Result, random_id, stream::StreamSource};
use tiny_http::{Header, Method, Request, Response, Server};

const BODY_LIMIT: u64 = 2 * 1024 * 1024;
const TICKET_TTL: Duration = Duration::from_secs(1800);
const MAX_TICKETS: usize = 64;
const SIGNATURE: &str = "_termune_lx_signature";

#[derive(Clone, Default, Serialize, Deserialize)]
struct Sources {
    scripts: Vec<Source>,
    active: Option<usize>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "operation")]
enum Manage {
    List,
    Import { origin: String, script: String },
    Enable { index: usize },
    Delete { index: usize },
}

struct Ticket<T> {
    created: Instant,
    value: T,
}

fn put<T>(table: &mut HashMap<String, Ticket<T>>, key: String, value: T) {
    table.retain(|_, ticket| ticket.created.elapsed() < TICKET_TTL);
    if table.len() >= MAX_TICKETS
        && let Some(oldest) = table
            .iter()
            .min_by_key(|(_, ticket)| ticket.created)
            .map(|(id, _)| id.clone())
    {
        table.remove(&oldest);
    }
    table.insert(
        key,
        Ticket {
            created: Instant::now(),
            value,
        },
    );
}

#[derive(Clone)]
enum Audio {
    Pending(Track),
    Ready(StreamSource, Client),
}

struct State {
    sources: Mutex<Sources>,
    audio: Mutex<HashMap<String, Ticket<Audio>>>,
    recommendations: Mutex<HashMap<String, Ticket<Recommendation>>>,
    signing: String,
    api_token: String,
    data: PathBuf,
    audio_client: Client,
}

fn internal(error: impl std::fmt::Display) -> String {
    format!("云端音源服务错误：{error}")
}

impl State {
    fn status(&self) -> Result<Status> {
        let active = self.active();
        Ok(match active {
            Some(source) => Status {
                source: Some(source.name.clone()),
                capabilities: capabilities(&source, None)?,
            },
            None => Status {
                source: None,
                capabilities: Value::Null,
            },
        })
    }

    fn active(&self) -> Option<Source> {
        let sources = self.sources.lock().unwrap();
        sources
            .active
            .and_then(|index| sources.scripts.get(index))
            .cloned()
    }

    fn mac(&self, track: &Track) -> Result<Hmac<Sha256>> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.signing.as_bytes()).map_err(internal)?;
        mac.update(&serde_json::to_vec(&(&track.platform, &track.info)).map_err(internal)?);
        Ok(mac)
    }

    fn sign(&self, mut tracks: Vec<Track>) -> Result<Vec<Track>> {
        for track in &mut tracks {
            let signature = URL_SAFE_NO_PAD.encode(self.mac(track)?.finalize().into_bytes());
            track.info[SIGNATURE] = json!(signature);
        }
        Ok(tracks)
    }

    fn verified_track(&self, mut track: Track) -> Result<Track> {
        let signature = track
            .info
            .as_object_mut()
            .and_then(|info| info.remove(SIGNATURE))
            .and_then(|value| value.as_str().map(str::to_owned))
            .and_then(|value| URL_SAFE_NO_PAD.decode(value).ok())
            .ok_or("请从云端搜索或发现页选择这首歌")?;
        self.mac(&track)?
            .verify_slice(&signature)
            .map_err(|_| "云端歌曲信息已失效，请重新搜索")?;
        Ok(track)
    }

    fn recommendation(&self, mut state: Recommendation) -> Result<Value> {
        let tracks = self.sign(state.next(None)?)?;
        let next = if state.has_more() {
            let key = random_id()?;
            put(
                &mut self.recommendations.lock().unwrap(),
                key.clone(),
                state,
            );
            Some(key)
        } else {
            None
        };
        to_json(Recommendations { tracks, next })
    }

    fn call(&self, call: Call) -> Result<Value> {
        match call {
            Call::Status => to_json(self.status()?),
            Call::Search { query, platforms } => {
                let platforms = platform_keys(&platforms);
                if platforms.is_empty() || query.trim().is_empty() || query.len() > 1024 {
                    return Err("搜索条件无效".into());
                }
                let (tracks, failures) = search(&query, platforms, None)?;
                to_json((self.sign(tracks)?, failures))
            }
            Call::Feed { key } => {
                let feed = FEEDS
                    .into_iter()
                    .find(|feed| feed.key() == key)
                    .ok_or("未知发现分类")?;
                to_json(self.sign(feed.load(None)?)?)
            }
            Call::Artists => to_json(discovery::artist_chart(None)?),
            Call::Artist { id } => to_json(self.sign(discovery::artist_tracks(id, None)?)?),
            Call::Recommend { tracks, platforms } => self.recommendation(Recommendation::new(
                tracks.into_iter(),
                platform_keys(&platforms),
            )),
            Call::More { ticket } => {
                let state = self
                    .recommendations
                    .lock()
                    .unwrap()
                    .remove(&ticket)
                    .filter(|entry| entry.created.elapsed() < TICKET_TTL)
                    .ok_or("推荐会话已过期，请刷新发现页")?;
                self.recommendation(state.value)
            }
            Call::Lyrics { track } => {
                to_json(lyrics(&self.verified_track(track)?, None).unwrap_or_default())
            }
            Call::Play { track } => {
                let track = self.verified_track(track)?;
                if self.active().is_none() {
                    return Err("服务器还没有启用音源".into());
                }
                let key = random_id()?;
                put(
                    &mut self.audio.lock().unwrap(),
                    key.clone(),
                    Audio::Pending(track),
                );
                to_json(key)
            }
        }
    }

    fn manage(&self, operation: Manage) -> Result<Value> {
        let imported = match &operation {
            Manage::Import { script, .. } if !script.is_empty() => {
                Some(Source::from_script("upload.js".into(), script.clone())?)
            }
            Manage::Import { origin, .. } if origin.starts_with("https://") => {
                Some(Source::import(origin.clone(), None)?)
            }
            Manage::Import { .. } => return Err("请上传脚本或填写 HTTPS 音源链接".into()),
            _ => None,
        };
        let mut sources = self.sources.lock().unwrap();
        if matches!(operation, Manage::List) {
            return Ok(source_rows(&sources));
        }
        let mut next = sources.clone();
        match operation {
            Manage::List => {}
            Manage::Import { .. } => {
                if next.scripts.len() >= 32 {
                    return Err("服务器最多保存 32 个音源".into());
                }
                let source = imported.ok_or("无法导入音源")?;
                capabilities(&source, None)?;
                next.scripts.push(source);
                if next.active.is_none() {
                    next.active = Some(next.scripts.len() - 1);
                }
            }
            Manage::Enable { index } => {
                capabilities(next.scripts.get(index).ok_or("音源不存在")?, None)?;
                next.active = Some(index);
            }
            Manage::Delete { index } => {
                if index >= next.scripts.len() {
                    return Err("音源不存在".into());
                }
                next.scripts.remove(index);
                next.active = next.active.and_then(|active| match active.cmp(&index) {
                    std::cmp::Ordering::Equal => None,
                    std::cmp::Ordering::Greater => Some(active - 1),
                    std::cmp::Ordering::Less => Some(active),
                });
            }
        }
        let file = tempfile::NamedTempFile::new_in(&self.data).map_err(internal)?;
        serde_json::to_writer(file.as_file(), &next).map_err(internal)?;
        file.persist(self.data.join("sources.json"))
            .map_err(internal)?;
        *sources = next;
        Ok(source_rows(&sources))
    }

    fn stream(&self, request: &Request, ticket: &str) -> Result<Upstream> {
        let start = request
            .headers()
            .iter()
            .find(|header| header.field.equiv("Range"))
            .map(|header| {
                header
                    .value
                    .as_str()
                    .strip_prefix("bytes=")
                    .and_then(|range| range.strip_suffix('-'))
                    .and_then(|offset| offset.parse::<u64>().ok())
                    .ok_or("音频范围无效")
            })
            .transpose()?
            .unwrap_or(0);
        let audio = self
            .audio
            .lock()
            .unwrap()
            .get(ticket)
            .filter(|entry| entry.created.elapsed() < TICKET_TTL)
            .map(|entry| entry.value.clone())
            .ok_or("播放凭证已过期")?;
        match audio {
            Audio::Ready(source, client) => source.request(&client, start),
            Audio::Pending(track) => {
                let source = self.active().ok_or("服务器还没有启用音源")?;
                let (source, client, initial) =
                    script::resolve_cloud(&source, &track, &self.audio_client)?.into_upstream();
                if let Some(entry) = self.audio.lock().unwrap().get_mut(ticket) {
                    entry.value = Audio::Ready(source.clone(), client.clone());
                }
                if start == 0 {
                    Ok(initial)
                } else {
                    drop(initial);
                    source.request(&client, start)
                }
            }
        }
    }

    fn handle(&self, mut request: Request) {
        let path = request.url().to_owned();
        let manage = request.method() == &Method::Post && path == "/manage";
        let authorized = self.api_token.is_empty()
            || request.headers().iter().any(|header| {
                header.field.equiv("Authorization")
                    && header.value.as_str().strip_prefix("Bearer ")
                        == Some(self.api_token.as_str())
            });
        if !manage && !authorized {
            respond(request, 401, json!({"error":"云端音源访问令牌无效"}));
        } else if request.method() == &Method::Post && (path == "/api/lx" || manage) {
            let result = if manage {
                body(&mut request).and_then(|operation| self.manage(operation))
            } else {
                body(&mut request).and_then(|call| self.call(call))
            };
            match result {
                Ok(value) => respond(request, 200, value),
                Err(error) => respond(request, 400, json!({"error": error})),
            }
        } else if request.method() == &Method::Get
            && let Some(ticket) = path.strip_prefix("/api/lx/audio/")
        {
            match self.stream(&request, ticket) {
                Ok(upstream) => {
                    let mut headers: Vec<_> = ["Content-Type", "Content-Range", "Accept-Ranges"]
                        .into_iter()
                        .filter_map(|name| {
                            Header::from_bytes(name, upstream.headers().get(name)?.as_bytes()).ok()
                        })
                        .collect();
                    headers.push(Header::from_bytes("Cache-Control", "no-store").unwrap());
                    let length = upstream
                        .content_length()
                        .and_then(|length| usize::try_from(length).ok());
                    let status = upstream.status().as_u16();
                    let _ = request.respond(Response::new(
                        status.into(),
                        headers,
                        upstream,
                        length,
                        None,
                    ));
                }
                Err(error) => respond(request, 502, json!({"error":error})),
            }
        } else {
            respond(request, 404, json!({"error":"未找到云端音源接口"}));
        }
    }
}

fn source_rows(sources: &Sources) -> Value {
    json!(sources.scripts.iter().enumerate().map(|(index, source)| {
        json!({"index": index, "name": source.name, "active": sources.active == Some(index)})
    }).collect::<Vec<_>>())
}

fn body<T: DeserializeOwned>(request: &mut Request) -> Result<T> {
    let mut data = Vec::new();
    request
        .as_reader()
        .take(BODY_LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(internal)?;
    if data.len() as u64 > BODY_LIMIT {
        return Err("请求过大".into());
    }
    serde_json::from_slice(&data).map_err(|_| "云端音源请求格式无效".into())
}

fn to_json(value: impl Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(internal)
}

fn respond(request: Request, status: u16, value: Value) {
    let data = value.to_string().into_bytes();
    let length = data.len();
    let headers = vec![Header::from_bytes("Content-Type", "application/json").unwrap()];
    let _ = request.respond(Response::new(
        status.into(),
        headers,
        Cursor::new(data),
        Some(length),
        None,
    ));
}

fn signing_key(data: &Path) -> Result<String> {
    let path = data.join("track-key");
    match fs::read_to_string(&path) {
        Ok(key) if key.len() == 64 => Ok(key),
        Ok(_) => Err("云端音源签名密钥格式无效".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let key = format!("{}{}", random_id()?, random_id()?);
            fs::write(path, &key).map_err(internal)?;
            Ok(key)
        }
        Err(error) => Err(internal(error)),
    }
}

pub fn serve() -> Result<()> {
    let data = PathBuf::from(std::env::var("LX_DATA_DIR").unwrap_or_else(|_| "/data".into()));
    fs::create_dir_all(&data).map_err(internal)?;
    let sources = match fs::File::open(data.join("sources.json")) {
        Ok(file) => serde_json::from_reader(file).map_err(internal)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Sources::default(),
        Err(error) => return Err(internal(error)),
    };
    let state = Arc::new(State {
        sources: Mutex::new(sources),
        audio: Mutex::default(),
        recommendations: Mutex::default(),
        signing: signing_key(&data)?,
        api_token: std::env::var("LX_API_TOKEN").unwrap_or_default(),
        data,
        audio_client: Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(35))
            .redirect(reqwest::redirect::Policy::limited(4))
            .build()
            .map_err(internal)?,
    });
    let address = std::env::var("LX_ENGINE_ADDRESS").unwrap_or_else(|_| "127.0.0.1:18196".into());
    let server = Arc::new(Server::http(&address).map_err(internal)?);
    std::thread::scope(|scope| {
        for _ in 0..12 {
            let server = Arc::clone(&server);
            let state = Arc::clone(&state);
            scope.spawn(move || {
                for request in server.incoming_requests() {
                    state.handle(request);
                }
            });
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::online::cloud::Cloud;
    use std::io::{Read, Seek, SeekFrom};

    #[test]
    fn cloud_audio_is_streamed_and_reopens_a_range_on_the_server() {
        let upstream = Server::http("127.0.0.1:0").unwrap();
        let target = upstream.server_addr().to_ip().unwrap();
        let bytes = include_bytes!("../../tests/fixtures/audio/tone.mp3");
        let fixture_wait = Duration::from_secs(60);

        let fixture = format!(
            r#"/**
 * @name Cloud fixture
 */
const {{ on, send, EVENT_NAMES }} = lx;
on(EVENT_NAMES.request, ({{ info }}) => {{
  if (info.musicInfo.songmid !== '42' || info.musicInfo._termune_lx_signature) throw Error('invalid track');
  return 'http://{target}/audio.mp3';
}});
send(EVENT_NAMES.inited, {{ sources: {{
  kw: {{type: 'music', actions: ['musicUrl'], qualitys: ['128k']}}
}} }});
"#
        );
        let data = tempfile::tempdir().unwrap();
        let state = State {
            sources: Mutex::default(),
            audio: Mutex::default(),
            recommendations: Mutex::default(),
            signing: "fixture-signing-key".into(),
            api_token: String::new(),
            data: data.path().to_owned(),
            audio_client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
        };
        let sources = state
            .manage(Manage::Import {
                origin: String::new(),
                script: fixture,
            })
            .unwrap();
        assert_eq!(sources[0]["active"], true);
        assert!(data.path().join("sources.json").is_file());
        let mut tracks = state
            .sign(vec![Track {
                platform: "kw".into(),
                title: "Fixture".into(),
                artist: "Fixture".into(),
                album: String::new(),
                source_metadata: None,
                info: json!({"songmid": "42"}),
            }])
            .unwrap();
        let track = tracks.pop().unwrap();
        let mut tampered = track.clone();
        tampered.info["songmid"] = json!("131");
        assert!(state.verified_track(tampered).is_err());

        let service = Server::http("127.0.0.1:0").unwrap();
        let address = service.server_addr().to_ip().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..4 {
                state.handle(
                    service
                        .recv_timeout(fixture_wait)
                        .unwrap()
                        .expect("cloud client did not send the next API request"),
                );
            }
        });
        let cloud = Cloud::parse(&format!("http://{address}")).unwrap();
        assert_eq!(
            cloud.status().unwrap().source.as_deref(),
            Some("Cloud fixture")
        );
        let upstream_thread = std::thread::spawn(move || {
            for start in [0, 128] {
                let request = upstream
                    .recv_timeout(fixture_wait)
                    .unwrap()
                    .expect("cloud engine did not request the fixture audio");
                assert_eq!(request.url(), "/audio.mp3");
                assert!(request.headers().iter().any(|header| {
                    header.field.equiv("Range")
                        && header.value.as_str() == format!("bytes={start}-")
                }));
                request
                    .respond(
                        Response::from_data(&bytes[start..])
                            .with_status_code(206)
                            .with_header(Header::from_bytes("Content-Type", "audio/mpeg").unwrap())
                            .with_header(
                                Header::from_bytes(
                                    "Content-Range",
                                    format!("bytes {start}-{}/{}", bytes.len() - 1, bytes.len()),
                                )
                                .unwrap(),
                            ),
                    )
                    .unwrap();
            }
        });
        let mut audio = cloud.audio(track).unwrap();
        let mut first = [0; 12];
        audio.read_exact(&mut first).unwrap();
        assert_eq!(first, bytes[..12]);
        audio.seek(SeekFrom::Start(128)).unwrap();
        audio.read_exact(&mut first).unwrap();
        assert_eq!(first, bytes[128..140]);
        drop(audio);
        server.join().unwrap();
        upstream_thread.join().unwrap();
        assert_eq!(std::fs::read_dir(data.path()).unwrap().count(), 1);
    }
}
