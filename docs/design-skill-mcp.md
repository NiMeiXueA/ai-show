# 设计：全局 Skill 与 MCP 管理

状态：设计已确认；第一期（只读视图）已实现；第二期（按 harness 状态下拉切换）设计已确认 · 2026-12-17

一句话：在面板里新增「扩展」页，把本机的 AI 客户端（Claude Code、Codex、Antigravity；Gemini CLI 和 OpenCode 按决定不纳入）的**用户级** Skill 和 MCP 汇总成一张「条目 × 客户端」的开关表，一处安装，按客户端勾选启用。

---

## 0. 已确认的决策

| # | 问题 | 建议 | 理由 |
|---|---|---|---|
| 1 | 和 CC Switch 的关系 | **CC Switch 库为准**：装了 CC Switch 就读写它的 `skills` / `mcp_servers` 表和 `~/.cc-switch/skills`；没装就用 CC Pet 自己的库（同结构，放 `%APPDATA%\cc-pet\library`） | 本机已经有 18 个 skill 由 CC Switch 管理、`~/.claude/skills` 里是指向 `~/.cc-switch/skills` 的符号链接。如果另起一套，两边会互相覆盖。注意：供应商切换写的是 CC Pet 自己的 `providers.db`，**不是** CC Switch 库，所以第二期写 CC Switch 库是新的做法，要单独测它和 CC Switch 同时运行时的行为 |
| 2 | 「全局」的范围 | 只管**用户级**：`~/.claude.json` 顶层 `mcpServers`、`~/.codex/config.toml` 等。项目级（`.mcp.json`、`~/.claude.json` 里的 `projects.*`）只读展示数量 | 项目级配置属于仓库，随项目走，不该被桌面工具改 |
| 3 | 插件带来的 skill / MCP | 只读展示，标「来自插件 xxx」，不能单独开关 | 它们的生命周期归插件市场管，改了下次更新会被还原 |
| 4 | 启用 skill 的方式 | 库里放一份真身，启用 = 在客户端 skills 目录里建**目录联接（junction）**；联接失败（跨卷到网络盘等）才复制 | junction 不需要管理员或开发者模式；符号链接需要。复制会让多个客户端版本不一致 |
| 5 | 未被管理的条目 | 扫描时发现直接放在客户端目录里的 skill、或只写在客户端配置里的 MCP → 标「未纳管」，提供「收编」：移入库 + 原位置换成联接 | 不收编就不能一键给别的客户端也启用；但绝不自动收编 |
| 6 | 安装来源（第一期） | 本地文件夹 / zip、粘贴 MCP JSON、从另一个客户端复制。**Git 仓库安装放第二期** | 远程下载需要做内容审查（脚本、hooks），先把本地闭环做稳 |
| 7 | MCP 体检 | 手动点「检测」才跑：stdio 型启动进程走 `initialize` + `tools/list`，10 秒超时；HTTP 型只发 `initialize`。结果缓存，**不后台自动跑** | 启动 MCP = 执行任意命令，必须是用户主动触发 |
| 8 | 密钥 | MCP 的 `env` / `headers` 值**永不**发给前端；前端只看到键名和 `••••`，编辑时是只写字段 | 和供应商模块同一原则：响应和审计日志里都不出现密钥 |
| 9a | 客户端范围 | 只管 Claude Code、Codex、Antigravity，**不管 Gemini CLI 和 OpenCode**（2026-12-17 决定），它们的配置完全不读 | 用户要求 |
| 9 | 入口 | 面板新增 subtab「扩展」，内含「Skills」「MCP」两个分页 | 和「清理」平级 |
| 10 | 后端 | 只做 Rust 版；Node 版不实现，接口返回 `{ ok:false, error:'需要 Rust 后端' }` | 和磁盘清理一致 |

---

## 1. 各客户端的落盘位置

集中在一张表里（`extensions::targets`），每行标注「已验证 / 待验证」，代码里不出现散落的路径。所有路径都走现有的 `claude_config_dir()`、`codex_home_dir()`、`home_dir()`，尊重 `CLAUDE_CONFIG_DIR`、`CODEX_HOME`。

