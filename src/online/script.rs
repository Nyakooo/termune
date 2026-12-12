use super::{QUALITIES, Source, Track, http, web_url};
use rquickjs::{Context, Ctx, Function, Promise, Runtime};
use serde_json::{Value, json};
use std::{
    io::Read,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use termune::{
    Result,
    stream::{AudioStream, StreamSource},
};

const BRIDGE: &str = include_str!("../../deploy/lx-proxy/bridge.js");
const MAX_PENDING: usize = 12;
const FALLBACK_RESERVE: Duration = Duration::from_secs(4);
const BUDGET: Duration = Duration::from_secs(15);

#[derive(Clone, Default)]
pub struct Session {
    cached: Arc<Mutex<Option<Engine>>>,
    cancelled: Arc<AtomicBool>,
}

impl Session {
    pub fn reset(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
        *self = Self::default();
    }

    pub fn capabilities(&self, source: &Source, proxy: Option<&str>) -> Result<Value> {
        self.with_engine(source, proxy, |engine, _| Ok(engine.caps.clone()))
    }

    pub fn resolve(
        &self,
        source: &Source,
        track: &Track,
        quality: usize,
        proxy: Option<&str>,
    ) -> Result<(AudioStream, &'static str)> {
        self.with_engine(source, proxy, |engine, deadline| {
            engine.resolve(track, quality, deadline)
        })
    }

    fn with_engine<T>(
        &self,
        source: &Source,
        proxy: Option<&str>,
        run: impl FnOnce(&Engine, Instant) -> Result<T>,
    ) -> Result<T> {
        let deadline = Instant::now() + BUDGET;
        let mut cached = self.cached.lock().map_err(|_| "音源会话异常")?;
        if self.cancelled.load(Ordering::Relaxed) {
            return Err("已取消音源请求".into());
        }
        let engine = match cached.take() {
            Some(engine) if engine.code == source.code && engine.proxy.as_deref() == proxy => {
                engine
            }
            _ => Engine::new(source, proxy, self.cancelled.clone(), deadline)?,
        };
        engine.set_deadline(deadline);
        let result = run(&engine, deadline);
        engine.check(deadline)?;
        if result.is_ok() {
            *cached = Some(engine);
        }
        result
    }
}

struct Engine {
    code: String,
    proxy: Option<String>,
    context: Context,
    client: reqwest::blocking::Client,
    caps: Value,
    cancelled: Arc<AtomicBool>,
    pending: Arc<AtomicUsize>,
    replies: mpsc::Receiver<(usize, Result<Value>)>,
}

impl Engine {
    fn new(
        source: &Source,
        proxy: Option<&str>,
        cancelled: Arc<AtomicBool>,
        deadline: Instant,
    ) -> Result<Self> {
        let runtime = Runtime::new().map_err(|_| "无法初始化 JavaScript")?;
        runtime.set_memory_limit(24 * 1024 * 1024);
        runtime.set_max_stack_size(512 * 1024);
        let context = Context::full(&runtime).map_err(|_| "无法初始化音源脚本")?;
        let (tx, replies) = mpsc::channel();
        let mut engine = Self {
            code: source.code.clone(),
            proxy: proxy.map(str::to_owned),
            context,
            client: http(false, proxy)?,
            caps: Value::Null,
            cancelled,
            pending: Arc::default(),
            replies,
        };
        engine.set_deadline(deadline);
        engine.caps = engine.context.with(|ctx| {
            let client = engine.client.clone();
            let pending = engine.pending.clone();
            let next = AtomicUsize::new(1);
            let start = Function::new(ctx.clone(), move |url: String, options: String| {
                if pending.load(Ordering::Relaxed) >= MAX_PENDING {
                    return 0;
                }
                let id = next.fetch_add(1, Ordering::Relaxed);
                let tx = tx.clone();
                let client = client.clone();
                pending.fetch_add(1, Ordering::Relaxed);
                if std::thread::Builder::new().spawn(move || {
                    let _ = tx.send((id, request(&client, &url, &options)));
                }).is_err() {
                    pending.fetch_sub(1, Ordering::Relaxed);
                    return 0;
                }
                id
            }).map_err(|_| "无法初始化音源网络接口")?;
            let md5 = Function::new(ctx.clone(), |value: String| format!("{:x}", md5::compute(value)))
                .map_err(|_| "无法初始化音源工具")?;
            ctx.globals().set("__lxRequest", start).map_err(|_| "无法初始化音源网络接口")?;
            ctx.globals().set("__lxMd5", md5).map_err(|_| "无法初始化音源工具")?;
            let metadata = json!({"name": source.original_name(), "author": source.author, "version": source.version,
                "description": source.description, "homepage": source.homepage, "rawScript": source.code});
            ctx.globals().set("__lxMetadata", metadata.to_string()).map_err(|_| "无效的音源信息")?;
            ctx.eval::<(), _>(BRIDGE).map_err(|_| "无法初始化洛雪接口")?;
            ctx.eval::<(), _>(source.code.trim_start_matches('\u{feff}')).map_err(|_| "音源脚本执行失败")?;
            loop {
                engine.check(deadline)?;
                while ctx.execute_pending_job() { engine.check(deadline)?; }
                if let Ok(initialized) = ctx.eval::<String,_>("__lxCapabilities()") {
                    let caps: Value = serde_json::from_str(&initialized).map_err(|_| "无效的平台声明")?;
                    if !caps.is_object() { return Err("无效的平台声明".to_string()); }
                    return Ok(caps);
                }
                ctx.catch();
                if engine.pending.load(Ordering::Relaxed) == 0 { return Err("脚本没有声明支持的平台".into()); }
                engine.deliver(&ctx, engine.wait(&engine.replies, deadline)?)?;
            }
        })?;
        Ok(engine)
    }

    fn set_deadline(&self, deadline: Instant) {
        let cancelled = self.cancelled.clone();
        self.context
            .runtime()
            .set_interrupt_handler(Some(Box::new(move || {
                cancelled.load(Ordering::Relaxed) || Instant::now() >= deadline
            })));
    }

    fn check(&self, deadline: Instant) -> Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err("已取消音源请求".into());
        }
        if Instant::now() >= deadline {
            return Err("音源请求超时".into());
        }
        Ok(())
    }

    fn wait<T>(&self, rx: &mpsc::Receiver<T>, deadline: Instant) -> Result<T> {
        loop {
            self.check(deadline)?;
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(value) => return Ok(value),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err("音源网络任务已停止".into()),
            }
        }
    }

    fn deliver(&self, ctx: &Ctx<'_>, (id, result): (usize, Result<Value>)) -> Result<()> {
        self.pending.fetch_sub(1, Ordering::Relaxed);
        let data = result.unwrap_or_else(|error| json!({"error":error}));
        let deliver: Function = ctx
            .globals()
            .get("__lxComplete")
            .map_err(|_| "缺少音源回调")?;
        deliver
            .call((id, data.to_string()))
            .map_err(|_| "音源回调失败".into())
    }

    fn open_audio(&self, url: url::Url, deadline: Instant) -> Result<AudioStream> {
        self.check(deadline)?;
        let (tx, rx) = mpsc::channel();
        let client = self.client.clone();
        // Bound the wait for headers without shortening the stream's read timeout.
        std::thread::Builder::new()
            .spawn(move || {
                let _ = tx.send(StreamSource::Online(url).open_with_client(client));
            })
            .map_err(|_| "无法启动在线音频请求")?;
        self.wait(&rx, deadline)?
    }

    fn call(&self, ctx: &Ctx<'_>, payload: Value, deadline: Instant) -> Result<String> {
        for reply in self.replies.try_iter() {
            self.deliver(ctx, reply)?;
        }
        while ctx.execute_pending_job() {
            self.check(deadline)?;
        }
        let handler: Function = ctx
            .globals()
            .get("__lxHandle")
            .map_err(|_| "音源缺少请求处理器")?;
        let response: Promise = handler
            .call((payload.to_string(),))
            .map_err(|_| "音源请求失败")?;
        loop {
            self.check(deadline)?;
            if let Some(result) = response.result() {
                return result.map_err(|_| {
                    let error = ctx.catch();
                    let message = error
                        .as_exception()
                        .and_then(|e| e.message())
                        .unwrap_or_default()
                        .to_lowercase();
                    if message.contains("超时") || message.contains("timeout") {
                        "音源请求超时"
                    } else if message.contains("令牌") || message.contains("token") {
                        "音源令牌获取或验证失败"
                    } else {
                        "音源未返回播放链接"
                    }
                    .to_string()
                });
            }
            if !ctx.execute_pending_job() {
                if self.pending.load(Ordering::Relaxed) == 0 {
                    return Err("音源未完成播放请求".into());
                }
                self.deliver(ctx, self.wait(&self.replies, deadline)?)?;
            }
        }
    }

    fn resolve(
        &self,
        track: &Track,
        quality: usize,
        deadline: Instant,
    ) -> Result<(AudioStream, &'static str)> {
        let platform = &self.caps[track.platform.as_str()];
        let supports_url = platform["actions"]
            .as_array()
            .is_some_and(|actions| actions.iter().any(|action| action == "musicUrl"));
        let available = platform["qualitys"]
            .as_array()
            .filter(|_| supports_url)
            .ok_or("启用的音源不支持这首歌的平台")?;
        let mut last = "音源没有可用音质".to_string();
        let mut choices = QUALITIES[..=quality.min(QUALITIES.len() - 1)]
            .iter()
            .rev()
            .filter(|q| available.iter().any(|v| v == **q))
            .peekable();
        while let Some(&quality) = choices.next() {
            self.check(deadline)?;
            let payload = json!({"source":track.platform,"action":"musicUrl","info":{"type":quality,"musicInfo":track.info}});
            let attempt = if choices.peek().is_some() {
                deadline - FALLBACK_RESERVE
            } else {
                deadline
            };
            if Instant::now() >= attempt {
                continue;
            }
            self.set_deadline(attempt);
            let url = self
                .context
                .with(|ctx| self.call(&ctx, payload, attempt))
                .and_then(|url| web_url(&url));
            match url.and_then(|url| self.open_audio(url, attempt)) {
                Ok(stream) => return Ok((stream, quality)),
                Err(error) => last = format!("{quality}：{error}"),
            }
        }
        Err(last)
    }
}

