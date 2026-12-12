use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    blocking::{Client, Response},
    header::{CONTENT_TYPE, COOKIE, HeaderValue, SET_COOKIE},
    redirect::Policy,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    error::Error,
    io::{self, Read},
    time::Duration,
};
use url::Url;

pub mod connection;
pub mod credentials;
pub mod library;
pub mod stream;
pub mod update;

pub type Result<T> = std::result::Result<T, String>;
const API: &str = "/music/api/v1";
const MAX_JSON: u64 = 1024 * 1024;
pub const ACCESS_CODE_PATH_NOT_FOUND: &str = "代理路径下未找到访问码验证入口（HTTP 404）";
pub(crate) const ACCESS_CODE_RECONNECT: &str = "飞牛要求验证访问码，请重新连接";

pub fn hash_password(password: &str) -> String {
    format!("{:x}", Sha256::digest(password.as_bytes()))
}

pub fn random_id() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::getrandom(&mut bytes).map_err(|_| "系统随机数不可用")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn validate_id(id: &str) -> Result<String> {
    let id = id.trim().to_ascii_lowercase();
    if id.is_empty()
        || id.len() > 63
        || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || id.starts_with('-')
        || id.ends_with('-')
    {
        return Err("请输入 FN ID 本身（字母、数字、内部连字符），无需域名或 URL".into());
    }
    Ok(id)
}

/// Loads the OS trust store once; on macOS each load queries the keychain and can take seconds.
fn native_roots() -> &'static [reqwest::Certificate] {
    static ROOTS: std::sync::OnceLock<Vec<reqwest::Certificate>> = std::sync::OnceLock::new();
    ROOTS.get_or_init(|| {
        rustls_native_certs::load_native_certs()
            .certs
            .iter()
            .filter_map(|cert| reqwest::Certificate::from_der(cert).ok())
            .collect()
    })
}

#[allow(clippy::disallowed_methods)]
pub fn http_builder() -> reqwest::ClientBuilder {
    native_roots().iter().cloned().fold(
        reqwest::Client::builder().tls_built_in_native_certs(false),
        reqwest::ClientBuilder::add_root_certificate,
    )
}

#[allow(clippy::disallowed_methods)]
pub fn blocking_http_builder() -> reqwest::blocking::ClientBuilder {
    native_roots().iter().cloned().fold(
        Client::builder().tls_built_in_native_certs(false),
        reqwest::blocking::ClientBuilder::add_root_certificate,
    )
}

pub fn client(seconds: u64) -> Result<Client> {
    blocking_http_builder()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(seconds))
        .user_agent("Termune/0.1 login-probe")
        .build()
        .map_err(|_| "HTTP 客户端初始化失败".into())
}

pub fn network_error(e: reqwest::Error) -> String {
    if e.is_timeout() {
        "请求超时"
    } else if e.is_connect() {
        let mut cause = e.source();
        while let Some(error) = cause {
            if let Some(error) = error.downcast_ref::<io::Error>() {
                let reason = match error.kind() {
                    io::ErrorKind::ConnectionRefused => Some("连接被拒绝"),
                    io::ErrorKind::ConnectionReset => Some("连接被重置"),
                    io::ErrorKind::NetworkUnreachable => Some("网络不可达"),
                    io::ErrorKind::HostUnreachable => Some("主机不可达"),
                    io::ErrorKind::InvalidData => Some("连接握手收到无效数据"),
                    io::ErrorKind::UnexpectedEof => Some("连接握手提前中断"),
                    _ => None,
                };
                if let Some(reason) = reason {
                    return reason.into();
                }
                if let Some(code) = error.raw_os_error() {
                    return format!("连接失败（系统错误 {code}）");
                }
            }
            // Match known connector errors without showing arbitrary error text or URLs.
            match error.to_string().as_str() {
                "tunnel error: proxy authorization required" => return "代理要求身份认证".into(),
                "tunnel error: unsuccessful" => return "代理拒绝建立 HTTPS 隧道".into(),
                "tunnel error: unexpected end of file" => return "代理提前关闭 HTTPS 隧道".into(),
                _ => {}
            }
            cause = error.source();
        }
        "连接失败（检查代理、DNS、网络、端口和 TLS 证书）"
    } else {
        "HTTP 请求失败"
    }
    .into()
}