### 1.1 Skill（目录，内含 `SKILL.md`，frontmatter 有 `name` / `description`）

| 客户端 | 用户级目录 | 状态 |
|---|---|---|
| Claude Code | `<claude_config_dir>/skills/<name>/` | 已验证 |
| Codex | `~/.agents/skills/<name>/`（优先）、`<codex_home>/skills/<name>/` | 已验证：CC Switch 给 Codex 装的 skill 落在 `~/.agents/skills`。`<codex_home>/skills/.system/` 是 Codex 内置，只读展示 |
| Antigravity | `~/.gemini/antigravity/skills/`、`~/.gemini/antigravity-cli/skills/` | 部分验证：CC Switch 的 agy 配置里 skills 目录与 `mcp_config.json`、`AGENTS.md` 同级 |

只读来源：`<claude_config_dir>/plugins/installed_plugins.json` 列出的插件目录里的 `skills/`。

### 1.2 MCP

| 客户端 | 文件 | 位置 | 格式 |
|---|---|---|---|
| Claude Code | `~/.claude.json` | 顶层 `mcpServers.<name>` | JSON：`{ type, command, args, env }` / `{ type:"http"\|"sse", url, headers }` |
| Codex | `<codex_home>/config.toml` | `[mcp_servers.<name>]` | TOML：`command`、`args`、`env`、`url`、`enabled` |
| Antigravity | `~/.gemini/antigravity/mcp_config.json`、`~/.gemini/antigravity-cli/mcp_config.json` | `mcpServers.<name>` | 文件名已从 CC Switch 确认，具体是哪个目录待验证，两个都扫（`antigravity/mcp/` 是插件数据目录，不是配置） |

注意 `~/.claude.json` 是 Claude Code 运行时频繁重写的大文件（会话状态、项目列表都在里面），只能**按键修改**，绝不整体重写；写入沿用 `client_config.rs` 的 `Change`（读→改→比对原文→原子写→可撤销），并用 `serde_json` 的 `preserve_order` 保持键序。Codex 用 `toml_edit` 保留注释和格式（项目已依赖）。

---

## 2. 数据模型

后端内部统一成一种形状，客户端各自的格式只在 `adapters/` 里转换：

```rust
struct McpServer {
    id: String,                 // CC Switch 库里的 id；未纳管的用 "unmanaged:<name>"
    name: String,               // 写进客户端配置时用的键名
    transport: Transport,       // Stdio { command, args, env } | Http { url, headers } | Sse { url, headers }
    description: Option<String>,
    managed: bool,              // 是否在库里
    targets: BTreeMap<Client, TargetState>,
}

struct Skill {
    id: String,
    name: String,
    description: String,        // 来自 SKILL.md frontmatter
    library_dir: Option<PathBuf>,
    source: SkillSource,        // Library | Plugin { name } | Unmanaged
    content_hash: String,       // 目录内容哈希，用于发现「两个客户端里同名但内容不同」
    targets: BTreeMap<Client, TargetState>,
}

enum TargetState {
    Enabled,                    // 客户端里有，且与库一致
    Disabled,                   // 客户端里没有
    Drifted { reason },         // 客户端里有，但和库不一致（被手改过 / 同名不同内容 / 联接指向别处）
    Unsupported,                // 这个客户端不支持该类型（如某客户端不支持 SSE）
}
```

**以谁为准**：列表展示的是**客户端实际生效的状态**（扫描客户端文件得出），库只是「仓库 + 期望状态」。两者不一致时显示 `Drifted`，给出「以库为准覆盖 / 把客户端的改动存回库」两个按钮，不自动修。

---

## 3. 操作与不变量

### 3.1 操作

