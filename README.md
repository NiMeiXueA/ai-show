<div align="center">

<img src="docs/images/hero.jpg" alt="CC Pet" width="860">

# CC Pet

**住在桌面上的 AI 编程伙伴**

一只会看懂你的 AI 编程助手在做什么的桌面宠物，顺便帮你盯着用量、额度和磁盘空间。

为 Claude Code · Codex · Antigravity 而做 · 仅支持 Windows

</div>

---

## 它能做什么

### 看懂你的 Agent 在忙什么

<img src="docs/images/live-status.jpg" alt="实时状态感知" width="860">

CC Pet 实时读取 Claude Code、Codex、Antigravity 的会话日志，把 Agent 当前在做的事情演出来：读代码、写代码、跑命令、思考、分派子代理，各有一套动作。任务完成时它会庆祝一下，并弹出「回答完成」气泡。

Agent 停下来**等你确认**时，宠物切换到等待姿势，头顶弹出「等你确认」气泡，写明是哪个工具、在问什么：

- **点气泡或单击宠物**，直接跳到那个会话所在的窗口（右键菜单里也有「跳到等待中的会话」）
- 气泡会一直留着，你回答后自动收起；右键可以先关掉它
- 勿扰、全屏或宠物隐藏时先不打扰，之后如果还在等，再补弹出来
- 宠物被隐藏时，托盘里会出现一个提醒图标

没有会话在等你时，单击宠物打开用量面板。

### 一张图生成一整套动作

<img src="docs/images/actions.jpg" alt="35 套动作" width="860">

宠物有 35 个动作：待机、干活、等你、庆祝、睡觉、向左/向右走、跳跃、下落、被拖拽、趴在窗口上、吃东西、打哈欠、低电量……外加状态之间的过渡动画。可以用自己的图片做自定义宠物（单帧或 8×9 精灵图），也能直接使用 Codex 宠物库里的宠物包。

### 用量统计

<img src="docs/images/usage.jpg" alt="用量统计" width="860">

