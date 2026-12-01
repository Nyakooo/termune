# Termune 洛雪代理

单容器 HTTP 正向代理，支持普通 HTTP 与 HTTPS CONNECT。Go 服务流式转发，Linux 内核对容器出站流量限速，所有连接共享默认的 1.0 Mbps 上限。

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

脚本拉取 GHCR 最新镜像，由 Compose 创建或更新容器，再清理本项目的悬空镜像。带宽设置保存在原配置卷中。

默认只发布到服务器的 `127.0.0.1`。在阿里云上需要远程直连时，先在安全组仅允许你的客户端出口 IP 访问所设端口，再运行 `LX_PUBLISH_IP=0.0.0.0 ./deploy.sh`。更新时沿用该命令。Termune 的正向代理请求无需密码，管理密码仅用于网页登录。跨公网登录管理页时，可通过已有的 HTTPS 反向代理访问。

镜像为 `ghcr.io/nyakooo/termune-lx-proxy:latest`。若 GitHub Packages 中的镜像为私有，服务器需先登录 GHCR。

## 使用

- 浏览器打开 `http://服务器IP:18195/` 管理代理。
- 在 Termune 洛雪页按 **P**，启用 HTTP 代理并填 `http://服务器IP:18195` 或 `http://你的域名:18195`。域名需解析到该服务器。通过 Nginx HTTP 反向代理管理页面时，可以用 `https://你的域名/` 打开管理页。Termune 仍应填写能处理 CONNECT 的代理入口。

页面每秒读取容器网卡计数，展示最近 60 秒的实际出站带宽和限速线，同步显示容器 CPU 和内存占用。CPU 的 100% 表示占用一个逻辑核心。页面在后台时暂停采样，历史仅保存在当前页面。

页面可调整「代理出站带宽上限」，单位为 Mbps，精度为一位小数。保存后立即生效，重启时从 Docker 配置卷恢复。限速涵盖容器网卡的出站数据包。令牌桶允许很短的数据包突发。

主机需支持 Linux `sch_tbf` 队列规则，容器使用 `NET_ADMIN` 应用限速。如果启动时无法应用规则，可查看 Compose 服务日志。

## 云端音源模式

在管理页的「云端音源」导入洛雪 JavaScript 脚本，可以选文件、粘贴脚本或填写 HTTPS 链接。第一个成功导入的音源会启用，后续可切换。脚本存放在 Docker 配置卷。服务端负责搜索、发现、歌词、脚本执行和音频取流。音频流通过普通 HTTP 响应转发，拖动时客户端会发出 Range 请求。服务端只保留临时播放凭证与重新定位所需的上游地址，无音频文件缓存。

在 Termune 洛雪页按 **Y**，填 `https://你的域名` 并保存。清空地址会切回原来的本地音源模式，原有本地音源和代理配置保留。通过云端音源获得的歌曲可加入歌单。已有本地歌曲在云端模式下需先在云端重新搜索。

Nginx 通过常规 HTTPS 反向代理发布管理页和 API。保留 Certbot 的证书设置，增加 API 转发。音频响应关闭缓冲，避免 Nginx 把流写入临时文件。

```nginx
client_max_body_size 4m;

location = / {
    proxy_pass http://127.0.0.1:18195;
    proxy_set_header Host $host;
}

location ^~ /api/lx {
    proxy_pass http://127.0.0.1:18195;
    proxy_http_version 1.1;
    proxy_buffering off;
    proxy_read_timeout 90s;
}
```

个人私有部署可以在 Nginx 上限制访问来源，这样 Termune 只需填写服务地址。公网可访问时，为管理页设置 `LX_ADMIN_PASSWORD`，并建议设置 `LX_API_TOKEN`。设置 API 令牌后，在启动 Termune 的环境中设置同值的 `TERMUNE_LX_TOKEN`，令牌通过 HTTPS 请求头发送。Docker 端口继续绑定本机，公网只需 Nginx 的 HTTPS 端口。