// Never expose server messages, response bodies, signed URLs, cookies or reqwest URLs.
pub fn response_json(response: Response) -> Result<Value> {
    match parse_response(response)? {
        ApiResponse::Json(value) => Ok(value),
        ApiResponse::AccessCode => Err(ACCESS_CODE_RECONNECT.into()),
    }
}

pub(crate) enum ApiResponse {
    Json(Value),
    AccessCode,
}

pub(crate) fn parse_response(response: Response) -> Result<ApiResponse> {
    let status = response.status();
    let html = response.headers().get(CONTENT_TYPE).is_some_and(|value| {
        value.to_str().is_ok_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("text/html"))
        })
    });
    let access_page_possible =
        html && (status.is_success() || matches!(status.as_u16(), 401 | 403));
    let status_error = || {
        format!(
            "HTTP {}{}",
            status.as_u16(),
            if status.is_redirection() {
                "：认证请求不转发，请重新执行地址发现"
            } else {
                ""
            }
        )
    };
    if !status.is_success() && !access_page_possible {
        return Err(status_error());
    }
    let mut bytes = Vec::new();
    response
        .take(MAX_JSON + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| {
            if status.is_success() {
                "读取响应失败".to_owned()
            } else {
                status_error()
            }
        })?;
    if bytes.len() as u64 > MAX_JSON {
        return Err(if status.is_success() {
            "JSON 响应超过 1 MiB 限制".into()
        } else {
            status_error()
        });
    }
    if access_page_possible
        && [
            b"/access_code_verify".as_slice(),
            b"x-access-code",
            b"x-access-source",
        ]
        .iter()
        .all(|marker| bytes.windows(marker.len()).any(|window| window == *marker))
    {
        return Ok(ApiResponse::AccessCode);
    }
    if !status.is_success() {
        return Err(status_error());
    }
    serde_json::from_slice(&bytes)
        .map(ApiResponse::Json)
        .map_err(|_| "响应不是有效 JSON（可能是远程连接页或安全码页面）".into())
}

pub fn business_data(value: Value) -> Result<Value> {
    match value.get("code").and_then(Value::as_i64) {
        Some(0) => value
            .get("data")
            .filter(|d| !d.is_null())
            .cloned()
            .ok_or("成功响应缺少 data".into()),
        Some(120001) => Err("业务码 120001：音乐账号或密码错误".into()),
        Some(401) => Err("会话失效，请重新登录（业务码 401）".into()),
        Some(_)
            if value["msg"]
                .as_str()
                .is_some_and(|s| s.to_ascii_lowercase().contains("invalid token")) =>
        {
            Err("会话失效，请重新登录（INVALID TOKEN）".into())
        }
        Some(code) => Err(format!("业务码 {code}（为避免泄露凭据，不输出原始消息）")),
        None => Err("响应缺少有效业务 code".into()),
    }
}

pub fn discovery_headers(id: &str, body: &str, nonce: &str, timestamp: &str) -> (String, String) {
    // Protocol values from the official FN Connect web client, not account secrets.
    let raw = format!(
        "NDzZTVxnRKP8Z0jXg1VAMonaG8akvh_/api/v1/fn/con_{nonce}_{timestamp}_{:x}_zIGtkc3dqZnJpd29qZXJqa2w7c",
        md5::compute(body)
    );
    (
        format!(
            "nonce={nonce}&timestamp={timestamp}&sign={:x}",
            md5::compute(raw)
        ),
        hash_password(&format!("trim_connect`{id}`{timestamp}`anna")),
    )
}

