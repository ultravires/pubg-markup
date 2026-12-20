# PUBG 地图点位悬浮层

一个用 Rust 写的 PUBG 地图点位悬浮层。它只做一件事：在屏幕上画一层带透明通道的图标。
不注入游戏、不读取游戏内存、不抓鼠标、不抢焦点；鼠标点击会穿透到下层窗口。

## 功能

- `Home` 显示，`End` 隐藏
- `PgUp` / `PgDn` 循环切换地图（只在悬浮层显示时注册，隐藏后释放按键）
- 屏幕左上角显示地图中文名、英文名、图例数量、当前序号
- 6 张地图：艾伦格、米拉玛、泰戈、维寒迪、荣都、帝斯顿
- 固定载具 / 车库：方向盘图标（青色，filled）
- 密室 / 安全门：钥匙图标（金色，filled）
- 图标带深色描边；文字使用 1px 八方向描边
- 每张地图自带底图（2048px 拼接图），按屏幕高度等比缩放并水平居中
- exe 与窗口图标（构建时由 `assets/icon.ico` 嵌入）

## 快捷键

| 按键 | 功能 |
| --- | --- |
| `Home` | 显示 |
| `End` | 隐藏 |
| `PgUp` | 上一张地图（仅显示时） |
| `PgDn` | 下一张地图（仅显示时） |
| `Ctrl+End` | 退出程序 |

说明：PUBG 默认把 `PageUp` / `PageDown` 用于密位归零。本程序只在悬浮层显示时注册这两个全局热键，
隐藏时游戏仍可正常使用；显示时游戏收不到这两个键。如需改键，修改 `src/main.rs` 中
`register_global_hotkeys` / `set_page_keys` 里的虚拟键码即可。

## 构建与运行

需要 Rust stable（MSVC toolchain）。

```powershell
cargo build --release
target\release\pubg-markup.exe
```

启动后默认隐藏，按 `Home` 显示。同一时间只允许一个实例，重复启动会直接退出。
调试时可带参数直接显示：

```powershell
target\release\pubg-markup.exe --show --map erangel
```

`--map` 可选：`erangel`、`miramar`、`taego`、`vikendi`、`rondo`、`deston`。

图标：`build.rs` 会调用 Windows SDK 的 `rc.exe`，把 `assets/icon.ico` 编进 exe（会通过注册表
`KitsRoot10` 定位 SDK，因此 SDK 装在非 C 盘也可以）。若找不到 `rc.exe`（例如非 MSVC 工具链），
构建照常成功，只是没有 exe 图标。图标可用 `python -I tools/make_icon.py` 重新生成。

日志：`%TEMP%\pubg-markup.log`，包含实际读取到的屏幕分辨率、窗口 DPI、每张地图的解码/缩放耗时；
超过 1MB 时在下次启动清空。

## 分辨率与显示

- 程序按 Per-Monitor V2 DPI 感知运行。在当前 Windows 缩放 125% 的环境下，读取到物理分辨率
  `2560×1440`，与 PUBG 的 `2560×1440` 一致。
- 地图区域取 `min(宽, 高)` 的正方形，垂直铺满、水平居中。2560×1440 时为 `1440×1440`，
  左右各留 560px 透明区。
- 只在窗口化 / 无边框窗口模式下可见。独占全屏（exclusive fullscreen）会盖住任何外部悬浮层；
  当前 PUBG 配置是窗口化（`FullscreenMode=2`），可以直接使用。若切换到独占全屏，请改为
  “全屏(窗口化)”。
- 不抢焦点（`WS_EX_NOACTIVATE`）、不出现在 Alt-Tab（`WS_EX_TOOLWINDOW`）、鼠标完全穿透
  （`WS_EX_TRANSPARENT` + `WM_NCHITTEST=HTTRANSPARENT`）。因此点击会落到下层的游戏/程序上，
  悬浮层本身不接收鼠标事件。

## 配置

程序读取 exe 同目录或当前工作目录的 `config.json`（都可缺省）：

```json
{
  "show_background": true,
  "background_opacity": 1.0,
  "icon_scale": 1.0,
  "dim": 0.06
}
```

