# cc-pet 契约测试（Node 版 / Rust 版通用）

这套测试**只通过 HTTP / SSE 和文件系统**观察后端，所以同一套用例既能验证现在的 Node 后端，也能验证 Rust 重写版。
Rust 重写的完成标准：**这里的每一条测试在 Rust 版上原样通过**。

## 运行

```powershell
# 当前 Node 后端
npm run test:contract

# Rust 后端（路径相对仓库根目录）
$env:CC_PET_TARGET_CMD = '["cc-pet-rs/target/release/cc-pet.exe"]'; npm run test:contract
```

单个文件：`node --test tests/contract/dashboard.test.mjs`
看实际输出（调试用）：`node tests/contract/tools/probe.mjs today codex`

需要 Node ≥ 22.5（用到内置 `node:sqlite` 生成 fixture 数据库），只在 Windows 上跑。

## 后端必须遵守的启动约定

测试会用下面这些环境变量启动后端，Rust 版**必须**支持：

| 变量 | 含义 |
|---|---|
| `USERPROFILE` / `HOME` | 沙盒 home。所有 `~/.claude`、`~/.codex`、`~/.cc-switch`、`~/.gemini` 都从这里读 |
| `APPDATA` / `LOCALAPPDATA` | 沙盒 AppData。宠物配置、预热配置、Claude 额度缓存都在 `%APPDATA%\cc-pet` |
| `PATH` | 只有 Windows 系统目录（找不到 claude / codex / agy CLI 是预期情况） |
| `CC_PET_PORT` | 监听端口（只监听 127.0.0.1），默认 19847 |
| `CC_PET_HEADLESS=1` | 不启动 panel-host.exe、WPF 宠物、热重载、诊断轮询 |
| `CC_PET_AUTOSTART_FILE` | 用这个文件代替注册表 `HKCU\...\Run\CCPet` 存「开机自启」开关（文件存在 = 开） |

`CLAUDE_CONFIG_DIR`、`CODEX_HOME` 会被清掉。后端监听成功的判定是 `GET /pet-visibility` 返回 200。

## 文件说明

| 文件 | 覆盖内容 |
|---|---|
| `lib/harness.mjs` | 建沙盒、启动目标程序、HTTP/SSE 客户端 |
| `lib/fixtures.mjs` | CC Pet 厂商库、CC Switch 统计库、Claude/Codex/Antigravity 会话日志和 agy 额度缓存。**所有时间都相对"现在"** |
| `dashboard.test.mjs` | `/api/get-dashboard-data`：today/7d/30d/all 的聚合数字、订阅卡片、模型表、最近请求、latestAppQuota、无 cc-switch / 空机器 |
| `pet-summary.test.mjs` | `/pet-summary`：Codex/Antigravity/Claude 的 5h/周窗口、节奏判断、重置文案、前台应用粘滞、手动选择、实时额度失败显示、持久化额度缓存 |
| `bridge.test.mjs` | Host 头 / Sec-Fetch-Site / Content-Type 拦截、静态文件、路径穿越、404、`read-file-as-data-url` 白名单 |
| `pet-config.test.mjs` | 默认宠物 / 自定义帧保存 / 重置 / Codex 宠物包列表 / 配置损坏回退 |
| `app-state.test.mjs` | SSE 事件、开机自启、宠物显隐、面板开关事件、刷新、实时额度查询、预热配置、离线登录检查 |
| `units.test.mjs` + `cases/pure-functions.json` | 纯函数用例表：`computeWindowPace`、`formatResetBrief`、`findPrice`、`parseAgyUsageOutput` |

### 纯函数用例表（Rust 版怎么用）

`cases/pure-functions.json` 是语言无关的。Rust 版需要在自己的 `cargo test` 里读取这个文件并逐条断言，例如：

```rust
#[test]
fn pure_function_cases() {
    let raw = std::fs::read_to_string("../tests/contract/cases/pure-functions.json").unwrap();
    let cases: serde_json::Value = serde_json::from_str(&raw).unwrap();
    for c in cases["computeWindowPace"].as_array().unwrap() { /* ... */ }
}
```

约定：不带时区的时间字符串（`2026-03-01T10:00:00`）是**本地时间**，带 `Z` 的是 UTC。

## 给重写者的规则

1. **不要为了让 Rust 版通过而修改期望值。** 期望值是按 fixture 手算出来的，并已在 Node 版上验证。如果你认为某个期望值本身是错的（即 Node 版有 bug），先停下来问人，再同时改 Node 实现和测试。
2. 可以新增测试，不要删除或放宽已有断言。
3. 中文文案（`剩75%`、`偏慢`、`未找到该订阅目标，请先点击「重新检测」` 等）要逐字一致——前端和宠物直接显示这些字符串。
4. JSON 字段顺序无所谓；字段名、类型、`null` 与缺省要一致。

### 移植时容易踩的坑（测试会抓到，提前知道省时间）

- **四舍五入**：JS `Math.round(-182.5) = -182`（向 +∞），Rust `(-182.5f64).round() = -183`（远离 0）。负数 delta 要用 `(x + 0.5).floor()` 复刻。
- **`toFixed(4)`**：结果再转回数字（`0.0018` 而不是 `"0.0018"`）。
- **本地时区**：「today」范围、`formatResetBrief` 的 `HH:MM`、rollup 的日期字符串都按本地时区。
- **百分位**：`p95 = sorted[min(n-1, max(0, ceil(0.95*n) - 1))]`。
- **Claude 的 input 语义**：Anthropic 的 `input_tokens` 不含缓存读写，new input = input + cache_creation；OpenAI/Codex 含缓存，new input = input − cache_read。见 `calcNewInputTokens`。
- **cc-switch 里 claude / claude-desktop / codex / agy 的行全部忽略**（proxy_request_logs 和 usage_daily_rollups 都是），这几个应用只读本地会话日志。
- **rollup 只统计早于"最早一条原始日志的日期"的行**，否则会重复计数。
- CC Switch 的 SQLite 库只读，用于请求记录、汇总和定价。厂商、密钥和当前选择保存在独立的 `%APPDATA%\cc-pet\providers.db`。切换配置的备份在 `%APPDATA%\cc-pet\provider-backups`，可能含有原密钥，请勿公开。
- 会话日志是**增量读取**的（按文件 offset 缓存），最后一行可能写了一半，要保留到下次。

## 没覆盖到、需要人工验证的部分

这些依赖真实桌面环境或外部服务，契约测试不覆盖，Rust 版完成后需要手动走一遍：

- [ ] panel-host.exe 的启动、`show/hide/move/reload/tray-state/quit` 命令、托盘菜单、崩溃重启限流
- [ ] WPF 宠物启动/重启/隐藏，`Ctrl+Shift+P` 热键
- [ ] 进程检测（`sessions`）与实时会话（`conversations`、thinking 状态、上下文 token 文案）
- [ ] 联网的实时额度：Claude OAuth（含 token 刷新锁）、Codex API、智谱、agy CLI 同步
- [ ] `check-login` 的 `deep: true` 在线校验
- [ ] 预热实际执行（调用 CLI）、定时触发、睡眠唤醒检测
- [ ] 注册表开机自启（真实 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`）
- [ ] `pick-pet-image` 原生文件选择对话框
- [ ] 第二个实例启动时切换已有实例的面板并退出