pub fn discover(client: &Client, id: &str) -> Result<Value> {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "系统时钟错误")?
        .as_millis()
        .to_string();
    let random = random_id()?;
    let nonce = (100000 + u32::from_str_radix(&random[..6], 16).unwrap() % 900000).to_string();
    let body = json!({"fnId": id}).to_string();
    let (authx, sign) = discovery_headers(id, &body, &nonce, &timestamp);
    let response = client
        .post("https://fnos.net/api/v1/fn/con")
        .header("Content-Type", "application/json")
        .header("authx", authx)
        .header("fn-sign", sign)
        .body(body)
        .send()
        .map_err(network_error)?;
    let value = response_json(response)?;
    match value["code"].as_i64() {
        Some(3000006 | 3000037) => {
            Err("FN ID 未找到，请检查 ID 是否正确以及 FN Connect 是否启用".into())
        }
        Some(3000009) => Err("FN Connect 报告网络不可达，请检查 NAS 在线状态".into()),
        _ => business_data(value),
    }
}

#[derive(Clone)]
pub struct Candidate {
    pub base: Url,
    pub relay: bool,
    pub label: &'static str,
    access_cookie: Option<AccessCookie>,
}

#[derive(Clone)]
struct AccessCookie {
    value: String,
    path: String,
}

pub enum Probe {
    Ready(Candidate, Value),
    AccessCode(Candidate),
}

fn is_lan_ip(addr: std::net::IpAddr) -> bool {
    match addr {
        std::net::IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        std::net::IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

fn is_lan_ip_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => is_lan_ip(ip.into()),
        Some(url::Host::Ipv6(ip)) => is_lan_ip(ip.into()),
        _ => false,
    }
}

fn strings<'a>(data: &'a Value, key: &str) -> Vec<&'a str> {
    data[key]
        .as_array()
        .map(|v| v.iter().filter_map(Value::as_str).take(16).collect())
        .unwrap_or_default()
}

pub fn candidates(data: &Value, allow_http: bool) -> Vec<Candidate> {
    let mut result = Vec::new();
    let https = data["port"]["httpsPort"]
        .as_u64()
        .filter(|p| *p > 0 && *p <= 65535)
        .unwrap_or(5667);
    let http = data["port"]["httpPort"]
        .as_u64()
        .filter(|p| *p > 0 && *p <= 65535)
        .unwrap_or(5666);
    for (key, label) in [
        ("ipv4", "局域网 IPv4"),
        ("ipv6", "局域网 IPv6"),
        ("publicIpv6", "公网 IPv6"),
        ("publicIpv4", "公网 IPv4"),
    ] {
        if key == "publicIpv6" && data["forbbidPublicIpv6"] == true {
            continue;
        }
        for ip in strings(data, key) {
            let Ok(addr) = ip.parse::<std::net::IpAddr>() else {
                continue;
            };
            let host = match addr {
                std::net::IpAddr::V6(_) => format!("[{addr}]"),
                _ => addr.to_string(),
            };
            for (scheme, port) in [("https", https), ("http", http)] {
                // HTTP requires an explicit opt-in and an actual local IP.
                if scheme == "http"
                    && (!allow_http || !is_lan_ip(addr) || !matches!(key, "ipv4" | "ipv6"))
                {
                    continue;
                }
                if let Ok(base) = Url::parse(&format!("{scheme}://{host}:{port}")) {
                    result.push(Candidate::new(base, false, label));
                }
            }
        }
    }
    for (key, label, relay) in [
        ("ddns", "DDNS HTTPS", false),
        ("fn", "FN Connect 中继", true),
    ] {
        for host in strings(data, key) {
            let Ok(base) = Url::parse(&format!("https://{host}")) else {
                continue;
            };
            if base.host_str().is_none()
                || !base.username().is_empty()
                || base.password().is_some()
                || base.path() != "/"
                || base.query().is_some()
                || base.fragment().is_some()
            {
                continue;
            }
            result.push(Candidate::new(base, relay, label));
        }
    }
    result
}

pub fn cookie(relay: bool, token: Option<&str>) -> Result<String> {
    let mut parts = Vec::new();
    if relay {
        parts.push("mode=relay".to_owned());
    }
    if let Some(token) = token {
        if !valid_cookie_value(token) {
            return Err("服务器返回无效 Token 格式".into());
        }
        parts.push(format!("music-token={token}"));
    }
    Ok(parts.join("; "))
}

