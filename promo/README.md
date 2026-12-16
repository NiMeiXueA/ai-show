# CC Pet 宣传片

65 秒、1920×1080、60fps，H.264 + AAC。画面是一张 HTML 页面（`index.html` + `style.css` + `app.js`），每一帧都是时间 t 的纯函数；渲染时用本机 Chrome 逐帧截图，交给 Windows 自带的 Media Foundation 编码。整套流程不依赖任何 npm/pip 包，也不需要 ffmpeg。

## 重新出片

```powershell
python scripts/extract_hd_frames.py   # 从 pet-packs 原始 sheet 抠 3 倍分辨率角色帧 -> assets/pet/（只需一次）
python scripts/music.py               # 合成配乐与音效 -> assets/music.wav
cargo build --release --offline --manifest-path encoder/Cargo.toml   # 编码器（只需一次）
node scripts/render.mjs               # 整片 -> out/cc-pet-promo.mp4（约 8–10 分钟）
```

常用参数：

- `node scripts/render.mjs --stills 5.3,13.6 --scale 0.5`：只截几张静帧到 `out/stills/`，改画面时先用这个看效果
- `--from 12 --to 22 --out out/seg.mp4 --no-audio`：只渲染一段
- `--kbps 12000`：码率参数。经 NVENC 实际码率约为该值的 2 倍（12000 ≈ 25 Mbps）
- `--workers 5`：并行渲染的窗口数

浏览器里直接打开 `index.html` 可以实时预览（带音乐）：点击播放/暂停，←/→ 跳 2 秒。

## 分镜（96 BPM，每个转场都在小节线上）

| 时间 | 段落 |
|---|---|
| 0–5s | 冷开场：终端敲命令，"AI 正在替你写代码 / 而你，只能盯着终端干等" |
| 5–12.5s | 主角登场 + CC Pet 字标 |
| 12.5–22.5s | 实时状态感知：阅读 → 编写 → 运行 → 思考 → 分派 → 等你确认 → 完成 |
| 22.5–30s | 一张参考图 → 35 套动作墙 |
| 30–40s | 用量统计面板 + 首字延迟特写 |
| 40–47.5s | 订阅额度环 + 额度预热 / 登录自检 / 供应商切换 |
| 47.5–52.5s | 磁盘清理 |
| 52.5–57.5s | 卡点快剪：8 个特性，背景跟随 7 套面板主题换色 |
| 57.5–65s | 庆祝 + 品牌定版 |

改文案或时间点：画面在 `app.js`（`STATES`、`LINES`、`MODELS`、`GAUGES`、`CLEAN`、`MONT` 等常量和各 `sN()` 函数），对应的音效时间点在 `scripts/music.py` 的 sound design 段，两边要一起改。

界面里的数字（请求数、Token、额度百分比、清理大小等）是演示数据，不是真实统计。
