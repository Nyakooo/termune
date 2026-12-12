pub(super) mod network;
use super::{QUALITIES, Source, Track, web_url};
use network::Network;
use rquickjs::{Context, Ctx, Function, Promise, Runtime};
use serde_json::{Value, json};
use std::{
    io::Write,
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
const BUDGET: Duration = Duration::from_secs(15);

fn attempt_deadline(now: Instant, deadline: Instant, remaining: usize) -> Instant {
    let share = deadline.saturating_duration_since(now) / (remaining as u32 + 1);
    deadline - share.min(Duration::from_secs(3)) * remaining as u32
}

fn log_event(stage: &str, quality: &str, result: &str, started: Instant) {
    let Some(path) = std::env::var_os("TERMUNE_LX_LOG").filter(|p| !p.is_empty()) else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let line = format!(
            "{timestamp} stage={stage} quality={quality} result={result} elapsed_ms={}\n",
            started.elapsed().as_millis()
        );
        let _ = file.write_all(line.as_bytes());
    }
}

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
        let mut cached = self.cached.lock().map_err(|_| "音源会话异常")?;
        if self.cancelled.load(Ordering::Relaxed) {
            return Err("已取消音源请求".into());
        }
        let (mut engine, started) = match cached.take() {
            Some(engine) if engine.code == source.code && engine.proxy.as_deref() == proxy => {
                (engine, None)
            }
            _ => {
                let started = Instant::now();
                let engine = Engine::new(source, proxy, self.cancelled.clone());
                if engine.is_err() {
                    log_event("init", "-", "failed", started);
                }
                (engine?, Some(started))
            }
        };
        let deadline = Instant::now() + BUDGET;
        if let Some(started) = started {
            let init = engine.init(source, deadline);
            log_event(
                "init",
                "-",
                if init.is_ok() { "ok" } else { "failed" },
                started,
            );
            init?;
        }
        engine.set_deadline(deadline);
        let result = run(&engine, deadline);
        engine.check(deadline)?;
        *cached = Some(engine);
        result
    }
}

struct Engine {
    code: String,
    proxy: Option<String>,
    context: Context,
    network: Arc<Network>,
    caps: Value,
    cancelled: Arc<AtomicBool>,
    pending: Arc<AtomicUsize>,
    replies: mpsc::Receiver<(usize, Result<Value>)>,
}

impl Engine {
    fn new(source: &Source, proxy: Option<&str>, cancelled: Arc<AtomicBool>) -> Result<Self> {
        let runtime = Runtime::new().map_err(|_| "无法初始化 JavaScript")?;
        runtime.set_memory_limit(24 * 1024 * 1024);
        runtime.set_max_stack_size(512 * 1024);
        let context = Context::full(&runtime).map_err(|_| "无法初始化音源脚本")?;
        let (tx, replies) = mpsc::channel();
        Ok(Self {
            code: source.code.clone(),
            proxy: proxy.map(str::to_owned),
            context,
            network: Arc::new(Network::new(proxy, tx)?),
            caps: Value::Null,
            cancelled,
            pending: Arc::default(),
            replies,
        })
    }