fn valid_cookie_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| matches!(b, 0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e))
}

impl Candidate {
    pub fn new(base: Url, relay: bool, label: &'static str) -> Self {
        Self {
            base,
            relay,
            label,
            access_cookie: None,
        }
    }

    pub(crate) fn cookie_header(&self, url: &Url, token: Option<&str>) -> Result<HeaderValue> {
        let mut value = cookie(self.relay, token)?;
        if let Some(access) = &self.access_cookie
            && self.base.origin() == url.origin()
            && cookie_path_matches(&access.path, url.path())
        {
            if !value.is_empty() {
                value.push_str("; ");
            }
            value.push_str("os-access-code=");
            value.push_str(&access.value);
        }
        let mut header = HeaderValue::from_str(&value).map_err(|_| "Cookie 格式错误")?;
        header.set_sensitive(true);
        Ok(header)
    }

    pub(crate) fn sends_media_credentials_to(&self, url: &Url) -> bool {
        self.base.origin() == url.origin()
            && (self.access_cookie.is_none() || self.includes_path(url.path()))
    }

    fn includes_path(&self, path: &str) -> bool {
        let prefix = self.base.path().trim_end_matches('/');
        if !prefix.is_empty()
            && (path.contains(';')
                || path.as_bytes().windows(3).any(|bytes| {
                    [b"%2f", b"%5c", b"%25", b"%3b", b"%3f", b"%23", b"%00"]
                        .iter()
                        .any(|encoded| bytes.eq_ignore_ascii_case(*encoded))
                }))
        {
            return false;
        }
        path.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }

    pub fn verify_access_code(
        &self,
        client: &Client,
        code: &str,
        allow_http: bool,
    ) -> Result<Self> {
        self.verify_access_code_at(client, code, allow_http, false)
    }