| 操作 | 做什么 |
|---|---|
| 开关（条目 × 客户端） | MCP：在客户端配置里加/删这个键，同时更新库里 `enabled_<client>`。Skill：建/删 junction，同时更新库 |
| 收编 | 未纳管 skill：目录移入库 → 原位置换成 junction；未纳管 MCP：复制定义入库，客户端配置不动 |
| 新增 MCP | 表单（stdio / http 两种）或粘贴 JSON（自动识别 Claude / Cursor / Codex 风格），存入库，默认不在任何客户端启用 |
| 编辑 MCP | 改库，再同步到所有已启用的客户端（一次事务） |
| 安装 skill | 选本地文件夹或 zip → 校验有 `SKILL.md` → 复制入库 |
| 删除 | 先在所有客户端停用，再从库删除；skill 目录移入回收站（复用 cleaner 的回收站实现），不永久删 |
| 检测 MCP | 见决策 7，返回 `{ ok, latencyMs, tools: [name], error }` |
| 打开 | 在资源管理器里显示 skill 目录 / 在编辑器里打开 `SKILL.md` |

### 3.2 安全不变量（后端强制，每条都有单元测试）

1. **一次操作 = 一个事务。** 一次开关可能要改「库 + 客户端配置」两处，任何一步失败就用 `Change::undo` 回滚已写的部分，库用 SQLite 事务。
2. **并发修改检测。** 写客户端配置前比对读入时的原文，不一致就放弃并提示「配置刚被其他程序修改，请重试」（复用 `Change::write`）。CC Switch 正在运行时照样能用，因为两边都是比对后写。
3. **只删自己建的联接。** 停用 skill 时，目标必须是 junction 且指向库内目录才删除；是真实目录就拒绝，提示先收编。用 `symlink_metadata` 判断，绝不跟随联接删内容。
4. **路径约束。** skill 名只允许 `[A-Za-z0-9._-]`，拼出来的路径 canonicalize 后必须仍在对应 skills 根目录里。
5. **密钥不出后端。** `get-*` 接口里 `env` / `headers` 的值一律替换成 `null` + `hasValue: true`；编辑时没传的键保持原值。审计日志只记键名。
6. **备份。** 每次改客户端配置前，原文件复制到 `%APPDATA%\cc-pet\backups\extensions\<时间>\`，保留最近 20 份（复用供应商切换的 backup_root 机制）。
7. **审计日志。** 追加到 `%APPDATA%\cc-pet\extensions-log.jsonl`：时间、操作、条目、客户端、结果。
8. **dry-run。** 所有写接口支持 `dryRun: true`，返回将要改动的文件列表，契约测试用。

---

## 4. 后端（Rust）

### 4.1 位置

新建 crate `cc-pet-rs/crates/extensions`，依赖 `core`（原子写）和 `sources`（路径函数、CC Switch 库连接）：

```
extensions/src/
  lib.rs          对外：list / toggle / adopt / upsert_mcp / install_skill / remove / probe
  targets.rs      第 1 节的路径表
  library.rs      CC Switch 库 / 自有库的读写（同一 trait 两个实现）
  adapters/       claude.rs codex.rs agy.rs：McpServer <-> 客户端格式
  skills.rs       扫描、frontmatter 解析、内容哈希、junction 建/删
  probe.rs        MCP 体检（tokio::process + JSON-RPC，超时后 kill 整个进程树）
  txn.rs          多文件事务（把 client_config.rs 里的 Change 抽出来共用）