点开宠物就是用量面板：按今日 / 7 天 / 30 天 / 全部，按应用、按模型统计请求数、Token（输入 · 输出 · 缓存）、输出速度和**首字延迟（TTFT）**，并显示按小时分布和最近的请求。数据来自 [CC Switch](https://github.com/farion1231/cc-switch) 的统计库和各工具的本地会话日志。

### 订阅额度提醒

<img src="docs/images/quota.jpg" alt="订阅额度" width="860">

- **5 小时窗口 / 每周额度**：显示剩余百分比、重置倒计时，并根据已用时间判断用量节奏（从容 / 偏快 / 即将用尽）
- **额度预热**：对带 5 小时限额的订阅，在你设定的时间（默认工作日 06:00）发一个极小的请求提前开启窗口，让下一次重置落在你的工作时间里；也可以手动一键预热
- **登录状态自检**：检查 Claude / Codex / Antigravity 的登录凭据是否有效、是否已过期
- **供应商切换**：在面板里切换 CC Switch 中配置的供应商（Rust 版后端）
- Antigravity 额度每 5 分钟在后台同步一次

### 磁盘清理（Rust 版后端）

<img src="docs/images/cleanup.jpg" alt="磁盘清理" width="860">

只按规则扫描已知的垃圾位置：系统临时文件、开发工具缓存（pip / uv / conda / npm / pnpm / yarn / gradle / maven / NuGet / cargo / go）、浏览器缓存、回收站与下载目录里的旧安装包、项目构建产物（`node_modules`、`target`、`.venv`……），以及指定文件夹里的重复文件（大小 → 头部哈希 → 全文件哈希三阶段比对）。

安全原则：**永不自动删除**；缓存类永久删除，个人文件只移入回收站；需要管理员权限的位置直接跳过，不提权。设计细节见 [docs/design-disk-cleanup.md](docs/design-disk-cleanup.md)。

### 其他

- 边缘吸附、靠边半隐藏、拖拽、双击摸头、鼠标穿透
- 全屏勿扰、跟随系统勿扰、定时勿扰、临时勿扰（30 分钟 / 1 小时 / 到明早）、无操作自动休眠
- 7 套面板主题（石板蓝紫、极光紫青、深海蓝、墨玉青、暖砂铜、玫瑰暮色、雾灰石墨），透明度可调
- 陪伴统计：陪伴天数、完成任务数、摸头次数、接住的提问
- 开机自启

---

## 快速开始

### 环境要求

- Windows 10 / 11
- [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/)（Windows 11 自带）
- Rust 工具链（推荐，用于构建 Rust 版后端），或 Node.js ≥ 22.5（旧版 Node 后端，依赖内置的 `node:sqlite`）
- 可选：[CC Switch](https://github.com/farion1231/cc-switch)，用于完整的用量统计和供应商切换

### 构建并启动

```powershell
git clone https://github.com/NiMeiXueA/ai-show.git
cd ai-show
cargo build --release --manifest-path cc-pet-rs/Cargo.toml
.\start-pet.bat
```

`start-pet.bat` 会优先启动 `cc-pet-rs\target\release\cc-pet.exe`；找不到时回退到 Node 版后端（`node src/main/main.js`）。`npm start` 的行为相同，`npm run start:node` 强制使用 Node 版。

> 磁盘清理和供应商切换只在 Rust 版后端里提供。

### Antigravity 额度

`start-agy.bat`（即 `cc-pet.exe --agy`）会用 CC Switch 中当前 Antigravity 供应商的环境变量启动 `agy` CLI，其余参数原样透传。`src/scripts/agy-statusline.js` 可以配置为 Antigravity CLI 的状态栏脚本，它把额度信息写到 `~/.gemini/antigravity-cli/cc-pet-quota.json` 供 CC Pet 读取。

---

## 数据来源

CC Pet 只读本机文件，不上传任何数据。

| 来源 | 路径 |
|---|---|
| CC Switch 统计与供应商库 | `~/.cc-switch/cc-switch.db` |
| Claude Code 会话日志 | `~/.claude/projects` |
| Codex 会话日志 | `~/.codex` |
| Antigravity 会话与额度 | `~/.gemini/antigravity`、`~/.gemini/antigravity-cli` |
| CC Pet 自己的配置 | `%APPDATA%\cc-pet` |

后端只监听 `127.0.0.1`（默认端口 19847），并校验 Host 头、`Sec-Fetch-Site` 和 Content-Type。

---

## 项目结构

```
cc-pet-rs/            Rust 后端（cargo workspace）
  crates/core         纯函数：用量节奏、重置文案、价格表……
  crates/sources      数据源：CC Switch 库、Claude / Codex / Antigravity 日志、仪表盘聚合
  crates/live         实时额度、登录检查、额度预热
  crates/cleaner      磁盘清理：规则、扫描、查重、删除、安全检查
  crates/server       HTTP / SSE 接口（axum），宠物状态
  crates/app          可执行程序 cc-pet.exe：启动宠物与面板进程、监听 CC Switch 库和 Antigravity 额度文件的变化、开机自启
src/
  main/               Node 版后端（旧版，保留做兼容和对照）
  renderer/panel.html 用量面板（由 panel-host.exe 通过 WebView2 承载）
  pet/cc-pet.ps1      桌面宠物本体（PowerShell + WPF）
  bin/                panel-host.exe（面板窗口与托盘图标）及 WebView2 依赖
  scripts/            Antigravity 状态栏脚本
tests/
  contract/           契约测试：只通过 HTTP / SSE / 文件系统观察后端，Node 版和 Rust 版共用
  regression/         Rust 版回归测试
promo/                宣传片工程（见下文）
docs/                 设计文档
```

---

## 测试

```powershell
# 契约测试（默认测 Node 后端）
npm run test:contract

# 用同一套契约测试验证 Rust 后端
$env:CC_PET_TARGET_CMD = '["cc-pet-rs/target/release/cc-pet.exe"]'; npm run test:contract

# Rust 单元测试
cargo test --manifest-path cc-pet-rs/Cargo.toml
```

契约测试需要 Node ≥ 22.5，只能在 Windows 上运行。详见 [tests/contract/README.md](tests/contract/README.md)。

---

## 宣传片

`promo/` 里是一支 65 秒的产品宣传片（1080p · 60fps · 原创配乐），用 HTML 逐帧渲染，再用 Windows 自带的 Media Foundation 编码，不依赖 ffmpeg 或任何 npm 包。上面的截图都取自这支片子，界面里的数字是演示数据。

重新渲染需要本地的宠物素材包（`pet-packs/`，不在仓库中）。做法见 [promo/README.md](promo/README.md)。

---

## 许可证

[Apache License 2.0](LICENSE)
