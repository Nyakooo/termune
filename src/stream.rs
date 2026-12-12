//! Seekable HTTP audio input. NAS authentication stays in Session.
use crate::{Result, Session};
use reqwest::{StatusCode, blocking::Client, header::HeaderMap};
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use symphonia::core::io::MediaSource;
use tokio::runtime::Runtime;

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
            Self::Online(_) | Self::Cloud(_) => crate::blocking_http_builder()
                .timeout(std::time::Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::limited(4))
                .build()
                .map_err(|_| "在线音频客户端初始化失败")?,
        };
        self.open_with_client(client)
    }

    pub fn open_with_client(self, client: Client) -> Result<AudioStream> {
        self.start(Transport::Blocking(client), None)
    }

    pub fn open_cancellable(
        self,
        client: reqwest::Client,
        runtime: &'static Runtime,
        cancelled: &AtomicBool,
        deadline: Instant,
    ) -> Result<AudioStream> {
        self.start(
            Transport::Online(client, runtime),
            Some((cancelled, Some(deadline))),
        )
    }

    fn start(
        self,
        client: Transport,
        limit: Option<(&AtomicBool, Option<Instant>)>,
    ) -> Result<AudioStream> {
        let response = self.request(&client, 0, limit)?;
        let (status, _, size) = response.metadata();
        let (seekable, length, end) = if status == StatusCode::PARTIAL_CONTENT {
            let (length, end) = content_range(&response, 0)?;
            (true, Some(length), Some(end))
        } else {
            (false, size, size)
        };
        Ok(AudioStream {
            source: self,
            client,
            response,
            seekable,
            length,
            end,
            position: 0,
            stop: None,
        })
    }

    fn request(
        &self,
        client: &Transport,
        start: u64,
        limit: Option<(&AtomicBool, Option<Instant>)>,
    ) -> Result<Response> {
        let range = format!("bytes={start}-");
        let response = match (self, client) {
            (Self::Nas(source), Transport::Blocking(client)) => {
                return source
                    .session
                    .audio_response(client, &source.guid, Some(&range))
                    .map(Response::Blocking);
            }
            (Self::Online(url) | Self::Cloud(url), Transport::Blocking(client)) => {
                let mut response = client
                    .get(url.clone())
                    .header(reqwest::header::RANGE, range)
                    .send()
                    .map_err(|_| "无法连接在线音频")?;
                let status = response.status();
                if matches!(self, Self::Cloud(_))
                    && !matches!(status.as_u16(), 200 | 206)
                    && let Ok(body) = serde_json::from_reader::<_, serde_json::Value>(
                        response.by_ref().take(4096),
                    )
                    && let Some(error) = body["error"].as_str().filter(|error| !error.is_empty())
                {
                    return Err(format!("云端播放失败（{status}）：{error}"));
                }
                Response::Blocking(response)
            }
            (Self::Online(url), Transport::Online(client, runtime)) => {
                let request = client
                    .get(url.clone())
                    .header(reqwest::header::RANGE, range);
                let response =
                    runtime.block_on(async { wait_for_audio(request.send(), limit).await })?;
                Response::Online {
                    response,
                    runtime,
                    buffered: bytes::Bytes::new(),
                }
            }
            _ => return Err("仅在线音源支持可取消的请求".into()),
        };
        let (status, headers, _) = response.metadata();
        if !matches!(status.as_u16(), 200 | 206) {
            return Err(format!("在线音频请求失败（状态码 {status}）"));
        }
        let content_type = headers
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

async fn wait_for_audio<T>(
    future: impl Future<Output = reqwest::Result<T>>,
    limit: Option<(&AtomicBool, Option<Instant>)>,
) -> Result<T> {
    tokio::pin!(future);
    let result = if let Some((cancelled, deadline)) = limit {
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Err("已取消音源请求".into());
            }
            let poll = Duration::from_millis(50);
            let wait = deadline.map_or(poll, |end| {
                end.saturating_duration_since(Instant::now()).min(poll)
            });
            if wait.is_zero() {
                return Err("音源请求超时".into());
            }
            if let Ok(response) = tokio::time::timeout(wait, &mut future).await {
                break response;
            }
        }
    } else {
        future.await
    };
    result.map_err(|_| "无法连接在线音频".into())
}

enum Transport {
    Blocking(Client),
    Online(reqwest::Client, &'static Runtime),
}

enum Response {
    Blocking(reqwest::blocking::Response),
    Online {
        response: reqwest::Response,
        runtime: &'static Runtime,
        buffered: bytes::Bytes,
    },
}

impl Response {
    fn metadata(&self) -> (StatusCode, &HeaderMap, Option<u64>) {
        match self {
            Self::Blocking(response) => (
                response.status(),
                response.headers(),
                response.content_length(),
            ),
            Self::Online { response, .. } => (
                response.status(),
                response.headers(),
                response.content_length(),
            ),
        }
    }