- `show_background`：是否绘制自带底图；`false` 时只画点位和面板（透明背景）。
- `background_opacity`：底图不透明度，0..1。
- `icon_scale`：图标整体缩放，0.4..3.0。
- `dim`：底图上的压暗层，0..1。

本程序是“自带地图”的独立视图，不叠加在游戏内 M 地图上。游戏内地图的位置和缩放会随缩放级别变化，
外部程序在不读取游戏状态的前提下无法精确对齐；`show_background=false` 只会去掉底图，
点位仍按同一个正方形区域排布。

## 数据

- 点位来源：pubgmap.top 快照（2026-03），经 Gitee `digtip/notes` 的
  `VibeCoding/pubg-secret-room-atlas` 获取；底图瓦片来自 `tile.nooblog.top`。
- 已提取 6 张地图共 320 个点位：

  | 地图 | 合计 | 固定载具 | 密室/安全门 |
  | --- | ---: | ---: | ---: |
  | 艾伦格 | 55 | 40 | 15 |
  | 米拉玛 | 53 | 38 | 15 |
  | 泰戈 | 59 | 44 | 15 |
  | 维寒迪 | 50 | 40 | 10 |
  | 荣都 | 35 | 20 | 15 |
  | 帝斯顿 | 68 | 33 | 35（安全门） |

- 坐标归一化：`u = lng / 360 + 0.5`，`v = lat / 180 + 0.5`（北在上）。
- 原始快照在 `data/raw/`；重建脚本 `tools/build_assets.py`（需要 Python 3 + Pillow，并联网下载底图）：
  `python -I tools/build_assets.py`。只更新点位数据可用
  `python -I tools/build_assets.py --data-only`。
- 数据为第三方整理，可能过期或缺失；未包含 Sanhok、Karakin 等来源中没有的地图。请以游戏内为准。

## 性能与内存

以下为按实现推算的值（2560×1440；改动后未在本机实测）：

- 首次显示：约 200–300ms（JPEG 解码 ~45ms + Lanczos3 缩放 ~120ms + 缓存编码 ~60ms + 绘制/上传 ~20ms）
- 首次切换到某张地图：约 200–300ms（该地图首次解码 + 缩放 + 编码）
- 已缓存地图之间切换：约 20–40ms（解码缩放后的 JPEG 缓存 + 绘制/上传）
- 显示后没有持续渲染；只有每 1 秒一次重申 topmost，空闲 CPU 接近 0
- 内存：
  - 底图：不再常驻 6 张 1440×1440 RGBA（约 50MB），改为缩放到目标尺寸后的 JPEG 缓存，
    6 张合计约 3–5MB
  - 文字：启动时把 6 个信息面板预渲染成 340×236 小图（合计约 2MB），随后释放 fontdue 的
    CJK 字体几何（通常几十 MB）
  - 全屏画布与 DIB：仅在显示时存在；按 `End` 隐藏后立即释放
  - 显示时约 40–50MB，隐藏时约 5–10MB

## 文件结构

```text
build.rs                 # 把 assets/icon.ico 编进 exe
src/main.rs              # 悬浮层、热键、绘制
assets/icon.ico          # 程序图标
assets/maps.json         # 归一化点位
assets/maps/*.jpg        # 6 张 2048px 底图
data/raw/*.json          # 原始点位快照
tools/build_assets.py    # 数据 / 底图生成
tools/make_icon.py       # 生成 assets/icon.ico
config.json              # 运行配置
```

## 注意

- 不注入、不读内存、不抓鼠标；但第三方悬浮层仍可能违反游戏或平台规则，使用风险自负。
  本项目与 PUBG / Krafton 无关。
- 点位和底图版权归原数据 / 地图来源；仅供个人学习使用，请勿商用或再分发游戏素材。
- 目前只在单显示器 2560×1440 下测试。多显示器或不同 DPI 下若位置异常，可查看日志反馈。

## 许可

代码以 [MIT](LICENSE) 许可发布；`assets/maps/`、`assets/maps.json` 与 `data/raw/` 中的点位和底图
数据版权归原来源，不在 MIT 许可范围内，仅供个人学习使用。
