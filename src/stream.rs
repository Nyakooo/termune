//! Seekable HTTP audio input. NAS authentication stays in Session.
use crate::{Result, Session};
use reqwest::blocking::{Client, Response};
use std::io::{self, Read, Seek, SeekFrom};
use symphonia::core::io::MediaSource;

#[derive(Clone)]
pub struct AudioSource {
    pub session: Session,
    pub guid: String,
}

impl AudioSource {
    pub fn open(self) -> Result<AudioStream> {
        StreamSource::Nas(self).open()
    }
}

#[derive(Clone)]
pub enum StreamSource {
    Nas(AudioSource),
    Online(url::Url),
    Cloud(url::Url),
}

impl StreamSource {
    pub fn open(self) -> Result<AudioStream> {
        let client = match &self {
            Self::Nas(_) => crate::client(10)?,
            Self::Online(_) | Self::Cloud(_) => Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::limited(4))
                .build()
                .map_err(|_| "在线音频客户端初始化失败")?,
        };
        self.open_with_client(client)
    }

    pub fn open_with_client(self, client: Client) -> Result<AudioStream> {
        let response = self.request(&client, 0)?;
        let (seekable, length, end) = if response.status().as_u16() == 206 {
            let (length, end) = content_range(&response, 0)?;
            (true, Some(length), Some(end))
        } else {
            let length = response.content_length();
            (false, length, length)
        };
        Ok(AudioStream {
            source: self,
            client,
            response,
            seekable,
            length,
            end,
            position: 0,
        })
    }

    fn request(&self, client: &Client, start: u64) -> Result<Response> {
        let range = format!("bytes={start}-");
        match self {
            Self::Nas(source) => source
                .session
                .audio_response(client, &source.guid, Some(&range)),
            Self::Online(url) | Self::Cloud(url) => {
                let response = client
                    .get(url.clone())
                    .header(reqwest::header::RANGE, range)
                    .send()
                    .map_err(|_| "无法连接在线音频")?;
                if !matches!(response.status().as_u16(), 200 | 206) {
                    let status = response.status();
                    if matches!(self, Self::Cloud(_))
                        && let Ok(body) =
                            serde_json::from_reader::<_, serde_json::Value>(response.take(4096))
                        && let Some(error) =
                            body["error"].as_str().filter(|error| !error.is_empty())
                    {
                        return Err(format!("云端播放失败（{status}）：{error}"));
                    }
                    return Err(format!("在线音频请求失败（状态码 {status}）"));
                }
                let content_type = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|header| header.to_str().ok())
                    .and_then(|header| header.split(';').next())
                    .unwrap_or_default();
                if content_type.starts_with("text/")
                    || content_type.eq_ignore_ascii_case("application/json")
                    || content_type.ends_with("+json")
                {
                    return Err("播放链接返回文本，无法播放".into());
                }
                Ok(response)
            }
        }
    }
}

pub struct AudioStream {
    source: StreamSource,
    client: Client,
    response: Response,
    seekable: bool,
    length: Option<u64>,
    end: Option<u64>,
    position: u64,
}

impl AudioStream {
    fn reopen(&mut self, start: u64) -> io::Result<()> {
        let response = self
            .source
            .request(&self.client, start)
            .map_err(io::Error::other)?;
        let (length, end) = content_range(&response, start).map_err(io::Error::other)?;
        if Some(length) != self.length {
            return Err(io::Error::other("音频长度在播放中发生变化"));
        }
        self.response = response;
        self.end = Some(end);
        self.position = start;
        Ok(())
    }
}

impl Read for AudioStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() || self.length.is_some_and(|len| self.position >= len) {
            return Ok(0);
        }
        if self.end == Some(self.position) {
            self.reopen(self.position)?;
        }
        let count = self.end.map_or(buffer.len(), |end| {
            (buffer.len() as u64).min(end - self.position) as usize
        });
        let count = self
            .response
            .read(&mut buffer[..count])
            .map_err(|error| io::Error::new(error.kind(), "音频流读取失败"))?;
        if count == 0 && self.end.is_some_and(|end| self.position < end) {
            return Err(io::Error::other("音频流提前结束"));
        }
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for AudioStream {
    fn seek(&mut self, seek: SeekFrom) -> io::Result<u64> {
        let target = match seek {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
            SeekFrom::End(offset) => self.length.and_then(|len| len.checked_add_signed(offset)),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "无效的音频偏移"))?;
        if target != self.position {
            if !self.seekable {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "NAS 不支持音频拖动",
                ));
            }
            if self.length.is_some_and(|len| target >= len) {
                self.position = target;
            } else {
                self.reopen(target)?;
            }
        }
        Ok(self.position)
    }
}

impl MediaSource for AudioStream {
    fn is_seekable(&self) -> bool {
        self.seekable
    }

    fn byte_len(&self) -> Option<u64> {
        self.length
    }
}

// Returns the full length and the exclusive end of this response.
fn content_range(response: &Response, requested: u64) -> Result<(u64, u64)> {
    let parse = || {
        if response.status().as_u16() != 206 {
            return None;
        }
        let value = response.headers().get("content-range")?.to_str().ok()?;
        let (range, length) = value.strip_prefix("bytes ")?.split_once('/')?;
        let (start, end) = range.split_once('-')?;
        let start = start.parse::<u64>().ok()?;
        let end = end.parse::<u64>().ok()?.checked_add(1)?;
        let length = length.parse::<u64>().ok()?;
        (start == requested
            && start < end
            && end <= length
            && response
                .content_length()
                .is_none_or(|size| size == end - start))
        .then_some((length, end))
    };
    parse().ok_or_else(|| "NAS 返回了无效的音频区间".into())
}
