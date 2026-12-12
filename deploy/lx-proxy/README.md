# Termune 洛雪代理

单容器 Go 服务，提供云端音源 API，也支持普通 HTTP 和 HTTPS CONNECT 正向代理。服务流式转发，Linux 内核对容器出站流量限速，所有连接共享默认的 1.0 Mbps 上限。

## 部署

在 Linux Docker 主机上安装 Docker Compose 插件，然后从仓库根目录运行：

```sh
cp deploy/lx-proxy/.env.example deploy/lx-proxy/.env
```

配置有两个字段：

- `LX_PROXY_PORT` 设置代理和管理页共用的端口，默认 `18195`。
- `LX_ADMIN_PASSWORD` 设置管理页密码。留空时打开页面便可管理。

```sh
./deploy.sh
```

脚本拉取 GHCR 最新镜像，等待容器内管理页响应，最多等待 60 秒。需要支持 `up --wait --wait-timeout` 的 Compose 插件。启动失败时显示最近 50 行日志并跳过清理。只有健康检查通过后才清理本项目的悬空镜像。带宽设置保存在原配置卷中。

切换镜像时，脚本将当前健康的镜像保留为本地 `termune-lx-proxy:rollback`。旧版容器没有健康检查时以运行状态为准。首次部署没有回滚镜像。需要手动回滚时，在仓库根目录沿用原部署的端口和绑定地址设置，执行以下命令。

```sh
LX_IMAGE=termune-lx-proxy:rollback docker compose -f deploy/lx-proxy/compose.yaml up -d --no-build --pull never --wait --wait-timeout 60
```

默认只发布到服务器的 `127.0.0.1`。在阿里云上需要远程直连时，先在安全组仅允许你的客户端出口 IP 访问所设端口，再运行 `LX_PUBLISH_IP=0.0.0.0 ./deploy.sh`。更新时沿用该命令。Termune 的正向代理请求无需密码，管理密码仅用于网页登录。跨公网登录管理页时，可通过已有的 HTTPS 反向代理访问。

镜像为 `ghcr.io/nyakooo/termune-lx-proxy:latest`。若 GitHub Packages 中的镜像为私有，服务器需先登录 GHCR。

## 使用

- 浏览器打开 `http://服务器IP:18195/` 管理代理。
- 在 Termune 洛雪页按 **P**，启用 HTTP 代理并填 `http://服务器IP:18195` 或 `http://你的域名:18195`。域名需解析到该服务器。通过 Nginx HTTP 反向代理管理页面时，可以用 `https://你的域名/` 打开管理页。Termune 仍应填写能处理 CONNECT 的代理入口。

页面每秒读取容器网卡计数，展示最近 60 秒的实际出站带宽和限速线，同步显示容器 CPU 和内存占用。CPU 的 100% 表示占用一个逻辑核心。页面在后台时暂停采样，历史仅保存在当前页面。

页面可调整「代理出站带宽上限」，单位为 Mbps，精度为一位小数。保存后立即生效，重启时从 Docker 配置卷恢复。限速涵盖容器网卡的出站数据包。令牌桶允许很短的数据包突发。

主机需支持 Linux `sch_tbf` 队列规则，容器使用 `NET_ADMIN` 应用限速。如果启动时无法应用规则，可查看 Compose 服务日志。

## 云端音源模式

在管理页的「云端音源」导入洛雪 JavaScript 脚本，可以选文件、粘贴脚本或填写多个 HTTPS 链接（每行一个）。第一个成功导入的音源会启用。页面显示当前音源，可从列表切换。脚本存放在 Docker 配置卷。服务端负责搜索、发现、歌词、脚本执行和音频取流。音频流通过普通 HTTP 响应转发，拖动时客户端会发出 Range 请求。服务端只保留临时播放凭证与重新定位所需的上游地址，无音频文件缓存。

在 Termune 洛雪页按 **Y**，填 `https://你的域名` 并保存。清空地址会切回原来的本地音源模式，原有本地音源和代理配置保留。通过云端音源获得的歌曲可加入歌单。已有本地歌曲在云端模式下需先在云端重新搜索。

Nginx 用一条普通 HTTPS 反代发布管理页和 API。将下面的设置放入保留 Certbot 证书配置的 HTTPS 站点。关闭响应缓冲后，Nginx 也不会把音频写入临时文件。

```nginx
client_max_body_size 4m;

location / {
    proxy_pass http://127.0.0.1:18195;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_http_version 1.1;
    proxy_buffering off;
    proxy_read_timeout 90s;
}
```