    pub fn verify_access_code_at(
        &self,
        client: &Client,
        code: &str,
        allow_http: bool,
        origin_root: bool,
    ) -> Result<Self> {
        let https = self.base.scheme() == "https";
        if !(https || self.base.scheme() == "http" && allow_http && is_lan_ip_host(&self.base)) {
            return Err("访问码验证需使用 HTTPS 或已允许的局域网 HTTP 地址".into());
        }
        let code = code.trim();
        if code.is_empty() {
            return Err("请输入飞牛访问码".into());
        }
        let prefix = self.base.path().trim_end_matches('/');
        let mut url = self.base.clone();
        if origin_root {
            url.set_path("/access_code_verify");
        } else {
            url.set_path(&format!("{prefix}/access_code_verify"));
        }
        let mut header =
            HeaderValue::from_str(&STANDARD.encode(code)).map_err(|_| "访问码格式无效")?;
        header.set_sensitive(true);
        let response = client
            .get(url.clone())
            .header("X-Access-Code", header)
            .header("X-Access-Source", "web")
            .header(COOKIE, self.cookie_header(&url, None)?)
            .send()
            .map_err(network_error)?;
        match response.status().as_u16() {
            404 if !origin_root && !prefix.is_empty() => {
                return Err(ACCESS_CODE_PATH_NOT_FOUND.into());
            }
            401 | 403 | 404 => return Err("飞牛访问码验证未通过，请核对访问码和 NAS 地址".into()),
            429 => return Err("访问码尝试过于频繁，请稍后重试".into()),
            _ if !response.status().is_success() => {
                return Err(format!(
                    "飞牛访问码验证失败（HTTP {}）",
                    response.status().as_u16()
                ));
            }
            _ => {}
        }
        let (access, secure, path) = response
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|header| header.to_str().ok())
            .find_map(|header| {
                let mut parts = header.split(';');
                let value = parts.next()?.trim().strip_prefix("os-access-code=")?;
                if !valid_cookie_value(value) {
                    return None;
                }
                let mut secure = false;
                let mut path = None;
                for attr in parts.map(str::trim) {
                    if attr.eq_ignore_ascii_case("secure") {
                        secure = true;
                    } else if let Some((name, value)) = attr.split_once('=')
                        && name.trim().eq_ignore_ascii_case("path")
                    {
                        path = Some(value.trim()).filter(|value| value.starts_with('/'));
                    }
                }
                Some((value, secure, path))
            })
            .ok_or("飞牛访问码验证响应缺少有效的会话 Cookie")?;
        if secure && !https {
            return Err("NAS 返回的访问码会话要求 HTTPS，请使用 HTTPS 地址".into());
        }
        let path = path.unwrap_or_else(|| {
            url.path().rsplit_once('/').map_or(
                "/",
                |(path, _)| {
                    if path.is_empty() { "/" } else { path }
                },
            )
        });
        if !cookie_path_matches(path, self.endpoint("/")?.path()) {
            return Err("访问码 Cookie 的路径未覆盖飞牛音乐接口，请检查反向代理设置".into());
        }
        let mut candidate = self.clone();
        candidate.access_cookie = Some(AccessCookie {
            value: access.to_owned(),
            path: path.to_owned(),
        });
        Ok(candidate)
    }

    pub(crate) fn endpoint(&self, path: &str) -> Result<Url> {
        Url::parse(&format!(
            "{}{API}{path}",
            self.base.as_str().trim_end_matches('/')
        ))
        .map_err(|_| "API URL 错误".into())
    }
    pub fn get(&self, client: &Client, path: &str, token: Option<&str>) -> Result<Value> {
        let url = self.endpoint(path)?;
        let response = client
            .get(url.clone())
            .header(COOKIE, self.cookie_header(&url, token)?)
            .send()
            .map_err(network_error)?;
        business_data(response_json(response)?)
    }

    // Only unauthenticated discovery GETs may follow redirects. Cookie is rebuilt
    // per hop, never transferred; the chosen endpoint is fixed before login.
    pub fn probe_route(&self, client: &Client) -> Result<Probe> {
        let mut candidate = self.clone();
        for _ in 0..=5 {
            let url = candidate.endpoint("/sys/config")?;
            let response = client
                .get(url.clone())
                .header(COOKIE, candidate.cookie_header(&url, None)?)
                .send()
                .map_err(network_error)?;
            if response.status().is_redirection() {
                let location = response
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .ok_or("跳转缺少 Location")?;
                let mut target = url.join(location).map_err(|_| "跳转 URL 错误")?;
                if target.scheme() != "https"
                    || !target.username().is_empty()
                    || target.password().is_some()
                    || target.query().is_some()
                    || target.fragment().is_some()
                {
                    return Err("拒绝不安全的跳转目标".into());
                }
                let path = target
                    .path()
                    .strip_suffix(&format!("{API}/sys/config"))
                    .ok_or("跳转未指向音乐 API（可能需要安全码）")?
                    .to_owned();
                // Reject cross-origin redirects; the caller independently probes
                // other endpoints from the official discovery response.
                if target.origin() != candidate.base.origin() {
                    return Err(if self.label == connection::MANUAL_ROUTE {
                        "地址发生跨源跳转，请填写最终的 HTTPS 地址"
                    } else {
                        "跨源跳转：继续探测官方返回的其他候选"
                    }
                    .into());
                }
                if candidate.access_cookie.is_some()
                    && path.trim_end_matches('/') != candidate.base.path().trim_end_matches('/')
                {
                    return Err("飞牛音乐接口改变了已验证的路径，请填写最终 NAS 地址".into());
                }
                target.set_path(&path);
                candidate.base = target;
                continue;
            }
            if candidate.label == connection::MANUAL_ROUTE
                && response.status() == reqwest::StatusCode::NOT_FOUND
            {
                return Err(if connection::has_login_suffix(&candidate.base) {
                    "HTTP 404 · 请去掉地址末尾的 /login"
                } else {
                    "HTTP 404 · 请检查 NAS 地址或反向代理路径"
                }
                .into());
            }
            return match parse_response(response)? {
                ApiResponse::Json(value) => Ok(Probe::Ready(candidate, business_data(value)?)),
                ApiResponse::AccessCode if self.includes_path(candidate.base.path()) => {
                    Ok(Probe::AccessCode(candidate))
                }
                ApiResponse::AccessCode => {
                    Err("访问码页面超出填写的 NAS 路径，请核对最终 NAS 地址".into())
                }
            };
        }
        Err("跳转超过 5 次".into())
    }

    pub fn probe(&self, client: &Client) -> Result<(Self, Value)> {
        match self.probe_route(client)? {
            Probe::Ready(candidate, value) => Ok((candidate, value)),
            Probe::AccessCode(_) => Err("飞牛要求验证访问码".into()),
        }
    }

    pub fn login(
        &self,
        client: &Client,
        username: &str,
        password: &str,
        device_id: &str,
    ) -> Result<Session> {
        let url = self.endpoint("/user/password-login")?;
        let response = client.post(url.clone()).header(COOKIE, self.cookie_header(&url, None)?)
            .json(&json!({"username": username, "password": hash_password(password), "deviceId": device_id}))
            .send().map_err(network_error)?;
        let data = business_data(response_json(response)?)?;
        let token = data["userToken"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("登录响应缺少 Token")?;
        self.restore(client, token.to_owned())
    }

    pub fn restore(&self, client: &Client, token: String) -> Result<Session> {
        let me = self.get(client, "/user/me", Some(&token))?;
        let user = me.get("user").unwrap_or(&me);
        if user["guid"].as_str().is_none_or(str::is_empty)
            || user["name"].as_str().is_none_or(str::is_empty)
        {
            return Err("user/me 未返回有效 name 和 guid；需核对真实 API 结构".into());
        }
        Ok(Session {
            candidate: self.clone(),
            token,
            user: me,
        })
    }
}

