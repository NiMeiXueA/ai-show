# 设计：磁盘清理 + Rust 后端重写

状态：设计已确认，未实现 · 2026-12-14

## 0. 已确认的决策

| # | 问题 | 决定 |
|---|---|---|
| 1 | 扫描范围 | **规则扫描为主**：只扫已知垃圾位置；重复文件是单独功能，只扫用户指定的文件夹 |
| 2 | 删除去向 | **按类别**：缓存/临时文件永久删除；重复文件、下载里的安装包等用户文件移入回收站 |
| 3 | pip/npm 等缓存 | **直接删缓存目录**，不调用 `pip cache purge` 之类的命令；绝不碰 site-packages / node_modules 以外的安装目录 |
| 4 | 规则类别 | 系统临时文件、开发工具缓存、浏览器缓存、回收站 + 下载旧安装包（全部纳入） |
| 5 | 查重算法 | 三阶段：大小 → 头部 64KB 哈希 → 全文件哈希 |
| 6 | 重复组保留谁 | 不在下载/临时目录、文件名不含 `(1)`/`副本`/`copy` 的优先；再按创建时间最早 |
| 7 | 触发方式 | 手动扫描 + 每 6 小时后台只统计大小；超过阈值宠物冒泡提示；**永不自动删除** |
| 8 | 管理员位置 | 跳过并在卡片上标注「需管理员，已跳过」；不做 UAC 提权 |
| 9 | 项目构建产物 | 纳入（node_modules、.venv、`__pycache__`、Rust target 等），默认不勾选，只推荐 90 天没动的项目 |
| 10 | 入口 | 面板新增「磁盘清理」subtab，宠物气泡点击直接跳过去 |
| 11 | 技术路线 | **先 A 后 B**：这一轮用 Rust 重写后端（保留 panel.html、panel-host.exe、PowerShell 宠物），契约测试守护；稳定后再单独评估迁 Tauri |

---

## 1. 清理规则目录

每条规则 = 一个根目录 + 匹配条件 + 安全条件 + 删除方式。路径一律从环境变量 / Known Folder API 解析，不硬编码盘符。

### 1.1 系统临时文件（绿色：安全，默认勾选，永久删除）

| 规则 id | 位置 | 条件 |
|---|---|---|
| `temp.user` | `%TEMP%`（通常 `%LOCALAPPDATA%\Temp`） | 只删**24 小时内没修改**的文件；空目录随后删除 |
| `temp.windows` | `%SystemRoot%\Temp` | 同上；普通用户无权限 → 标注「需管理员」跳过 |
| `temp.thumbcache` | `%LOCALAPPDATA%\Microsoft\Windows\Explorer\thumbcache_*.db`、`iconcache_*.db` | 被 Explorer 占用的直接跳过 |
| `temp.crashdumps` | `%LOCALAPPDATA%\CrashDumps` | 全部 |
| `temp.wer` | `%LOCALAPPDATA%\Microsoft\Windows\WER\ReportArchive`、`ReportQueue` | 全部 |

### 1.2 开发工具缓存（绿色，默认勾选，永久删除——都能自动重新下载）

路径优先读对应的环境变量，读不到才用默认路径。

