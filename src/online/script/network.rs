use super::super::{USER_AGENT, web_url};
use reqwest::Client;
use serde_json::{Value, json};
use std::{
    sync::{Mutex, OnceLock, mpsc},
    time::Duration,
};
use termune::Result;
use tokio::{
    runtime::{Builder, Runtime},
    task::JoinSet,
};

pub(crate) fn runtime() -> Result<&'static Runtime> {
    static RUNTIME: OnceLock<Result<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(|_| "无法初始化音源网络任务".into())
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub(in crate::online) fn client_builder(proxy: Option<&str>) -> Result<reqwest::ClientBuilder> {
    let mut builder = termune::http_builder()
        .read_timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::limited(4))
        .user_agent(USER_AGENT);
    if let Some(address) = proxy {
        builder = builder.proxy(reqwest::Proxy::all(address).map_err(|_| "无效的洛雪代理地址")?);
    }
    Ok(builder)
}

pub(super) struct Network {
    runtime: &'static Runtime,
    client: Client,
    replies: mpsc::Sender<(usize, Result<Value>)>,
    tasks: Mutex<JoinSet<()>>,
}

impl Network {
    pub(super) fn new(
        proxy: Option<&str>,
        replies: mpsc::Sender<(usize, Result<Value>)>,
    ) -> Result<Self> {
        Ok(Self {
            runtime: runtime()?,
            client: client_builder(proxy)?
                .build()
                .map_err(|_| "在线 HTTP 客户端初始化失败")?,
            replies,
            tasks: Mutex::new(JoinSet::new()),
        })
    }

    pub(super) fn client(&self) -> Client {
        self.client.clone()
    }

    pub(super) fn start(&self, id: usize, url: String, options: String) -> bool {
        let Ok(mut tasks) = self.tasks.lock() else {
            return false;
        };
        while tasks.try_join_next().is_some() {}
        if tasks.len() >= super::MAX_PENDING {
            return false;
        }
        let client = self.client();
        let replies = self.replies.clone();
        tasks.spawn_on(
            async move {
                let result = request(&client, &url, &options).await;
                let _ = replies.send((id, result));
            },
            self.runtime.handle(),
        );
        true
    }

    pub(super) fn cancel(&self) {
        if let Ok(mut tasks) = self.tasks.lock() {
            *tasks = JoinSet::new();
        }
    }
}

async fn request(client: &Client, url: &str, options: &str) -> Result<Value> {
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
    let mut response = request.send().await.map_err(termune::network_error)?;
    let status = response.status().as_u16();
    let headers: serde_json::Map<_, _> = response
        .headers()
        .iter()
        .filter_map(|(name, value)| Some((name.to_string(), json!(value.to_str().ok()?))))
        .collect();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(termune::network_error)? {
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err("音源响应超过 2 MiB".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let body: Value =
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)));
    Ok(json!({"statusCode": status, "headers": headers, "body": body}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;

    #[test]
    fn cancelling_a_pending_request_closes_its_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/pending", listener.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        let network = Network::new(None, tx).unwrap();
        let (ready, wait) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            for line in BufReader::new(&socket).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            ready.send(()).unwrap();
            match socket.read(&mut [0]) {
                Ok(n) => assert_eq!(n, 0),
                Err(e) => assert!(matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                )),
            }
        });
        assert!(network.start(1, url, "{}".into()));
        wait.recv_timeout(Duration::from_secs(3)).unwrap();
        network.cancel();
        server.join().unwrap();
        assert!(rx.try_recv().is_err());
    }
}
