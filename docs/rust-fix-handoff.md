# CC Pet Rust 修复交接单

## 可以直接发给修复 AI 的任务

> 请在当前 Windows 项目中按本交接单修复 01–20 号问题。先读 `docs/rust-review-2026-12-14.md` 和 `tests/regression/`，再对照当前代码定位。优先修复清理范围、重复文件保护、进程归属和配置回滚，然后恢复清理页。保留已有工作区修改、原有契约和测试断言。按批次修改，每批重新编译对应 Rust 程序、运行相关测试，最后关闭诊断开关跑完整验收。只使用隔离样本，别用真实文件验证删除、清空回收站、调用真实付费预热或终止正在使用的桌宠。交付时按编号列出改动、实测结果和剩余风险。

这份交接单配合现有仓库使用。原报告记录了首次检查时的行号。之后面板和后端有并行更新，请按下面的函数名定位，保留供应商管理等新功能。测试编号与原报告一致。

## 先建立基线

在项目根目录打开 PowerShell。当前机器使用 Windows x64 GNU 工具链，默认 MSVC 缺少 `link.exe`。建议先用 Debug 版本，避免覆盖正在运行的 Release 程序。每轮改动 Rust 后重新构建。

```powershell
cargo +stable-x86_64-pc-windows-gnu build --locked --manifest-path cc-pet-rs/Cargo.toml --bin cc-pet
if ($LASTEXITCODE -ne 0) { throw '构建失败，不要继续测试旧程序' }
$env:CC_PET_TARGET_CMD = '["cc-pet-rs/target/debug/cc-pet.exe"]'
$env:CC_PET_DIAG_ESC = '0'
node --test --test-reporter=spec --test-concurrency=2 'tests/regression/*.test.mjs'
```

**修复前实测共 45 条，通过 9 条，失败 36 条，跳过 0 条。** 同一个缺陷会影响多条用例。测试以期望的正确行为为断言，修好后目标为 45 条全部通过。基线记录于 2026-12-14，Debug 程序 SHA-256 前 12 位为 `774477DECA8E`，面板为 `A281A967DDCC`。

| 测试文件 | 对应编号 | 通过 / 总数 | 测试边界 |
| --- | --- | --- | --- |
| `cleaner.test.mjs` | 01、02、05、06、09 | 4 / 14 | 临时目录、真实扫描、分页与模拟删除 |
| `lifecycle.test.mjs` | 03、12、13 | 1 / 4 | 脚本静态检查、模拟占用端口、真实双实例、SSE |
| `desktop.test.mjs` | 10、11、14、20 | 1 / 7 | 真 Rust 进程与模拟面板、离线 CLI 通信 |
| `data.test.mjs` | 15、16、17、18 | 2 / 10 | 合成额度、三种日志、配置错误和旧帧保护 |
| `panel.test.mjs` | 04、05、07、08、19 | 1 / 10 | 无界面 Chrome、实际页面、本机测试服务，浏览器删除请求全部拦截 |

## 第一批　先保护文件和进程

Rust 模块路径相对 `cc-pet-rs/crates/`。先跑 `cleaner.test.mjs`，再按编号跑 03、18。保护规则通过之前，避免发布已恢复删除入口的界面。

| 编号 | 改动位置与建议 | 验收条件 |
| --- | --- | --- |
| 01 | `cleaner/src/rules.rs` 的 `build_rules`。只认明确的 `_cacache` 和 `store`。子目录缺失时跳过该规则，禁止回退为扫描整个环境变量目录。 | 缺失时父目录普通文件入选数为 0。子目录存在时只选中其中的样本，npm 默认勾选，pnpm 默认不勾选。 |
| 02 | `cleaner/src/lib.rs` 的 `start_delete` 与 `deleter.rs` 的 `execute_delete` 共用一次选择解析。按组取最终 ID 并集，拒绝全选。扫描时保留全文件摘要，执行前重新确认至少一份未选文件仍与摘要匹配。整组不安全时拒绝或整组跳过。 | 分两条提交也不能全删。保留文件不存在、改长、同大小同时间但内容变化时，均不能移走原内容的最后一份。正常二选一预览为 1 个、2,048 字节。 |
| 03 | `src/pet/cc-pet.ps1` 取消全局命令行子串匹配终止逻辑。用 `app/src/main.rs` 持有的子进程句柄管理当前桌宠，单实例按端口和实例身份判断。 | 静态保护用例通过。另在隔离桌面验证重启只影响本实例，其他 PowerShell 进程存活。 |
| 06 | `cleaner/src/scanner.rs` 的 `dir_size_and_files` 每个目录从零编号。合并产物后按组统一编号，或以组内相对路径生成唯一 ID。 | 同一项目的 `node_modules` 和 `.next` 两条 ID 不同，单选各为 321、456 字节，全选为 2 个、777 字节。 |
| 09 | `scan_duplicates` 按卷号和文件索引聚合硬链接。先挑选稳定的代表名称，再比较独立副本。保留分数、创建时间同分时，可先选较短的文件名，再用完整路径作稳定排序。 | 正反创建顺序均推荐 `report.pdf`，硬链接不重复计量。保留原 `cleanup.test.mjs` 的断言。 |
| 18 | `server/src/lib.rs` 的 `save_pet_config` 返回写入结果。先暂存新帧和配置，提交失败回滚旧帧，成功后才递增版本号。沿用契约中的 `custom-pet/frame_N.png` 和无有效帧回退行为。重置走相同的错误处理，前端只在成功后显示已应用。 | 模拟配置路径不可写时，保存、重置均明确报错，版本不变，原帧逐字节不变。正常保存和重置仍通过原契约。 |

