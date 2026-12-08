<div align="center">

# Pulse

**A lightweight Docker and Podman metrics collector and dashboard for a single host.**

[![CI](https://github.com/onewesong/pulse/actions/workflows/ci.yml/badge.svg)](https://github.com/onewesong/pulse/actions/workflows/ci.yml)
[![GitHub Release](https://img.shields.io/github/v/release/onewesong/pulse?style=flat-square&color=orange)](https://github.com/onewesong/pulse/releases/latest)
[![Docker Image](https://img.shields.io/badge/ghcr.io-onewesong%2Fpulse-blue?style=flat-square&logo=docker&logoColor=white)](https://github.com/onewesong/pulse/pkgs/container/pulse)
[![Platform](https://img.shields.io/badge/platform-Linux%20amd64%20%7C%20arm64-2496ED?style=flat-square&logo=linux&logoColor=white)](https://github.com/onewesong/pulse/releases/latest)
[![Rust](https://img.shields.io/badge/Rust-2024-000000?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![License](https://img.shields.io/github/license/onewesong/pulse?style=flat-square&color=brightgreen)](LICENSE)

</div>

---

Pulse 是一个轻量的单机 Docker/Podman 指标采集器。它定时把容器 CPU、内存、网络、块 I/O、PID 和生命周期事件写入 SQLite，并通过无需外部资源的 Web 控制台展示趋势；容器日志由运行时实时读取，不写入数据库。

首版不调用任何 AI 模型；`/api/v1/analysis/context` 会输出带统计摘要、事件和降采样序列的稳定 JSON，后续可以直接交给模型分析。

## 技术栈

- **后端与并发：** Rust 2024、Tokio 异步运行时、Axum HTTP 服务、Clap 命令行配置与 Tracing 结构化日志。
- **容器运行时：** Bollard 直接调用 Docker Engine API，并兼容 Podman 的 Docker-compatible API；不依赖 `docker` 或 `podman` CLI。
- **数据层：** SQLite + SQLx，使用 WAL、迁移和批量事务保存容器、指标样本与生命周期事件。
- **Web 控制台：** Askama 渲染页面，原生 HTML、CSS、JavaScript 和 Canvas 图表；不需要 Node.js、前端构建工具或 CDN。
- **交付与 CI：** GitHub Actions 在原生 amd64、arm64 Runner 构建 musl 静态二进制，发布 GitHub Release 和多架构 GHCR 镜像。

## 功能

- 默认每 15 秒采集本机所有 Docker 或 Podman 容器，保存 30 天。
- 容器列表、当前资源排行以及 1 小时至 30 天趋势。
- CPU、内存工作集、网络收发速率、块 I/O 速率和 PID。
- 主机 IPv4/IPv6 TCP 连接总数及状态分布（独立于容器运行时采集），包含历史趋势和 API。
- 主机 CPU、内存和 TCP 统一历史看板，支持 1 小时、6 小时、24 小时、7 天和 30 天快速切换。
- 启动、停止、重启、OOM、退出等容器事件。
- Web 告警规则支持主机和容器 CPU、内存阈值及容器 OOM、非零退出，通知通过企业微信群机器人发送。
- 查看最近 100/500/1000 行日志并实时跟随 stdout、stderr。
- SQLite WAL、批量事务、自动迁移和每小时历史清理。
- 容器运行时离线时继续查看历史数据，并显示采集器降级状态。
- 内嵌 HTML、CSS 和 Canvas 图表，不依赖 Node.js、CDN 或浏览器联网。

## 快速开始

要求 Linux、Docker Engine 或 Podman，以及稳定版 Rust。当前用户必须能访问对应的 Unix Socket。

推荐使用 Makefile：

```bash
make check      # 格式、测试和 Clippy
make release-static # 构建可兼容旧系统的静态 release 二进制
make run        # 使用 .data/pulse.db 启动本地服务
```

也可以直接使用 Cargo：

```bash
rustup target add x86_64-unknown-linux-musl
# Ubuntu / Debian: sudo apt-get install musl-tools
CC_x86_64_unknown_linux_musl=musl-gcc \
  cargo build --release --locked --target x86_64-unknown-linux-musl
mkdir -p ./data
PULSE_DATABASE__PATH=./data/pulse.db \
  PULSE_WEB__LISTEN=127.0.0.1:8080 \
  ./target/x86_64-unknown-linux-musl/release/pulse serve
```

打开 `http://127.0.0.1:8080`。默认只监听本机；远程查看建议使用 SSH 隧道或带认证的反向代理。

也可以显式指定配置文件：

```bash
./target/x86_64-unknown-linux-musl/release/pulse serve --config ./config/pulse.toml
```

## 配置

完整示例见 [`config/pulse.toml`](config/pulse.toml)。配置优先级为环境变量、TOML、内置默认值。环境变量以 `PULSE_` 开头，层级使用双下划线，例如：

```bash
PULSE_COLLECTOR__INTERVAL_SECONDS=30
PULSE_COLLECTOR__RETENTION_DAYS=30
PULSE_COLLECTOR__ENABLED=true
PULSE_FILTERS__EXCLUDE_LABELS='pulse.ignore=true,team=temporary'
```

label 选择器支持 `key` 和 `key=value`。`include_labels` 为空时包含所有容器，否则任意一个选择器匹配即可；任意 `exclude_labels` 匹配都会排除该容器。

## 告警

- **自用模式**。启动前设置 `PULSE_ALERTS__SELF_USE=true`，打开「告警」即可编辑规则、渠道和发送测试。即使同时配置了管理员账号，自用模式也优先生效。任何能访问控制台的人都可修改告警配置，适合仅本机访问或由外层访问控制保护的部署。
- **管理员模式**。自用模式默认关闭。设置 `PULSE_ALERTS__ADMIN_USERNAME` 和 `PULSE_ALERTS__ADMIN_PASSWORD` 后，管理员登录才能修改告警。关闭自用模式且未设置账号时，告警配置只读。

1. 打开控制台的「告警」。管理员模式下先登录。
2. 在「通知渠道」新建企业微信群机器人渠道，填入机器人的 Webhook 地址，用「发送测试」验证群聊接收，然后保存。
3. 新建规则，配置指标阈值或容器事件，并选择一个通知渠道。保存后立即生效，无需重启。

指标持续超限时发一次触发通知，恢复时发一次恢复通知。缺样期间暂停累计持续时间。容器 CPU 按核数计算，阈值可大于 100%。临时投递失败最多重试两次，重试队列随进程重启清空，待发通知不会补发。规则和渠道保存在现有 SQLite 数据库中，数据库备份包含 Webhook 密钥，应限制访问。

## Docker

镜像托管于 GitHub Container Registry，同时支持 `linux/amd64` 和 `linux/arm64`：

```bash
docker run -d \
  --name pulse \
  --restart unless-stopped \
  --label pulse.ignore=true \
  -p 127.0.0.1:8080:8080 \
  -v pulse-data:/data \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  ghcr.io/onewesong/pulse:latest
```

上面的 `docker run` 适合隔离网络；若要让系统 TCP 指标代表宿主机总量，请改用 `--network host`（同时移除 `-p`，并将 `PULSE_WEB__LISTEN` 设置为宿主机需要的监听地址）。

也可以直接使用仓库中的 Compose 配置：

```bash
docker compose up -d
docker compose logs -f pulse
```

Compose 示例默认使用 `network_mode: host`，这样主机 TCP 连接指标会读取宿主机网络命名空间；Web 服务仍监听宿主机 `127.0.0.1:8080`。如果不希望使用 host network，可移除该配置并自行添加端口映射，此时连接指标只代表 Pulse 所在网络命名空间。

指标数据库保存在 `pulse-data` 数据卷中。Compose 示例仅监听宿主机本地地址；如需远程查看，建议使用 SSH 隧道或带认证的反向代理。

> [!WARNING]
> 挂载 Docker Socket 即使标记为只读，也仍可能通过 Docker API 控制宿主机，权限通常接近 root。请只运行可信镜像，不要将 Pulse Web 端口直接暴露到公网。

## Podman

Pulse 通过 Podman 的 Docker-compatible API 工作，配置项因向后兼容仍命名为 `docker.socket`。rootful Podman 默认 Socket 是 `/run/podman/podman.sock`：

```bash
sudo systemctl enable --now podman.socket
PULSE_DOCKER__SOCKET=/run/podman/podman.sock \
PULSE_DATABASE__PATH=./data/pulse.db \
./pulse serve
```

使用容器运行 Pulse 时，将 Podman Socket 挂载到镜像默认路径；启用 SELinux 的主机还需要关闭该容器的标签隔离：

```bash
podman run -d --name pulse \
  --security-opt label=disable \
  -p 127.0.0.1:8080:8080 \
  -v pulse-data:/data \
  -v /run/podman/podman.sock:/var/run/docker.sock:ro \
  ghcr.io/onewesong/pulse:latest
```

rootless Podman 的 Socket 位于 `$XDG_RUNTIME_DIR/podman/podman.sock`，并且只能看到同一用户创建的容器。发布包包含用户级单元，安装二进制后以该用户执行：

```bash
systemctl --user enable --now podman.socket
mkdir -p ~/.config/systemd/user
cp packaging/pulse-user.service ~/.config/systemd/user/pulse.service
systemctl --user daemon-reload
systemctl --user enable --now pulse.service
```

如需退出登录后继续运行，管理员可执行 `loginctl enable-linger <用户名>`。Podman API Socket 具有该用户下完整的容器控制权限，请勿经 TCP 暴露。

镜像标签规则：

- 推送到 `main`：发布 `edge` 和 `sha-*`。
- 推送 `v1.2.3` 标签：发布 `v1.2.3`、`1.2.3`、`1.2`、`1` 和 `latest`。
- 预发布标签不会覆盖 `latest`。

## 一键安装

一键安装要求 Linux amd64 或 arm64、systemd，以及已运行的 Docker Engine 或 rootful Podman Socket。脚本会下载当前架构对应的最新稳定 Release、验证 SHA-256、创建 `pulse` 系统用户，并启用服务：

```bash
curl -fsSL https://github.com/onewesong/pulse/releases/latest/download/install.sh | sudo bash
```

在只有 Podman 的主机上可显式选择运行时；安装器会为 rootful Podman Socket 配置 `pulse` 组访问权限并重启 Socket：

```bash
curl -fsSL https://github.com/onewesong/pulse/releases/latest/download/install.sh \
  | sudo env PULSE_CONTAINER_RUNTIME=podman bash
```

也可通过 `PULSE_RUNTIME_SOCKET` 指定非默认 Socket。rootless Podman 应使用上一节的用户级 systemd 单元，而不是 root 安装器。

指定版本：

```bash
curl -fsSL https://github.com/onewesong/pulse/releases/latest/download/install.sh \
  | sudo env VERSION=0.1.2 bash
```

重复运行脚本会升级二进制并重启服务，但保留现有 `/etc/pulse/config.toml`。安装完成后打开 `http://127.0.0.1:8080`。

## systemd 安装

```bash
make release-static
sudo useradd --system --home /var/lib/pulse --shell /usr/sbin/nologin pulse
sudo usermod --append --groups docker pulse
sudo install -Dm755 target/x86_64-unknown-linux-musl/release/pulse /usr/local/bin/pulse
sudo install -Dm640 config/pulse.toml /etc/pulse/config.toml
sudo chown root:pulse /etc/pulse/config.toml
sudo install -Dm644 packaging/pulse.service /etc/systemd/system/pulse.service
sudo systemctl daemon-reload
sudo systemctl enable --now pulse
```

手动使用 Docker 安装时，`pulse` 用户通过 `docker` 补充组访问 `/var/run/docker.sock`；一键安装器会生成相应的 systemd drop-in。容器运行时 Socket 可以控制宿主机上的容器，通常具有很高权限；请只在可信主机上运行，并保护 Pulse 服务账号。

## 发布版本

推送与 `Cargo.toml` 版本一致的 `v*` 标签后，GitHub Actions 会并行执行质量检查，并在原生 amd64、arm64 Runner 上各构建一次不依赖宿主机 glibc 的 musl 静态二进制。GitHub Release 安装包与多架构 GHCR 镜像会复用这两个二进制，并附带 SHA-256 校验文件。

```bash
# 自动同步 Cargo.toml 与 Cargo.lock 的版本（要求工作区干净）
make bump VERSION=0.1.5
git add Cargo.toml Cargo.lock && git commit -m "chore: bump version to 0.1.5"

# 仅推送 tag 会触发发布
make tag VERSION=0.1.5
git push origin v0.1.5
```

标签包含预发布后缀时（例如 `v0.2.0-rc.1`），生成的 GitHub Release 会自动标记为 Pre-release。标签版本与 `Cargo.toml` 不一致时，工作流会拒绝发布。

## HTTP API

- `GET /api/v1/containers`
- `GET /api/v1/containers/{id}/metrics?from=<毫秒>&to=<毫秒>&max_points=2000`
- `GET /api/v1/containers/{id}/events?from=<毫秒>&to=<毫秒>`
- `GET /api/v1/containers/{id}/logs?tail=500&follow=true&stdout=true&stderr=true`
- `GET /api/v1/analysis/context?container_ids=<id1,id2>&from=<毫秒>&to=<毫秒>`
- `GET /api/v1/system/status`
- `GET /api/v1/system/metrics?from=<毫秒>&to=<毫秒>&max_points=2000`
- `GET /health/live` 和 `GET /health/ready`

容器 ID 可以使用无歧义的十六进制前缀。查询范围不能超过配置的保留期，分析接口一次最多接受 10 个容器。日志接口返回 `application/x-ndjson` 流，`tail` 范围为 1 到 5000；日志直接来自当前运行时，因此运行时离线或容器已被删除时不可用。

## 开发与测试

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

本机烟雾测试可以使用开发数据库运行服务，然后访问健康检查和 API。测试结束后发送 `SIGTERM`，服务会停止新采集、完成当前事务并优雅退出。

## 数据语义

- CPU 使用率按 Docker 当前/前次容器 CPU 与系统 CPU 时间差计算，可以超过 100%（表示使用多个核心）。
- 内存采用 `usage - inactive_file` 工作集口径。
- 网络和块 I/O 在库中保存累计值，API 按时间点差值转换为每秒速率；首次采样或计数器回退返回 `null`。
- 同名容器重建后具有不同 Docker ID，因此历史不会混合。
