use super::{PLATFORMS, SearchReply, Track, discovery::RankedArtist};
use reqwest::blocking::{Client, ClientBuilder};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};
use termune::{
    Result,
    stream::{AudioStream, StreamSource},
};
use url::Url;

#[derive(Clone)]
pub struct Cloud {
    base: Url,
    clients: Arc<OnceLock<Result<Clients>>>,
}

struct Clients {
    api: Client,
    audio: Client,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "operation")]
pub enum Call {
    Status,
    Search {
        query: String,
        platforms: Vec<String>,
    },
    Feed {
        key: String,
    },
    Artists,
    Artist {
        id: u64,
    },
    Recommend {
        tracks: Vec<Track>,
        platforms: Vec<String>,
    },
    More {
        ticket: String,
    },
    Lyrics {
        track: Track,
    },
    Play {
        track: Track,
    },
}

#[derive(Serialize, Deserialize)]
pub struct Status {
    pub source: Option<String>,
    pub capabilities: serde_json::Value,
}

#[derive(Serialize, Deserialize)]
pub struct Recommendations {
    pub tracks: Vec<Track>,
    pub next: Option<String>,
}

pub fn platform_keys(keys: &[String]) -> Vec<&'static str> {
    PLATFORMS
        .into_iter()
        .map(|(key, _)| key)
        .filter(|key| keys.iter().any(|candidate| candidate == key))
        .collect()
}

fn builder() -> ClientBuilder {
    Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
}

impl Cloud {
    pub fn parse(value: &str) -> Result<Self> {
        let mut base = Url::parse(value.trim()).map_err(|_| "请输入有效的云端音源服务地址")?;
        let allowed_scheme = match base.scheme() {
            "https" => true,
            "http" => matches!(base.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
            _ => false,
        };
        if !base.has_host()
            || !allowed_scheme
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err("云端音源服务需要 HTTPS 地址，本机测试可使用 HTTP".into());
        }
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        Ok(Self {
            base,
            clients: Arc::default(),
        })
    }

    fn endpoint(&self, suffix: &str) -> Result<Url> {
        self.base
            .join(suffix)
            .map_err(|_| "云端音源服务地址无效".into())
    }

    fn create_clients() -> Result<Clients> {
        let mut headers = reqwest::header::HeaderMap::new();
        if let Ok(token) = std::env::var("TERMUNE_LX_TOKEN")
            && !token.is_empty()
        {
            let mut value = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|_| "云端音源令牌格式无效")?;
            value.set_sensitive(true);
            headers.insert(reqwest::header::AUTHORIZATION, value);
        }
        let build = |headers, seconds| {
            builder()
                .default_headers(headers)
                .timeout(Duration::from_secs(seconds))
                .build()
                .map_err(|_| "无法初始化云端音源连接".to_owned())
        };
        Ok(Clients {
            api: build(headers.clone(), 55)?,
            audio: build(headers, 35)?,
        })
    }

    fn clients(&self) -> Result<&Clients> {
        self.clients
            .get_or_init(Self::create_clients)
            .as_ref()
            .map_err(Clone::clone)
    }

    pub fn call<T: DeserializeOwned>(&self, call: Call) -> Result<T> {
        let response = self
            .clients()?
            .api
            .post(self.endpoint("api/lx")?)
            .json(&call)
            .send()
            .map_err(|_| "无法连接云端音源服务")?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.json::<serde_json::Value>().unwrap_or_default();
            return Err(body["error"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("云端音源服务请求失败（{status}）")));
        }
        response
            .json()
            .map_err(|_| "云端音源服务返回了无效的数据".into())
    }

    pub fn status(&self) -> Result<Status> {
        self.call(Call::Status)
    }

    pub fn search(&self, query: String, platforms: Vec<&str>) -> Result<SearchReply> {
        let (tracks, failures): (Vec<Track>, Vec<(String, String)>) = self.call(Call::Search {
            query,
            platforms: platforms.into_iter().map(str::to_owned).collect(),
        })?;
        Ok((
            tracks,
            failures
                .into_iter()
                .filter_map(|(platform, error)| {
                    PLATFORMS
                        .iter()
                        .find(|(key, _)| *key == platform)
                        .map(|(key, _)| (*key, error))
                })
                .collect(),
        ))
    }

    pub fn artists(&self) -> Result<Vec<RankedArtist>> {
        self.call(Call::Artists)
    }

    pub fn audio(&self, track: Track) -> Result<AudioStream> {
        let ticket: String = self.call(Call::Play { track })?;
        if ticket.len() != 32 || !ticket.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("云端音源服务返回了无效的播放凭证".into());
        }
        StreamSource::Online(self.endpoint(&format!("api/lx/audio/{ticket}"))?)
            .open_with_client(self.clients()?.audio.clone())
    }
}