    fn init(&mut self, source: &Source, deadline: Instant) -> Result<()> {
        self.set_deadline(deadline);
        let engine = &*self;
        let failed = |message: &str| {
            engine
                .check(deadline)
                .err()
                .unwrap_or_else(|| message.to_string())
        };
        let caps = engine.context.with(|ctx| {
            let network = engine.network.clone();
            let pending = engine.pending.clone();
            let next = AtomicUsize::new(1);
            let start = Function::new(ctx.clone(), move |url: String, options: String| {
                if pending.load(Ordering::Relaxed) >= MAX_PENDING {
                    return 0;
                }
                let id = next.fetch_add(1, Ordering::Relaxed);
                if !network.start(id, url, options) {
                    return 0;
                }
                pending.fetch_add(1, Ordering::Relaxed);
                id
            }).map_err(|_| "无法初始化音源网络接口")?;
            let md5 = Function::new(ctx.clone(), |value: String| format!("{:x}", md5::compute(value)))
                .map_err(|_| "无法初始化音源工具")?;
            ctx.globals().set("__lxRequest", start).map_err(|_| "无法初始化音源网络接口")?;
            ctx.globals().set("__lxMd5", md5).map_err(|_| "无法初始化音源工具")?;
            let metadata = json!({"name": source.original_name(), "author": source.author, "version": source.version,
                "description": source.description, "homepage": source.homepage, "rawScript": source.code});
            ctx.globals().set("__lxMetadata", metadata.to_string()).map_err(|_| "无效的音源信息")?;
            ctx.eval::<(), _>(BRIDGE).map_err(|_| failed("无法初始化洛雪接口"))?;
            ctx.eval::<(), _>(source.code.trim_start_matches('\u{feff}')).map_err(|_| failed("音源脚本执行失败"))?;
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
        self.caps = caps;
        Ok(())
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
        // A failing probe callback must not reject an independent musicUrl promise.
        if deliver.call::<_, ()>((id, data.to_string())).is_err() {
            ctx.catch();
            log_event("callback", "-", "exception", Instant::now());
        }
        Ok(())
    }

    fn open_audio(&self, url: url::Url, deadline: Instant) -> Result<AudioStream> {
        self.check(deadline)?;
        StreamSource::Online(url).open_cancellable(
            self.network.client(),
            network::runtime()?,
            &self.cancelled,
            deadline,
        )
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
            .copied()
            .collect::<Vec<_>>()
            .into_iter();
        while let Some(quality) = choices.next() {
            self.check(deadline)?;
            let payload = json!({"source":track.platform,"action":"musicUrl","info":{"type":quality,"musicInfo":track.info}});
            let started = Instant::now();
            let attempt = attempt_deadline(started, deadline, choices.len());
            self.set_deadline(attempt);
            let url = self
                .context
                .with(|ctx| self.call(&ctx, payload, attempt))
                .and_then(|url| web_url(&url));
            let stage = if url.is_ok() { "audio" } else { "resolve" };
            match url.and_then(|url| self.open_audio(url, attempt)) {
                Ok(stream) => {
                    log_event(stage, quality, "ok", started);
                    return Ok((stream, quality));
                }
                Err(error) => {
                    let reason = if self.cancelled.load(Ordering::Relaxed) {
                        "cancelled"
                    } else if Instant::now() >= attempt || error.contains("超时") {
                        "timeout"
                    } else if error.contains("令牌") {
                        "token"
                    } else {
                        "failed"
                    };
                    log_event(stage, quality, reason, started);
                    last = format!("{quality}：{error}");
                }
            }
        }
        Err(last)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.network.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn slow_high_quality_still_leaves_time_for_every_lower_quality() {
        let start = Instant::now();
        let end = start + BUDGET;
        let mut now = start;
        for remaining in (0..4).rev() {
            let attempt = attempt_deadline(now, end, remaining);
            assert!(attempt.duration_since(now) >= Duration::from_secs(3));
            now = attempt;
        }
        assert_eq!(now, end);
    }

    fn fixture(code: &str) -> Source {
        serde_json::from_value(
            json!({"name":"test","version":"","author":"","origin":"","code":code}),
        )
        .unwrap()
    }

    #[test]
    fn unrelated_callback_failure_does_not_abort_resolution() {
        let source = fixture(
            r#"
            lx.request('invalid', {}, () => { throw Error('probe failed'); });
            lx.on('request', () => 'https://example.invalid/audio');
            lx.send('inited', {sources: {kw: {}}});
        "#,
        );
        let deadline = Instant::now() + BUDGET;
        let mut engine = Engine::new(&source, None, Arc::default()).unwrap();
        engine.init(&source, deadline).unwrap();
        let reply = engine.wait(&engine.replies, deadline).unwrap();
        engine.context.with(|ctx| {
            engine.deliver(&ctx, reply).unwrap();
            assert_eq!(
                engine.call(&ctx, json!({}), deadline).unwrap(),
                "https://example.invalid/audio"
            );
        });
    }

    #[test]
    fn ordinary_song_error_keeps_the_warm_session() {
        let source = fixture(
            r#"
            let calls = 0;
            lx.on('request', () => { if (++calls === 1) throw Error('missing'); return 'ready'; });
            lx.send('inited', {sources: {kw: {}}});
        "#,
        );
        let session = Session::default();
        let call = || {
            session.with_engine(&source, None, |engine, deadline| {
                engine
                    .context
                    .with(|ctx| engine.call(&ctx, json!({}), deadline))
            })
        };
        assert!(call().is_err());
        assert_eq!(call().unwrap(), "ready");
    }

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
    #[test]
    fn init_reports_timeout_instead_of_bridge_failure() {
        let source = fixture("lx.on('request',()=>{}); lx.send('inited',{sources:{kw:{}}});");
        let mut engine = Engine::new(&source, None, Arc::default()).unwrap();
        assert_eq!(
            engine.init(&source, Instant::now()).unwrap_err(),
            "音源请求超时"
        );
    }
}