| 规则 id | 默认位置 | 覆盖变量 | 默认勾选 |
|---|---|---|---|
| `dev.pip` | `%LOCALAPPDATA%\pip\Cache` | `PIP_CACHE_DIR` | ✅ |
| `dev.uv` | `%LOCALAPPDATA%\uv\cache` | `UV_CACHE_DIR` | ✅ |
| `dev.conda` | `<conda 根>\pkgs\*.tar.bz2`、`*.conda` | `CONDA_PKGS_DIRS` | ✅ **只删压缩包**，不删解压后的包目录（环境可能链接到它们） |
| `dev.npm` | `%LOCALAPPDATA%\npm-cache\_cacache` | `npm_config_cache` | ✅ |
| `dev.pnpm` | `%LOCALAPPDATA%\pnpm\store` | `PNPM_HOME` | ⬜ 删了之后所有项目下次 install 都要重新下载 |
| `dev.yarn` | `%LOCALAPPDATA%\Yarn\Cache` | `YARN_CACHE_FOLDER` | ✅ |
| `dev.gradle` | `%USERPROFILE%\.gradle\caches` | `GRADLE_USER_HOME` | ✅ |
| `dev.maven` | `%USERPROFILE%\.m2\repository` | — | ⬜ 这是本地仓库，可能含自己 install 的包 |
| `dev.nuget-http` | `%LOCALAPPDATA%\NuGet\v3-cache` | — | ✅ |
| `dev.nuget-packages` | `%USERPROFILE%\.nuget\packages` | `NUGET_PACKAGES` | ⬜ |
| `dev.cargo` | `%USERPROFILE%\.cargo\registry\cache`、`registry\src`、`git\checkouts` | `CARGO_HOME` | ✅ |
| `dev.go` | `%LOCALAPPDATA%\go-build` | `GOCACHE` | ✅ |

### 1.3 浏览器缓存（绿色，默认勾选，永久删除）

| 规则 id | 位置 |
|---|---|
| `browser.chrome` | `%LOCALAPPDATA%\Google\Chrome\User Data\<每个 Profile>\{Cache, Code Cache, GPUCache}` |
| `browser.edge` | `%LOCALAPPDATA%\Microsoft\Edge\User Data\<每个 Profile>\{Cache, Code Cache, GPUCache}` |

只删这三个子目录。**绝不碰** Cookies、History、Login Data、Local Storage、IndexedDB。浏览器开着时被占用的文件跳过，卡片提示「浏览器运行中，X 个文件被占用已跳过，关闭浏览器后可再清理」。

### 1.4 回收站 + 下载旧安装包

| 规则 id | 内容 | 默认 | 删除方式 |
|---|---|---|---|
| `recycle.bin` | 回收站（`SHQueryRecycleBinW` 取大小） | ⬜ | `SHEmptyRecycleBinW`，**确认框里写明不可恢复** |
| `downloads.installers` | 下载文件夹（`FOLDERID_Downloads`）里 30 天前的 `.exe .msi .zip .7z .rar .iso` | ⬜ | 移入回收站 |

### 1.5 项目构建产物（琥珀色：需确认，默认不勾选，永久删除）

用户在设置里添加「项目根目录」（如 `D:\48174\projects`），向下最多 6 层找：

| 产物 | 必须同时存在的旁证（防误删同名文件夹） |
|---|---|
| `node_modules` | 同级 `package.json` |
| `.venv` / `venv` | 目录内有 `pyvenv.cfg` |
| `__pycache__` | 目录内有 `.pyc` |
| `target` | 同级 `Cargo.toml` |
| `.next` / `.nuxt` / `.turbo` | 同级 `package.json` |

找到产物后**不再向它内部递归**。项目「最后活动时间」= 项目根目录下非产物文件的最新 mtime（只看前两层，够用且快）。超过 90 天的项目标「推荐清理」。

### 1.6 重复文件（蓝色：你的文件，移入回收站）

见第 3 节。

---

## 2. 安全不变量（后端强制，前端无法绕过）

这些规则写在 Rust 的 `cleaner` 模块里，每条都要有单元测试：