## 第二批　恢复面板交互

主要修改 `src/renderer/panel.html`。先做 04，再做 05、07、08。19 可独立处理。

| 编号 | 改动建议 | 验收条件 |
| --- | --- | --- |
| 04 | 清理模块统一使用已有 `escapeHtml`，保留路径、标题和属性的转义。 | 首次点击及切换三个子页均无脚本异常。 |
| 05 | `cleanup-scan-done` 是摘要。调用 `cleanupGetResult`，以 `scanId + groupId + offset` 分页，加载期间阻止提交不完整选择。查重必须有明确的保留项，排除文件时不能发送 `all:true`。 | 两份文件可改选保留项。51 份跨越默认 50 条分页，提交恰好 50 个不同 ID，保留项不在其中。项目取消一项后只提交另一项。 |
| 07 | 使旧扫描选择失效，或在后端分别保存有效快照。请求返回后检查 `ok`，拒绝时解除忙碌状态并提示重扫。只处理当前扫描和任务对应的事件。 | 项目扫描 → 查重 → 返回项目，不可提交已过期结果。模拟 HTTP 200 且 `ok:false` 后无持续“正在清理”，能看到原因。 |
| 08 | 目录草稿独立保存。仪表盘更新避免重建有未保存内容的表单。将手动重扫与删除后的自动刷新区分开，保留上次结果。 | 仪表盘推送后输入不丢，自动刷新后仍可展开跳过原因。 |
| 19 | 在 `extractPetFrames` 按最终编码体积控制分辨率。若需要更大上限，只单独调整保存接口的上限，保留总量限制。超限时提示可操作的缩图建议。 | 64 像素单格的图集必须保存 8 帧。288 像素高熵图集应成功保存，或给出尺寸限制和处理方法。裸露的 413 或网络错误不合格。 |

## 第三批　启动、退出与桌面行为

| 编号 | 改动位置与建议 | 验收条件 |
| --- | --- | --- |
| 10 | `app/src/main.rs` 的 `get_live_conversations` 目前直接返回空数组。参考 `src/main/sessionDetector.js`，解析近期会话，提取标题、等待状态和上下文用量。过滤子进程和预热会话。 | 用例验证同一 Codex 会话从进行中进入待回答，再完成，思考标志与问题同步清除。补测两个会话的前台切换和 Claude、Antigravity。 |
| 11 | 面板读线程是普通线程。在创建时传入 Tokio 句柄，或投递到异步通道。托盘与 HTTP 刷新复用同一处理函数。 | 模拟托盘点击后收到 `dashboard-updated` 和 `agy-quota-synced`。离线额度查询失败也应发出结果。 |
| 12 | `app/src/main.rs` 端口占用时先做只读身份确认，确认是同一应用后再切换面板并检查响应。失败时带端口号非零退出，隐藏启动保留可见诊断。 | 404 模拟服务没有收到切换请求。真实第二实例切换原面板且正常退出。 |
| 13 | `server/src/lib.rs` 的 `sse_events` 同时监听关闭信号。建议用能保留关闭状态的取消令牌，避免通知丢失。退出等待设置上限。 | 保持独立 SSE 客户端不主动断线，退出接口响应后 5 秒内进程正常退出。 |
| 14 | 读取真实工作区及 `workHeight`。小屏先约束可用尺寸，再计算合法上下界。屏幕比固定面板还小时，需要宿主配合缩放或提供滚动。 | 800×1152、1024×552 不再触发 clamp 异常，负坐标副屏不遮挡任务栏，1920×1032 正常。模拟宿主只检查命令和坐标，另做实机可见性复测。 |
| 20 | `live/src/quota.rs` 的 `run_hidden_command` 要在超时和取消时终止并回收自己启动的进程。直接进程可用 `kill_on_drop` 配合显式等待，脚本派生进程另用受控进程树管理。 | 模拟 CLI 在应用报告超时后不能继续响应结束标记。该用例走实际的 30 秒超时分支。另测脚本启动的子进程。 |

## 第四批　额度和增量用量