个人私有部署可以在 Nginx 上限制访问来源，这样 Termune 只需填写服务地址。公网可访问时，为管理页设置 `LX_ADMIN_PASSWORD`，并建议设置 `LX_API_TOKEN`。设置 API 令牌后，在启动 Termune 的环境中设置同值的 `TERMUNE_LX_TOKEN`，令牌通过 HTTPS 请求头发送。Docker 端口继续绑定本机，公网只需 Nginx 的 HTTPS 端口。

## 搜索与播放接口（REST / MCP）

除 Termune 客户端使用的 `/api/lx` 之外，服务还提供一套通用接口，供脚本、机器人或其他客户端按「搜歌 → 取播放地址」的方式使用。音频由调用方播放，服务端不落地音频文件。

| 入口 | 说明 |
| --- | --- |
| `GET /api/v1/search?q=七里香&platform=wy&limit=10` | 搜索歌曲，返回平台、歌曲 ID、歌名、歌手、专辑、时长、封面与可用音质 |
| `GET /api/v1/play?platform=wy&id=186016` | 取播放地址，`id` 来自搜索结果 |
| `POST /api/v1/play` | 同上，请求体为 JSON |
| `GET /api/v1/stream/{ticket}` | 服务转发的音频流，支持 Range |
| `POST /mcp` | MCP 端点（JSON-RPC 2.0），工具为 `search_songs` 和 `play_song` |

`platform` 取 `wy`（网易云）、`kw`（酷我），留空表示全部。搜索结果里的 `track` 对象可直接作为 `play` 的 `track` 字段传回，此时不需要 `platform` 和 `id`。

### 请求参数

| 参数 | 用于 | 取值 | 说明 |
| --- | --- | --- | --- |
| `q` | search | 必填 | 歌名或关键词，最长 1024 字节 |
| `platform` | search、play | `wy`、`kw`、`all` | `wy` 网易云，`kw` 酷我，留空或 `all` 表示全部 |
| `limit` | search | 1–30，默认 10 | 返回条数，超过 30 按 30 截断 |
| `id` | play | 必填（除非传 `track`） | `search` 返回的歌曲 ID |
| `track` | play 请求体 | 对象 | `search` 返回的 `track`，传了就不用再填 `platform` 和 `id` |

### 返回字段

| 接口 | 字段 |
| --- | --- |
| search | `query`、`platforms`、`count`、`tracks[]`、`failures[]` |
| tracks 每项 | `platform`、`id`、`title`、`artist`、`album`、`duration_seconds`、`cover`、`qualities`、`track` |
| play | `platform`、`title`、`artist`、`url`、`stream_url`、`expires_in` |

状态码：`401` 令牌无效，`409` 服务器还没有启用音源，`502` 上游解析失败或返回的不是音频。调用顺序是 search 拿到 `id` 或 `track` → play 拿到 `stream_url` → 用 `stream_url` 播放。

```sh
curl -H "Authorization: Bearer $LX_API_TOKEN" \
  'https://你的域名/api/v1/search?q=七里香&platform=wy&limit=3'

curl -H "Authorization: Bearer $LX_API_TOKEN" \
  'https://你的域名/api/v1/play?platform=wy&id=186016'
```

`play` 返回两个地址：`url` 是上游原始地址，可能带时效或来源限制；`stream_url` 经本服务转发，可直接交给播放器。播放凭证有效期为 30 分钟，且 `stream_url` 以票据本身作为凭证，播放器无需再带 Authorization 头。搜索和播放接口在设置 `LX_API_TOKEN` 后需要 Bearer 令牌，未设置时与现有 `/api/lx` 一致，不校验。

MCP 客户端填 `https://你的域名/mcp`（HTTP 传输），需要令牌时在请求头加 `Authorization: Bearer <LX_API_TOKEN>`；不支持自定义请求头的客户端可用 `https://你的域名/mcp?token=<LX_API_TOKEN>` 兜底。工具调用示例：先用 `search_songs` 传入 `{"query":"七里香","platform":"wy"}`，再把返回结果中的 `track` 传给 `play_song`，拿到 `stream_url` 后由调用方播放。

使用这套接口前，需要先在管理页导入并启用一个云端音源；没有可用音源时接口会返回 409。

管理页底部默认折叠的 **Connect your client** 区块按当前访问地址生成一段完整文本，包含 MCP 配置、REST 示例和参数说明，点一次 **Copy all** 就能整体粘贴给 AI 工具。未设置 `LX_API_TOKEN` 时不会出现令牌相关内容；设置后会显示鉴权字段，默认用 `<YOUR_TOKEN>` 占位，勾选 **Include actual token** 才填入真实令牌。用域名打开管理页再复制，得到的地址才是 AI 工具能访问的那个。