1. **只能删扫描结果里的条目。** 删除接口只接受 `scanId + 条目 id`，不接受路径。桥接服务是 HTTP，绝不能出现「传一个路径就删」的接口。
2. **路径必须仍在规则根目录内。** 删除前对路径 canonicalize，检查前缀；遍历时**不跟随**符号链接 / junction（删的是链接本身，不是目标）。
3. **删除前重新 stat。** 大小或 mtime 与扫描时不同 → 跳过，原因「文件已变化」。
4. **系统黑名单。** 永远拒绝：`%SystemRoot%`（Temp 除外）、`Program Files*`、`ProgramData`（WER 除外）、用户 profile 根、各盘根目录，以及任何规则根目录本身（只删内容，不删根）。
5. **每个重复组至少保留 1 个。** 后端按组校验，违反就整组拒绝。
6. **占用的文件跳过**，计入「已跳过」并给出原因，不重试、不弹窗。
7. **云盘占位文件跳过。** 带 `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS` / `RECALL_ON_OPEN` / `OFFLINE` 的文件（OneDrive 未下载文件）既不哈希也不删——读它会触发下载。
8. **审计日志。** 每次删除追加到 `%APPDATA%\cc-pet\cleanup-log.jsonl`：时间、规则、路径、大小、方式、结果。
9. **dry-run。** 删除接口支持 `dryRun: true`，走完全部校验但不删，契约测试用它。

---

## 3. 重复文件检测

```
用户选的文件夹
   │ 并行遍历（不跟随链接，跳过黑名单、隐藏系统文件、云占位文件、< minSize 的文件）
   ▼
按 size 分组 ──只有 1 个的组丢掉
   ▼
硬链接去重：同一 (卷序列号, FileIndex) 只算一个文件（它们本来就不占双份空间）
   ▼
读头部 64KB → xxh3-64 ──分组，只有 1 个的组丢掉
   ▼
全文件 BLAKE3（1MB 缓冲顺序读） ──分组
   ▼
重复组（按可释放空间 = size × (n-1) 降序）
```

- `minSize` 默认 1MB，可调。
- 哈希并发：SSD 4 线程，机械盘 1 线程（`IOCTL_STORAGE_QUERY_PROPERTY` 查 `IncursSeekPenalty`；查不到按 SSD）。
- 预选保留项（每组恰好一个）打分，分数最低者保留：
  1. 路径在下载 / 临时 / 回收站目录 +100
  2. 文件名匹配 `\(\d+\)`、`副本`、`copy`、`- 复制` +50
  3. 路径深度 × 1
  4. 同分时创建时间最早者保留
- 扫描期间文件被改：全哈希阶段读到的 size 与第一阶段不同 → 移出该组。

---

## 4. 后端（Rust）

### 4.1 工程结构

```
cc-pet-rs/                      cargo workspace
  crates/
    core/      纯逻辑：用量聚合、节奏/重置文案、价格匹配、agy 输出解析
               （cargo test 读 tests/contract/cases/pure-functions.json）
    sources/   数据源：cc-switch SQLite（rusqlite bundled，只读）、
               Claude/Codex/Antigravity 会话日志增量读取、agy 额度缓存、凭据
    live/      联网额度：Claude OAuth（含刷新锁）、Codex、智谱、agy CLI
    cleaner/   规则目录、扫描、查重、删除、安全不变量、审计日志
    server/    HTTP + SSE（axum，只绑 127.0.0.1），Host/Sec-Fetch-Site/Content-Type 过滤
    app/       main：启动 panel-host.exe / WPF 宠物、托盘命令、注册表、预热调度、进程检测
```

### 4.2 并发模型

- tokio 多线程运行时处理 HTTP；**所有文件扫描和哈希在 `spawn_blocking` / rayon 线程池里跑**，绝不阻塞 `/pet-summary`（宠物 UI 线程同步轮询它）。
- 同一时刻最多一个清理扫描、一个删除任务；新请求返回 `{ ok:false, error:'已有扫描在进行' }`。
- 取消：每个任务一个 `CancellationToken`，遍历每个目录、哈希每 1MB 检查一次。
- 进度经 SSE 推送，节流到每秒最多 10 次。

### 4.3 为什么快