fn cookie_path_matches(cookie_path: &str, request_path: &str) -> bool {
    request_path
        .strip_prefix(cookie_path)
        .is_some_and(|suffix| {
            suffix.is_empty() || cookie_path.ends_with('/') || suffix.starts_with('/')
        })
}

// Deliberately no Debug/Serialize implementation: never print a session token.
#[derive(Clone)]
pub struct Session {
    candidate: Candidate,
    token: String,
    pub user: Value,
}

pub fn is_auth_error(error: &str) -> bool {
    error.contains("HTTP 401") || error.contains("会话失效")
}

#[cfg(test)]
mod access_tests {
    use super::*;

    #[test]
    fn access_session_sends_both_cookies_only_to_the_selected_route() {
        let mut route = Candidate::new("https://nas.example/nas".parse().unwrap(), true, "test");
        route.access_cookie = Some(AccessCookie {
            value: "access-fixture".into(),
            path: "/nas/music/".into(),
        });
        let api = route.endpoint("/track/stream").unwrap();
        let headers = library::resource_headers(&route, &api, "music-fixture").unwrap();
        assert_eq!(
            headers[COOKIE],
            "mode=relay; music-token=music-fixture; os-access-code=access-fixture"
        );
        assert!(headers[COOKIE].is_sensitive());
        let outside_cookie_path = "https://nas.example/nas/stream".parse().unwrap();
        let headers =
            library::resource_headers(&route, &outside_cookie_path, "music-fixture").unwrap();
        assert_eq!(headers[COOKIE], "mode=relay; music-token=music-fixture");
        for address in [
            "https://nas.example/nas-other/music/track",
            "https://nas.example/nas/%2e%2e%2fother/stream",
            "https://nas.example/nas/%252e%252e%255cother/stream",
            "https://nas.example/nas/..;/other/stream",
            "https://nas.example/media",
            "https://cdn.example/nas/music/track",
            "http://nas.example/nas/music/track",
        ] {
            let headers =
                library::resource_headers(&route, &address.parse().unwrap(), "music-fixture")
                    .unwrap();
            assert!(!headers.contains_key(COOKIE));
        }
    }
}
