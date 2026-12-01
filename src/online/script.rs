use super::{QUALITIES, Source, Track, http, web_url};
use rquickjs::{Context, Ctx, Function, Promise, Runtime};
use serde_json::{Value, json};
use std::{
    io::Read,
    time::{Duration, Instant},
};
use termune::{
    Result,
    stream::{AudioStream, StreamSource},
};

const BRIDGE: &str = include_str!("bridge.js");

pub fn capabilities(source: &Source, proxy: Option<&str>) -> Result<Value> {
    run(source, None, proxy, None).map(|(capabilities, _)| capabilities)
}

pub fn resolve(
    source: &Source,
    track: &Track,
    quality: usize,
    proxy: Option<&str>,
) -> Result<(AudioStream, &'static str)> {
    run(source, Some((track, quality)), proxy, None)
        .and_then(|(_, stream)| stream.ok_or("缺少播放链接".into()))
}

pub(super) fn resolve_cloud(
    source: &Source,
    track: &Track,
    audio: &reqwest::blocking::Client,
) -> Result<AudioStream> {
    run(
        source,
        Some((track, QUALITIES.len() - 1)),
        None,
        Some(audio),
    )?
    .1
    .map(|(stream, _)| stream)
    .ok_or("缺少播放链接".into())
}

type Resolution = (Value, Option<(AudioStream, &'static str)>);

fn run(
    source: &Source,
    track: Option<(&Track, usize)>,
    proxy: Option<&str>,
    audio: Option<&reqwest::blocking::Client>,
) -> Result<Resolution> {
    let runtime = Runtime::new().map_err(|_| "无法初始化 JavaScript")?;
    runtime.set_memory_limit(24 * 1024 * 1024);
    runtime.set_max_stack_size(512 * 1024);
    let client = http(false, proxy)?;
    let deadline = Instant::now() + Duration::from_secs(15);
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
    let context = Context::full(&runtime).map_err(|_| "无法初始化音源脚本")?;
    context.with(|ctx| {
        let script_client = client.clone();
        let request = Function::new(ctx.clone(), move |url: String, options: String| {
            request(&script_client, &url, &options, deadline).unwrap_or_else(|error| json!({"error": error})).to_string()
        }).map_err(|_| "无法初始化音源网络接口")?;
        let md5 = Function::new(ctx.clone(), |value: String| format!("{:x}", md5::compute(value)))
            .map_err(|_| "无法初始化音源工具")?;
        ctx.globals().set("__lxRequest", request).map_err(|_| "无法初始化音源网络接口")?;
        ctx.globals().set("__lxMd5", md5).map_err(|_| "无法初始化音源工具")?;
        let metadata = json!({"name": source.original_name(), "author": source.author, "version": source.version,
            "description": source.description, "homepage": source.homepage, "rawScript": source.code});
        ctx.globals().set("__lxMetadata", metadata.to_string()).map_err(|_| "无效的音源信息")?;
        ctx.eval::<(), _>(BRIDGE).map_err(|_| "无法初始化洛雪接口")?;
        ctx.eval::<(), _>(source.code.trim_start_matches('\u{feff}')).map_err(|_| "音源脚本执行失败")?;
        while Instant::now() < deadline && ctx.execute_pending_job() {}
        let initialized = ctx.eval::<String, _>("__lxCapabilities()").map_err(|_| "脚本没有声明支持的平台")?;
        let caps: Value = serde_json::from_str(&initialized).map_err(|_| "无效的平台声明")?;
        if !caps.is_object() {
            return Err("无效的平台声明".into());
        }
        let Some((track, quality)) = track else { return Ok((caps, None)); };
        let platform = &caps[track.platform.as_str()];
        let supports_url = platform["actions"].as_array()
            .is_some_and(|actions| actions.iter().any(|action| action == "musicUrl"));
        let available = platform["qualitys"].as_array().filter(|_| supports_url)
            .ok_or("启用的音源不支持这首歌的平台")?;
        for &quality in QUALITIES[..=quality.min(QUALITIES.len() - 1)].iter().rev() {
            if !available.iter().any(|declared| declared == quality) {
                continue;
            }
            let payload = json!({"source": track.platform, "action": "musicUrl",
                "info": {"type": quality, "musicInfo": track.info}});
            if Instant::now() >= deadline {
                break;
            }
            if let Ok(stream) = call(&ctx, payload)
                .and_then(|url| web_url(&url))
                .and_then(|url| StreamSource::Online(url).open_with_client(audio.unwrap_or(&client).clone()))
            {
                return Ok((caps, Some((stream, quality))));
            }
        }
        Err("音源未能提供可用的播放链接".into())
    })
}

fn call(ctx: &Ctx<'_>, payload: Value) -> Result<String> {
    let handler: Function = ctx
        .globals()
        .get("__lxHandle")
        .map_err(|_| "音源缺少请求处理器")?;
    let response: Promise = handler
        .call((payload.to_string(),))
        .map_err(|_| "音源请求失败")?;
    response
        .finish()
        .map_err(|_| "音源请求未返回播放链接".into())
}

fn request(
    client: &reqwest::blocking::Client,
    url: &str,
    options: &str,
    deadline: Instant,
) -> Result<Value> {
    let options: Value = serde_json::from_str(options).map_err(|_| "无效的请求参数")?;
    let method = options["method"]
        .as_str()
        .unwrap_or("GET")
        .to_ascii_uppercase()
        .parse()
        .map_err(|_| "无效的 HTTP 方法")?;
    let timeout = Duration::from_millis(options["timeout"].as_u64().unwrap_or(6000))
        .min(deadline.saturating_duration_since(Instant::now()))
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