fn request(client: &reqwest::blocking::Client, url: &str, options: &str) -> Result<Value> {
    let options: Value = serde_json::from_str(options).map_err(|_| "无效的请求参数")?;
    let method = options["method"]
        .as_str()
        .unwrap_or("GET")
        .to_ascii_uppercase()
        .parse()
        .map_err(|_| "无效的 HTTP 方法")?;
    let timeout = Duration::from_millis(options["timeout"].as_u64().unwrap_or(6000))
        .min(Duration::from_secs(6));
    if timeout.is_zero() {
        return Err("音源请求超时".into());
    }
    let mut request = client.request(method, web_url(url)?).timeout(timeout);
    if let Some(headers) = options["headers"].as_object() {
        for (name, value) in headers {
            if let Some(value) = value.as_str() {
                request = request.header(name, value);
            }
        }
    }
    if let Some(body) = options["body"].as_str() {
        request = request.body(body.to_owned());
    } else if options["body"].is_object() {
        request = request.json(&options["body"]);
    } else if options["form"].is_object() {
        request = request.form(&options["form"]);
    }
    let response = request.send().map_err(termune::network_error)?;
    let status = response.status().as_u16();
    let headers: serde_json::Map<_, _> = response
        .headers()
        .iter()
        .filter_map(|(name, value)| Some((name.to_string(), json!(value.to_str().ok()?))))
        .collect();
    let mut bytes = Vec::new();
    let limit = 2 * 1024 * 1024;
    response
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "读取音源响应失败")?;
    if bytes.len() as u64 > limit {
        return Err("音源响应超过 2 MiB".into());
    }
    let body: Value =
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)));
    Ok(json!({"statusCode": status, "headers": headers, "body": body}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn startup_requests_overlap_and_script_state_survives_track_changes() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut first = None;
            let mut probe = None;
            for _ in 0..5 {
                let (mut socket, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(&socket).lines();
                let line = lines.next().unwrap().unwrap();
                for header in lines {
                    if header.unwrap().is_empty() {
                        break;
                    }
                }
                if line.contains("/probe") {
                    probe = Some(socket);
                    continue;
                }
                if line.contains("/init") && first.is_none() {
                    first = Some(socket);
                    continue;
                }
                if let Some(mut other) = first.take() {
                    write!(
                        other,
                        "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n1"
                    )
                    .unwrap();
                }
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n1"
                )
                .unwrap();
            }
            assert!(probe.is_some());
        });
        let code = r#"
