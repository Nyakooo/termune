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
./deploy.sh          # 拉取 GHCR 最新镜像、启动或更新
./deploy.sh --build  # 从当前源码构建、启动或更新
```

`--build` 会先构建镜像，再由 Compose 停止并替换旧容器。首次运行会自动创建容器。拉取和构建两种模式都会在新容器启动后清理本项目的悬空镜像，带宽设置仍保存在原配置卷中。

默认只发布到服务器的 `127.0.0.1`。在阿里云上需要远程直连时，先在安全组仅允许你的客户端出口 IP 访问所设端口，再运行 `LX_PUBLISH_IP=0.0.0.0 ./deploy.sh`。更新时沿用该命令。Termune 的正向代理请求无需密码，管理密码仅用于网页登录。跨公网登录管理页时，可通过已有的 HTTPS 反向代理访问。

镜像为 `ghcr.io/nyakooo/termune-lx-proxy:latest`。若 GitHub Packages 中的镜像为私有，服务器需先登录 GHCR。

## 使用

- 浏览器打开 `http://服务器IP:18195/` 管理代理。
- 在 Termune 洛雪页按 **P**，启用 HTTP 代理并填 `http://服务器IP:18195` 或 `http://你的域名:18195`。域名需解析到该服务器。通过 Nginx HTTP 反向代理管理页面时，可以用 `https://你的域名/` 打开管理页。Termune 仍应填写能处理 CONNECT 的代理入口。

页面每秒读取容器网卡计数，展示最近 60 秒的实际出站带宽和限速线。页面在后台时暂停采样，历史仅保存在当前页面。

页面可调整「代理出站带宽上限」，单位为 Mbps，精度为一位小数。保存后立即生效，重启时从 Docker 配置卷恢复。限速涵盖容器网卡的出站数据包。令牌桶允许很短的数据包突发。

主机需支持 Linux `sch_tbf` 队列规则，容器使用 `NET_ADMIN` 应用限速。如果启动时无法应用规则，可查看 Compose 服务日志。
