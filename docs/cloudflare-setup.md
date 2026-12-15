# Cloudflare Zero Trust Tunnel + Access + Gemini 网页端接入指南

本文档详细介绍如何将本地运行的 `dev-bridge` 通过 **Cloudflare Zero Trust Tunnel** 与 **Cloudflare Access** 安全暴露给 **Gemini 网页端（`gemini.google.com`）** 以及手机/桌面浏览器中的 **SolidJS 管理控制台（`/ui/`）**。

---

## 一、前置准备

1. **托管在 Cloudflare DNS 下的域名**：例如 `yourdomain.com`（将使用子域名 `mcp.yourdomain.com`）。
2. **开通 Cloudflare Zero Trust**：Free 计划（`0 美元/月`，最多 50 个用户）即可使用 Tunnel、Access Self-Hosted 应用以及 Managed OAuth。
3. **本机安装 `cloudflared`**：确保 `cloudflared` 在 `PATH` 中，或在 `[tunnel].cloudflared_bin` 中指定其完整路径。

---

## 二、创建 Cloudflare Tunnel 并配置服务 URL

推荐使用 Cloudflare Dashboard 托管的 **Remotely-managed Tunnel（Token 模式）**：

1. 登录 [Cloudflare Zero Trust 控制台](https://one.dash.cloudflare.com/)。
2. 左侧菜单进入 **Networks -> Tunnels**，点击 **Create a tunnel**。
3. 连接器类型选择 **Cloudflared**，给隧道命名（如 `dev-bridge`），点击保存。
4. 在安装引导页中复制 **Tunnel Token**（以 `eyJh...` 开头的长字符串），稍后填入 `dev-bridge.toml`、环境变量 `CLOUDFLARE_TUNNEL_TOKEN` 或 WebUI 的 `Tunnel` 标签页。
5. 切换到 **Public Hostname** 标签页，点击 **Add a public hostname**，按以下内容填写：
   - **Subdomain**：`mcp`（可自定义）
   - **Domain**：选择你的域名 `yourdomain.com`（完整公网域名为 `mcp.yourdomain.com`）
   - **Path**：**留空**（这样同一域名可同时转发 `/mcp`、`/ui/`、`/api/*` 和 `/health`）
   - **Service Type**：选择 **`HTTP`**
   - **URL**：填写 **`127.0.0.1:8787`**（与 `dev-bridge` 配置中的 `bind_addr` 保持一致）
6. 点击 **Save hostname**。

---

## 三、配置 Cloudflare Access（双应用子路径隔离）

为了同时满足「Gemini 网页端自动完成 OAuth 握手」和「你在浏览器中直接打开 WebUI 进行权限审批」，需要在 **同一个域名下按子路径创建两个 Access 应用**：

进入 **Zero Trust -> Access -> Applications -> Add an application -> Self-hosted**。

### 应用 1：给 Gemini 使用的 MCP 端点（`/mcp`）

1. **Application name**：`dev-bridge-mcp`
2. **Application domain**：
   - **Subdomain / Domain**：`mcp.yourdomain.com`
   - **Path**：`mcp`（覆盖 `/mcp` 及子路径）
3. **Policies**：添加一条 `Allow` 规则，只允许你自己的邮箱（`Emails`）或对应 IdP 身份。
4. **Advanced settings / 其他设置 -> OAuth（关键）**：
   - 找到 **Managed OAuth（托管 OAuth）**，将其设为 **开启（ON）**（开启后即同步启用动态客户端注册 DCR）。
   - *说明*：开启后，未登录的 MCP 客户端（Gemini）会收到标准的 `401 Unauthorized` 与 OAuth 发现信息，而不是被 `302` 重定向到 HTML 登录页。
   - 在下方的 **Allowed redirect URIs（允许的重定向 URI）** 中点击 **+ 添加 URI**，完整添加以下三条通配规则（Gemini 在 DCR 握手时会一次性提交正式、`sandbox`、`test` 三个域名的回调地址，缺一不可）：
     ```text
     https://oauth-redirect.googleusercontent.com/*
     https://oauth-redirect-sandbox.googleusercontent.com/*
     https://oauth-redirect-test.googleusercontent.com/*
     ```
   - *(若使用 Gemini Enterprise / Vertex AI，可一并添加 `https://vertexaisearch.cloud.google.com/*`)*
5. 保存后，在应用 **Overview** 页面复制 **Application Audience (AUD) Tag**，备用（对应 `auth.cf_aud`）。

### 应用 2：给浏览器使用的 WebUI 与管理 API（`/ui` 与 `/api`）

1. 再创建一个 Self-hosted 应用，**Application name**：`dev-bridge-webui`
2. **Application domain**：
   - Domain：`mcp.yourdomain.com`，Path：`ui`
   - 点击 **Add domain** 增加第二条路径：Domain：`mcp.yourdomain.com`，Path：`api`
   - *(注：如果所在控制台版本每个应用仅支持单个 Path，可分别建 `/ui` 与 `/api` 两个应用并使用同一身份策略；若 AUD 不同，推荐同路径组或将统一 AUD 填至 `ui_cf_aud`)*
3. **Policies**：添加一条 `Allow` 规则，只允许你自己的邮箱。
4. **Advanced settings**：保持 **Managed OAuth 关闭（OFF）**，使用正常的浏览器交互登录。
5. 保存后，复制 **Application Audience (AUD) Tag**，备用（对应 `auth.ui_cf_aud`）。

### 获取 Team Domain

进入 **Zero Trust -> Settings -> Custom Pages**（或控制台左上角/Overview），记下你的团队域名，格式形如：
`your-team.cloudflareaccess.com`（对应 `auth.cf_team_domain`）。

---

## 四、配置并启动 `dev-bridge`

### 1. 生成配置文件

```bash
cp dev-bridge.example.toml dev-bridge.toml
```

编辑 `dev-bridge.toml`，重点核对以下字段：

```toml
bind_addr = "127.0.0.1:8787"
workspaces = ["/home/zkz098/projects"]

# 必须包含你的公网 Tunnel 域名，否则 Host 防重绑定校验会返回 403
allowed_hosts = [
  "localhost",
  "127.0.0.1",
  "::1",
  "mcp.yourdomain.com",
]

stateless_mcp = true

[auth]
enabled = true
cf_team_domain = "your-team.cloudflareaccess.com"
cf_aud = "<应用1(/mcp)的 AUD Tag>"
ui_cf_aud = "<应用2(/ui,/api)的 AUD Tag>"

[tunnel]
enabled = true
# 也可以不写入文件，改为启动时通过 CLOUDFLARE_TUNNEL_TOKEN 环境变量传入
token = "<你在第2步复制的 Tunnel Token>"
cloudflared_bin = "cloudflared"
```

### 2. 编译 WebUI 并启动服务

```bash
pnpm --dir webui install
pnpm --dir webui build
cargo run --release -- --config dev-bridge.toml
```

- **方式 A（内置托管，推荐）**：设置 `[tunnel].enabled = true`（或命令行传入 `--tunnel-enable --tunnel-token <TOKEN>` / 环境变量 `CLOUDFLARE_TUNNEL_TOKEN`），`dev-bridge` 会自动以 `TUNNEL_TOKEN` 环境变量拉起 `cloudflared`（命令行进程列表不可见明文 Token），并在 WebUI 的 **Tunnel** 标签页实时查看连接日志、启停与重启。
- **方式 B（外部独立运行）**：保持 `[tunnel].enabled = false`，在另一个终端手动执行 `cloudflared tunnel run --token <TOKEN>` 或使用 [cloudflared.config.example.yml](file:///home/zkz098/projects/dev-bridge/deploy/cloudflared.config.example.yml)。

---

## 五、连接 Gemini 网页端与 WebUI 审批台

1. **打开 WebUI 控制台**：
   - 在浏览器访问 `https://mcp.yourdomain.com/ui/`，通过 Cloudflare Access 邮箱验证码/IdP 登录后即可看到 **Approvals**、**Config**、**Tunnel**、**Tasks**、**Audit** 页面。
2. **在 Gemini 网页端添加自定义 MCP**：
   - 打开 `https://gemini.google.com` -> **Settings -> Connected Apps -> Custom apps**（联调排错可访问 `https://gemini.google.com/devmode`）。
   - 输入 MCP 地址：`https://mcp.yourdomain.com/mcp`
   - 按浏览器弹出的 OAuth 流程完成 Cloudflare Access 授权。
3. **日常远程开发工作流**：
   - 默认策略 `shell_and_overwrite` 下，只读与常规局部编辑自动放行；当 Gemini 请求执行 Shell 命令或覆写文件时，你的 WebUI **Approvals** 标签页会通过 SSE 实时弹出审批卡片（支持 **Approve Once**、**Approve Session**、**Deny 并附带拒绝理由回传给 AI**）。

---

## 六、常见问题排查

| 现象 / 状态码 | 可能原因 | 解决方法 |
| :--- | :--- | :--- |
| Gemini 提示跳转登录或连接失败（服务端看到 `302`） | `/mcp` 对应的 Access 应用未开启 **Managed OAuth** | 在 `/mcp` Access 应用的 **Advanced settings** 开启 **Managed OAuth** |
| Gemini 提示「服务器拒绝了 Google 重定向网址」（要求输入 OAuth 客户端 ID / 密钥） | `/mcp` 应用的 Managed OAuth 未完整配置 Allowed redirect URIs（Gemini 在 DCR 时会一次性提交正式、`sandbox`、`test` 三个域名的回调地址） | 在 `/mcp` Access 应用的 **其他设置 -> OAuth -> 允许的重定向 URI** 中完整添加 `https://oauth-redirect.googleusercontent.com/*`、`https://oauth-redirect-sandbox.googleusercontent.com/*`、`https://oauth-redirect-test.googleusercontent.com/*` 并保存 |
| 返回 `403 Forbidden: Host header not in allowed_hosts` | `allowed_hosts` 中未加入公网域名 | 在 `dev-bridge.toml` 或 WebUI `Config` 中添加 `mcp.yourdomain.com` |
| 返回 `401 unauthorized: InvalidToken` | `cf_aud` / `ui_cf_aud` 与路径对应的 Access 应用不匹配，或 `cf_team_domain` 填错 | 核对 `/mcp` 应用 AUD 填入 `cf_aud`，`/ui,/api` 应用 AUD 填入 `ui_cf_aud` |
| 返回 `524 A timeout occurred`（Cloudflare 100 秒超时） | 审批等待超时或同步执行长命令 | 保持 `approval.timeout_secs <= 90`、`shell.max_wait_secs <= 60`，长命令会自动转后台并通过 `get_command_status` 查询 |
| WebUI Tunnel 显示 `failed to spawn cloudflared` | `cloudflared` 不在 `PATH` 中 | 在 WebUI `Tunnel` 标签页填写 `cloudflared` 绝对路径（如 `/home/zkz098/.local/bin/cloudflared`） |