let count = 0;
let probeFinished = false;
lx.request('http://ADDR/probe', {}, () => { probeFinished = true; });
const init = Promise.all([1,2].map(() => new Promise((ok,fail) =>
    lx.request('http://ADDR/init', {timeout:1500}, err => err ? fail(err) : ok()))));
lx.on('request', async ({info}) => {
  await init;
  if (probeFinished) throw Error('waited for unrelated probe');
  if (++count !== info.musicInfo.songmid) throw Error('lost state');
  return 'http://ADDR/song';
});
lx.send('inited', {sources:{kw:{actions:['musicUrl'],qualitys:['128k']}}});
"#
        .replace("ADDR", &address.to_string());
        let source: Source = serde_json::from_value(
            json!({"name":"test","version":"","author":"","origin":"","code":code}),
        )
        .unwrap();
        let session = Session::default();
        session.capabilities(&source, None).unwrap();
        for id in [1, 2] {
            let mut track = super::super::parse_tracks(
                "kw",
                &[json!({"MUSICRID":"MUSIC_1","SONGNAME":"a","ARTIST":"b"})],
            )
            .pop()
            .unwrap();
            track.info["songmid"] = json!(id);
            session.resolve(&source, &track, 0, None).unwrap();
        }
        server.join().unwrap();
    }

    #[test]
    fn reset_invalidates_old_calls_and_source_changes_replace_the_vm() {
        let mut source: Source = serde_json::from_value(json!({
            "name":"test","version":"","author":"","origin":"",
            "code":"lx.on('request',()=>{}); lx.send('inited',{sources:{kw:{}}});"
        }))
        .unwrap();
        let mut session = Session::default();
        let old = session.clone();
        assert!(old.capabilities(&source, None).unwrap().get("kw").is_some());
        session.reset();
        assert!(old.capabilities(&source, None).is_err());
        session.capabilities(&source, None).unwrap();
        source.code = source.code.replace("kw", "wy");
        assert!(
            session
                .capabilities(&source, None)
                .unwrap()
                .get("wy")
                .is_some()
        );
        assert!(session.capabilities(&source, Some("http://[")).is_err());
    }
}