    fn read(&mut self, buffer: &mut [u8], stop: Option<&AtomicBool>) -> io::Result<usize> {
        match self {
            Self::Blocking(response) => response.read(buffer),
            Self::Online {
                response,
                runtime,
                buffered,
            } => {
                while buffered.is_empty() {
                    let Some(chunk) = runtime
                        .block_on(wait_for_audio(
                            response.chunk(),
                            stop.map(|flag| (flag, None)),
                        ))
                        .map_err(io::Error::other)?
                    else {
                        return Ok(0);
                    };
                    *buffered = chunk;
                }
                let count = buffer.len().min(buffered.len());
                buffer[..count].copy_from_slice(&buffered.split_to(count));
                Ok(count)
            }
        }
    }
}

pub struct AudioStream {
    source: StreamSource,
    client: Transport,
    response: Response,
    seekable: bool,
    length: Option<u64>,
    end: Option<u64>,
    position: u64,
    stop: Option<Arc<AtomicBool>>,
}

impl AudioStream {
    pub fn cancel_on_stop(&mut self, stop: Arc<AtomicBool>) {
        self.stop = Some(stop);
    }

    fn reopen(&mut self, start: u64) -> io::Result<()> {
        let response = self
            .source
            .request(
                &self.client,
                start,
                self.stop.as_deref().map(|flag| (flag, None)),
            )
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
            .read(&mut buffer[..count], self.stop.as_deref())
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
        let (status, headers, size) = response.metadata();
        if status != StatusCode::PARTIAL_CONTENT {
            return None;
        }
        let value = headers.get("content-range")?.to_str().ok()?;
        let (range, length) = value.strip_prefix("bytes ")?.split_once('/')?;
        let (start, end) = range.split_once('-')?;
        let start = start.parse::<u64>().ok()?;
        let end = end.parse::<u64>().ok()?.checked_add(1)?;
        let length = length.parse::<u64>().ok()?;
        (start == requested
            && start < end
            && end <= length
            && size.is_none_or(|size| size == end - start))
        .then_some((length, end))
    };
    parse().ok_or_else(|| "NAS 返回了无效的音频区间".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::OnceLock;

    fn fixture() -> (StreamSource, TcpListener, &'static Runtime, reqwest::Client) {
        static RUNTIME: OnceLock<Runtime> = OnceLock::new();
        let runtime = RUNTIME.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap()
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/stream", listener.local_addr().unwrap());
        let client = crate::http_builder()
            .no_proxy()
            .read_timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        (
            StreamSource::Online(url.parse().unwrap()),
            listener,
            runtime,
            client,
        )
    }

    fn request(listener: &TcpListener, start: u64) -> TcpStream {
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut range = false;
        for line in BufReader::new(&socket).lines() {
            let line = line.unwrap();
            if line.is_empty() {
                break;
            }
            range |= line.to_ascii_lowercase() == format!("range: bytes={start}-");
        }
        assert!(range);
        socket
    }

    #[test]
    fn cancelling_audio_open_closes_the_pending_connection() {
        let (source, listener, runtime, client) = fixture();
        let cancelled = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut socket = request(&listener, 0);
                cancelled.store(true, Ordering::Relaxed);
                match socket.read(&mut [0]) {
                    Ok(0) => {}
                    Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                    other => panic!("audio connection remained open: {other:?}"),
                }
            });
            let result = source.open_cancellable(
                client,
                runtime,
                &cancelled,
                Instant::now() + Duration::from_secs(5),
            );
            assert_eq!(result.err().as_deref(), Some("已取消音源请求"));
        });
    }

    #[test]
    fn switching_tracks_interrupts_a_stalled_audio_body() {
        let (source, listener, runtime, client) = fixture();
        let server = std::thread::spawn(move || {
            let mut socket = request(&listener, 0);
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\na"
            )
            .unwrap();
            match socket.read(&mut [0]) {
                Ok(0) => (),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                    ) => {}
                other => panic!("stalled connection remained open: {other:?}"),
            }
        });
        let mut audio = source
            .open_cancellable(
                client,
                runtime,
                &AtomicBool::new(false),
                Instant::now() + Duration::from_secs(5),
            )
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        audio.cancel_on_stop(stop.clone());
        let mut byte = [0];
        audio.read_exact(&mut byte).unwrap();
        let trigger = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            stop.store(true, Ordering::Relaxed);
        });
        assert!(audio.read(&mut byte).is_err());
        drop(audio);
        trigger.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn cancellable_audio_reopens_at_the_requested_offset() {
        let (source, listener, runtime, client) = fixture();
        let server = std::thread::spawn(move || {
            for (offset, body) in [(0, "abcd"), (2, "cd")] {
                let mut socket = request(&listener, offset);
                write!(socket, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {offset}-3/4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let mut audio = source
            .open_cancellable(
                client,
                runtime,
                &AtomicBool::new(false),
                Instant::now() + Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(audio.byte_len(), Some(4));
        let mut first = [0];
        audio.read_exact(&mut first).unwrap();
        assert_eq!(first, [b'a']);
        audio.seek(SeekFrom::Start(2)).unwrap();
        let mut rest = Vec::new();
        audio.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"cd");
        server.join().unwrap();
    }
}