- Windows 上 `std::fs::read_dir` 底层就是 `FindFirstFileExW`，`DirEntry::metadata()` 直接用查找结果里的大小/时间/属性，**不需要逐个文件 stat**。遍历用 `jwalk`（rayon 并行）或自写的工作窃取遍历。
- 规则扫描只统计大小，几十万文件通常 1–3 秒。
- 后台巡检用 `THREAD_MODE_BACKGROUND_BEGIN` 降低 IO 优先级，结果缓存 6 小时。
- 查重前两阶段淘汰掉绝大多数文件，只有真正可能重复的才读全文件。

### 4.4 删除实现

- 永久删除：逐个文件 `std::fs::remove_file`，目录自底向上 `remove_dir`（只删空目录），这样每个失败都能单独记录原因；不用 `remove_dir_all`。
- 回收站：在专用 STA 线程里用 `IFileOperation` + `FOFX_RECYCLEONDELETE | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI`，每批 500 项。
- 清空回收站：`SHEmptyRecycleBinW(NULL, NULL, SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND)`。

### 4.5 新增接口

全部沿用现有约定：`POST /api/...`、JSON 请求体、结果经 SSE 推送。

| 接口 | 请求 | 返回 |
|---|---|---|
| `/api/cleanup/get-rules` | — | `{ rules: [{ id, category, title, description, deleteMode: 'permanent'\|'recycle', defaultChecked, requiresAdmin, available }] }` |
| `/api/cleanup/scan` | `{ kind: 'rules'\|'duplicates'\|'projects', roots?, minSize? }` | `{ ok, scanId }` |
| `/api/cleanup/cancel` | `{ scanId }` | `{ ok }` |
| `/api/cleanup/get-result` | `{ scanId, groupId?, offset, limit }` | 分页条目（每组默认只给最大的 50 条） |
| `/api/cleanup/delete` | `{ scanId, selections: [{ groupId, all: true } \| { groupId, itemIds }], dryRun? }` | `{ ok, jobId }` |
| `/api/cleanup/get-settings` / `set-settings` | `{ projectRoots, duplicateRoots, minDuplicateSize, patrolEnabled, patrolThresholdBytes }` | 同左 |
| `/api/cleanup/get-history` | — | 最近 20 次清理记录 |
| `GET /open-cleanup?x&y&w&h` | 宠物气泡点击 | 显示面板 + `open-cleanup` 事件 |

SSE 事件：`cleanup-progress`、`cleanup-scan-done`、`cleanup-delete-progress`、`cleanup-delete-done`、`cleanup-patrol`。

`/pet-summary` 增加一个字段：`cleanupHint: { reclaimableBytes, text: '可以清理 6.2 GB' } | null`（只有巡检超过阈值且 24 小时内没被关掉时才非空）。

### 4.6 迁移步骤（交给反重力）

1. 建 workspace，先做 `core`，让 `pure-functions.json` 全过。
2. 做 `sources` + `server` 的只读部分 → `dashboard.test.mjs`、`pet-summary.test.mjs`、`bridge.test.mjs` 通过。
3. 配置类接口 → `pet-config.test.mjs`、`app-state.test.mjs` 通过。**此时 `npm run test:contract` 在 Rust 版上全绿。**
4. 做 `app`（panel-host、WPF 宠物、托盘、注册表、进程检测、预热调度），按 `tests/contract/README.md` 末尾的清单人工验证。
5. `start-pet.vbs` 改为启动 Rust exe；Node 版保留一个版本周期作为回退。
6. 再做 `cleaner` 和新接口，**先写契约测试（用 dry-run + 沙盒里伪造的缓存目录）再实现**。
7. 最后改 panel.html 加「磁盘清理」subtab，宠物 ps1 加气泡。

---

## 5. 前端（panel.html 新 subtab「磁盘清理」）

面板 880×580，延续现有暗色风格。原则：**每一项都用一句大白话说清楚「这是什么、删了会怎样」**，用颜色区分风险。