```

`client_config.rs` 里的 `Change` 挪到 `core` 或 `extensions::txn`，供应商切换改用同一份实现。

### 4.2 接口

沿用现有约定：`POST /api/...`、JSON 请求体，变化经 SSE `extensions-changed` 推送。

| 接口 | 请求 | 返回 |
|---|---|---|
| `/api/ext/list` | — | `{ ok, library: { kind:'cc-switch'\|'cc-pet'\|'none', dbPath, skillsDir, error }, clients: [{ id, name, installed, skillDirs, mcpFiles, supportsDisable, errors }], skills: [row], mcp: [row], claudeProjectMcpCount }`；row = `{ key, name, description, source:'library'\|'unmanaged'\|'plugin'\|'builtin', sourceLabel, libraryPath?, server?, states: { <client>: { state:'enabled'\|'disabled'\|'drifted'\|'off'\|'readonly', via?, path?, reason?, active? } }, issues }` |
| `/api/ext/set-state` | `{ kind:'skill'\|'mcp', key, client, action:'enable'\|'disable'\|'remove'\|'adopt'\|'use-library'\|'save-to-library', sourceClient?, confirmed?, dryRun? }` | `{ ok, changedFiles, needsConfirm?, confirmMessage?, error? }` |
| `/api/ext/reveal` | `{ kind, key, client? }` | `{ ok, path }` |
| `/api/ext/upsert-mcp` | `{ id?, name, transport, description? }` 或 `{ rawJson }` | `{ ok, id }`（第三期） |
| `/api/ext/install-skill` | `{ path }`（文件夹或 zip） | `{ ok, id }`（第三期） |
| `/api/ext/remove` | `{ kind, id }` | `{ ok }`（第三期） |
| `/api/ext/probe-mcp` | `{ id }` | `{ ok, latencyMs, tools, error }`（第三期） |

`install-skill` 接受路径是唯一的「传路径」接口：只读复制，不删除源，且源路径必须是用户经系统文件对话框选出来的（由 panel-host 弹框并把路径回传，前端不能手填）。

### 4.3 刷新

- 面板打开「扩展」页时调用 `list`（结果超过 30 秒才重新拉），另有「刷新」按钮。本机实测一次约 0.2 秒。
- **第一期没有做文件监听**，下面这条留到第二期，和写操作一起做。
- 监听各客户端配置文件和 skills 目录（`app` 里已有监听 CC Switch 库的机制，加几个路径），变化后去抖 500ms 推 `extensions-changed`。
- 扫描 skill 目录只读 `SKILL.md` 头部和目录 mtime；内容哈希按需计算并按 mtime 缓存。

---

## 5. 前端（panel.html 新 subtab「扩展」）

```
┌──────────────────────────────────────────────────────────────────────────┐
│ 日志  供应商  清理  [扩展]                                                │
├──────────────────────────────────────────────────────────────────────────┤
│ [Skills 21]  [MCP 4]                      🔍 搜索        [+ 安装 Skill]  │
├──────────────────────────────────────────────────────────────────────────┤
│                                   Claude  Codex  Gemini  Antigravity      │
│ nature-polishing                    ●      ○       ○        —        ⋯   │
│   学术英文润色与翻译                                                      │
│ grill-me                            ●      ●       ○        —        ⋯   │
│   ⚠ Claude 和 Codex 里内容不同                    [以库为准] [存回库]     │
│ frontend-design                     ○      ●       ○        —        ⋯   │
│   未纳管 · 只在 Codex 里                                   [收编]        │
│ karpathy-guidelines                 🔒                                    │
│   来自插件 andrej-karpathy-skills，只读                                   │
├──────────────────────────────────────────────────────────────────────────┤
│ 由 CC Switch 管理 · 改动会同步到 CC Switch                                │
└──────────────────────────────────────────────────────────────────────────┘
```

- **实际实现改成了卡片列表**（2026-12-17）：每张卡片是名称 + 来源徽标、最多 3 行摘要（SKILL.md 的 description，MCP 没有描述时显示命令或地址）、不一致原因（同一原因合并成「Claude Code、Codex：…」）、底部每个客户端一个状态标签（● 已启用、○ 未启用、◐ 不一致、⊘ 配置里停用、🔒 只读）。点卡片展开全文和各客户端路径。
- **第二期交互（状态下拉切换）**：点击客户端状态标签弹出下拉菜单，按「条目类型 × 客户端能力 × 当前状态」列出可切换动作：
  - Skill：`● 已安装` / `○ 未安装`；未纳管跨端提供「收编并安装」（自动收编入库并将原端换为库链接）；不一致时提供「以库为准覆盖 / 存回库 / 未安装」。
  - MCP：`● 已启用` / `⊘ 配置里停用`（仅 Codex `enabled=false`、Antigravity `disabled=true`）/ `○ 从配置移除`；未纳管跨端提供「收编并启用」；不一致时提供「以库为准覆盖 / 存回库 / 从配置移除」。
  - 只读（🔒 插件/内置）：下拉展示只读说明 +「在资源管理器中打开」。
  - 卸载库链接（junction 或指向库内的 symlink）直接删链接不弹确认；卸载或覆盖真实文件夹 / 修改过的配置时弹二次确认，原目录移入系统回收站、配置文件先备份。
  - 多路径客户端落盘规则：Codex Skill 写 `~/.agents/skills/<name>`；Antigravity 优先写 `~/.gemini/antigravity/`（仅当该目录不存在而 `~/.gemini/antigravity-cli/` 存在时写后者）。
- 列只显示本机装了的客户端（检测配置目录是否存在），其余收进「更多客户端」。
- 行尾 `⋯` 菜单：在资源管理器中显示、打开 SKILL.md、删除。
- **MCP 页**多两列信息：传输方式徽标（stdio / http），以及体检结果「✓ 12 个工具 · 340ms」/「✗ 启动失败」。点行展开看命令、参数、环境变量键名（值显示 `••••`）。
- 「新增 MCP」对话框：左边表单，右边「粘贴 JSON」，粘贴后自动解析并回填表单；保存后提示「已加入库，勾选要启用的客户端」。
- 开关是乐观更新，失败回滚并在行内显示错误（如「配置刚被其他程序修改，请重试」）。
- 底部状态条说明当前的库：「由 CC Switch 管理」或「由 CC Pet 管理（未检测到 CC Switch）」。
- 空状态：「还没有 Skill。可以从文件夹安装，或从已有客户端收编」。

**宠物**：第一期不加气泡。（可选第二期：检测到不一致时冒泡一次。）

---

## 6. 测试计划

契约测试沿用 `tests/contract` 沙盒：`HOME` / `USERPROFILE` / `CLAUDE_CONFIG_DIR` / `CODEX_HOME` 指向沙盒，伪造：

- 带 CC Switch 库（含 `skills`、`mcp_servers` 表）和不带库两种情况
- `~/.claude.json` 含大量无关键（会话、projects）——改 MCP 后这些键原样保留、键序不变
- Codex `config.toml` 带注释——改完注释仍在
- 客户端 skills 目录里混着：库的 junction、真实目录、指向库外的 junction、同名不同内容的目录

必须覆盖：

- 开关后客户端文件和库同时变化；中途写失败（把目标文件设只读）→ 两边都回滚
- 读入后文件被改 → 拒绝写入
- 停用真实目录形式的 skill 被拒绝；指向库外的 junction 不被删除
- `list` 响应里搜不到任何 env / headers 的值（用固定的假密钥字符串全文搜索）
- skill 名含 `..`、`/`、`:` 被拒绝
- dry-run 不改动任何文件
- 体检：沙盒里放一个会挂住的假 MCP 脚本 → 10 秒超时返回且进程树已结束

---

## 7. 分期

1. **只读视图** ✅ 已实现：`crates/extensions`（`targets` / `library` / `skills` / `mcp` / `plugins`）、`POST /api/ext/list`、面板「扩展」页。测试：crate 单元测试 + `tests/list.rs`（假 home + junction + 旧版 CC Switch 库）+ `tests/contract/extensions.test.mjs`。
2. **开关 + 收编 + 删除**：事务、备份、审计、契约测试。
3. **新增 / 编辑 MCP、安装 skill、MCP 体检。**
4. 第二期：从 Git 仓库安装 skill（复用 CC Switch 的 `skill_repos` 表）、安装前内容审查、宠物气泡。

## 8. 待验证

- Antigravity 的用户级 skills 目录是否存在、叫什么。
- Antigravity 的 MCP 配置文件确切路径（`mcp_config.json` 还是 `settings.json` 的 `mcpServers`）。
- 文件夹里没有 SKILL.md 的 skill 合集（如 `claude-scientific-skills`）客户端到底会不会加载里面的子 skill；第一期按「不会加载」标为不一致。
- CC Switch 写客户端 skill 时用的是符号链接还是 junction（本机 `nature-*` 是 SYMLINKD）、自身是否会在启动时按库重写客户端配置（会的话我们必须先写库，否则改动会被它还原）。