| 编号 | 改动位置与建议 | 验收条件 |
| --- | --- | --- |
| 15 | `live/src/preheat.rs` 的 `run_preheat_internal` 检查数据新鲜度和重置时间。过期的非零使用率不能证明窗口仍在计时。无法确认时明确报告，避免同日永久跳过或重复付费发送。 | 过期两小时的缓存不能标记为已跳过。有有效窗口的正向用例仍正常跳过。 |
| 16 | `sources/src/codex_logs.rs` 优先使用绝对重置时间。相对秒数以额度事件时间为基准转成绝对时间，缺时间戳时固定首次读取基准。 | 同一记录多次读取的截止时间一致。1 秒窗口到期后使用率归零。 |
| 17 | Codex、Claude、Antigravity 三套 `sync_file` 增量缓存同时检查文件标识、大小和修改时间。同长度改写或文件替换要重建缓存，追加仍走增量。按实际读取字节推进偏移并保留未完成的行。 | 同长度改写后输出 token 由 100 更新到 900，无需重启。追加半行时不增加请求，补齐换行后只计一次。 |

## 分项复测和正式验收

这些命令在项目根目录执行，沿用上面的 Debug 目标。单独排查时可以按编号筛选，也可以直接运行一个文件。

```powershell
node --test --test-name-pattern='^#0(1|2|6|9) ' 'tests/regression/cleaner.test.mjs'
node --test --test-name-pattern='^#(03|12|13) ' 'tests/regression/lifecycle.test.mjs'
node --test 'tests/regression/data.test.mjs'
node --test 'tests/regression/desktop.test.mjs'
node --test 'tests/regression/panel.test.mjs'
```

**仅在 04 未修好时分开诊断后续页面问题。** 运行下面的命令可以在下游用例的临时页面内补一个 `esc` 别名。04 始终测试原页面。这个开关不会写入前端文件。诊断实测 10 条里 1 条通过、9 条失败，确认分页选择、失效快照、表单和结果消失等问题独立存在。正式验收关闭开关。

```powershell
try {
    $env:CC_PET_DIAG_ESC = '1'
    node --test --test-reporter=spec 'tests/regression/panel.test.mjs'
} finally {
    $env:CC_PET_DIAG_ESC = '0'
}
```

**最终验收**在每次构建成功后执行以下各项，并分别检查退出码。当前原有契约测试 102 条通过 101 条，失败项为 `tests/contract/cleanup.test.mjs` 第 215 行的硬链接路径断言。修复目标为 Rust 测试、原有契约及新增回归全部通过，不能只看最后一个进程的退出码。

```powershell
$env:CC_PET_TARGET_CMD = '["cc-pet-rs/target/debug/cc-pet.exe"]'
$env:CC_PET_DIAG_ESC = '0'
cargo +stable-x86_64-pc-windows-gnu test --locked --workspace --manifest-path cc-pet-rs/Cargo.toml
$rust = $LASTEXITCODE
node --test --test-concurrency=3 'tests/contract/*.test.mjs'
$contract = $LASTEXITCODE
node --test --test-concurrency=2 'tests/regression/*.test.mjs'
$regression = $LASTEXITCODE
if ($rust -or $contract -or $regression) { throw "Rust=$rust Contract=$contract Regression=$regression" }
```

根目录的 `start-pet.bat` 会优先启动 Release 程序，找不到时回退到 Node。Debug 测试通过后，若要实际交付桌面版，请在已有实例正常退出后构建 Release，设置 `$env:CC_PET_TARGET_CMD = '["cc-pet-rs/target/release/cc-pet.exe"]'`，用同样的 Node 命令复测。直接运行 `npm start` 仍会进入旧 Node 版。

## 测试环境与人工验收

- 压缩包按项目根目录的相对路径存储，只含报告、交接单和新增测试。测试复用项目里的 `tests/contract/lib/harness.mjs`、`fixtures.mjs` 和 `src/assets`。接收方需要有项目源码。若共享同一个工作区，直接使用现有文件即可。
- 实测环境为 Windows、Node 24.14、Playwright 1.62.1 和 Chrome。浏览器用例先查找本地 Playwright，再尝试 Codex 提供的运行库。若两者都没有，可在测试目录单独安装 `npm.cmd install --prefix tests/regression --no-save --package-lock=false playwright@1.62.1`。仅装有 Edge 时可设置 `$env:CC_PET_BROWSER = 'msedge'`。硬链接测试要求临时目录在支持硬链接的本地卷上。
- 桌面测试用 Windows 自带的 .NET Framework 4 C# 编译器在临时目录编译 `DesktopFixture.cs`。先用无界面探测确认 `CC_PET_ROOT` 生效，再运行模拟宿主和空桌宠脚本。20 号测试需要约 31 秒。无需实际登录订阅，需允许本机回环连接。
- 新增接口清理用例只发送 `dryRun:true`，浏览器拦截删除请求。规则扫描仍可能通过 Windows API 读取系统临时目录、下载目录和回收站的元数据。原有契约中的实际删除只针对它创建的样本。03 是静态检查，不能证明所有进程管理路径安全。
- 人工复测应在隔离的 Windows 账户或虚拟机中进行。用两个端口和一个无关的同名测试脚本验证重启仅影响当前实例。用托盘菜单验证刷新、显隐、退出和第二次启动。用窄屏、竖屏、负坐标副屏确认面板完整可操作。最后检查配置保存失败时的提示和重启后的旧帧。无需使用真实账号发付费请求。