```
┌──────────────────────────────────────────────────────────────────────┐
│ 请求日志  供应商/额度  模型  登录状态  [磁盘清理]                    │
├──────────────────────────────────────────────────────────────────────┤
│  可释放  12.4 GB                          上次扫描 3 分钟前  [重新扫描] │
│  ████████████████████░░░░░░  扫描中… 已检查 182,331 个文件           │
├──────────────────────────────────────────────────────────────────────┤
│ [垃圾文件]  [项目产物]  [重复文件]                                    │
│                                                                      │
│ ● 安全可清理                                                          │
│ ☑ 🗂 pip 下载缓存            3.1 GB   12,402 个   永久删除      ▸     │
│      pip 装包时留下的安装包副本，删了以后再装同一个包会重新下载        │
│ ☑ 🗂 npm 缓存                2.4 GB              永久删除      ▸     │
│ ☑ 🌐 Chrome 缓存             860 MB              永久删除      ▸     │
│      ⚠ 浏览器运行中，37 个文件被占用已跳过                           │
│ ☐ 🔒 Windows 临时文件        —        需管理员，已跳过                │
│                                                                      │
│ ● 需要确认                                                            │
│ ☐ 🗑 回收站                  1.2 GB              清空后无法恢复  ▸    │
│ ☐ 📦 下载里的旧安装包        940 MB   23 个       移入回收站     ▸    │
├──────────────────────────────────────────────────────────────────────┤
│ 已选 6.4 GB（其中 0 B 移入回收站）                      [ 清理 ]      │
└──────────────────────────────────────────────────────────────────────┘
```

- **颜色**：绿色 = 安全可清理（缓存/临时），琥珀 = 需要确认（回收站、安装包、项目产物），蓝色 = 你的文件（重复文件）。
- **删除方式徽标**每行都显示：「永久删除」/「移入回收站」/「清空后无法恢复」。
- 点 ▸ 展开：按大小列出前 50 个条目（路径、大小、修改时间），可单独取消勾选，可「在资源管理器中显示」。
- **项目产物**页：按项目一行（项目名、路径、最后活动「4 个月前」、可释放大小、产物类型标签），超过 90 天的带「推荐」标记。顶部「添加项目目录」。
- **重复文件**页：先选文件夹 + 最小文件大小 → 扫描 → 每组一张卡片，组内每个文件一行，单选「保留」（预选好），其余自动勾选删除；卡片标题显示「3 份 · 可释放 1.2 GB」。
- **清理确认框**按删除方式分开列：「永久删除 5.2 GB（pip、npm、Chrome 缓存）」「移入回收站 1.2 GB（23 个安装包）」，回收站项单独红字警告。
- **结果页**：「已释放 6.1 GB · 跳过 41 个」，可展开跳过原因（被占用 / 已变化 / 无权限）。
- **空状态**：「很干净，没什么可清理的 ✨」；从未扫描时显示一个大的「开始扫描」按钮。
- 扫描/删除过程中切换 subtab 不中断，回来能看到进度（状态在后端，前端靠 SSE 恢复）。

**宠物**：巡检发现可释放空间超过阈值（默认 5 GB）时，宠物头顶冒泡「可以清理 6.2 GB 🧹」，点击打开面板的磁盘清理页；右键「24 小时内不再提醒」。

---

## 6. 测试计划（清理功能）

契约测试沿用 `tests/contract` 的沙盒机制：`LOCALAPPDATA` 指向沙盒，在里面伪造 `pip\Cache`、`npm-cache`、`Temp`（含新旧文件）、带 `package.json` 的项目、重复文件、硬链接、符号链接/junction。必须覆盖：

- 规则扫描的大小/数量；24 小时内的临时文件不出现
- dry-run 删除不改动任何文件；真实删除后文件消失、审计日志有记录
- 删除请求里伪造的 itemId / 路径被拒绝；扫描后文件被修改 → 跳过
- junction 指向沙盒外的目录：扫描不进去，删除只删 junction 本身
- 重复组：硬链接不算重复；全部勾选删除被拒绝；预选保留项符合打分规则
- 扫描进行中 `/pet-summary` 仍在 200ms 内返回
