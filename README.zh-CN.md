# GTA VI 音乐电台

[English](README.md) · **简体中文**

基于 [GTA VI Spotify Radio v0.3.2-rc.4](https://github.com/c4k3ss/GTA-VI-Spotify-Radio/releases/tag/v0.3.2-rc.4)。插件通过 Windows 系统媒体会话读取歌曲信息并控制播放，再把所选客户端的音频送进游戏的车载电台混音器。

[下载 Windows 安装 ZIP](https://github.com/wusheng0103-ui/GTA-VI-Music-Radio/releases/latest)

## 安装

1. 确认使用 Windows 11，以及原版支持的 GTA VI Xbox Series 游戏版本 **1.0.2.1** 和 ASI 加载器。
2. 关闭游戏。如果已装过原版，先备份并移走旧的 `vi_radio.asi` 或 `vi_radio.dll`，然后放入本包的 `vi_radio.asi`。Vodka 内置加载器使用 `Vodka\mods`，larp 使用 `Larp\mods`，单独使用 VISE 时放进它的 `plugins` 目录。如果已有 `vi_radio.toml`，保留它并加上下面的 `player` 设置。
3. 打开选定的 Windows 桌面客户端，播放一首歌。QQ 音乐可在 **设置 → 常规设置 → 通知** 开启 **显示系统媒体传输控件（SMTC）**。网易云音乐需要使用提供 SMTC 的版本，在设置中开启对应选项（如有）。播放后按 Windows 的音量键，确认系统媒体卡片能看到该播放器和当前歌曲。
4. 启动游戏，上车切到 **QQ Music** 或 **NetEase Music** 电台。快捷键只控制车载收音机当前选中的音乐客户端。

## 切换音乐来源

在与插件同目录的 `vi_radio.toml` 中设置一个播放器，再重启游戏。

```toml
player = "qqmusic"
```

| 设置 | 电台名称 |
| --- | --- |
| `player = "qqmusic"`（默认） | QQ Music |
| `player = "netease"` | NetEase Music |
| `player = "both"` | QQ Music 和 NetEase Music 各占一个电台位置 |
| `player = "spotify"` | Spotify（原版来源） |

双电台模式需要轮盘中有两个未用的原版界面位置。两个客户端可以同时打开，实际播放来源随你选中的电台切换，快捷键只发给当前来源。双电台的专辑封面设置作用于 QQ Music。

## 快捷键

| 操作 | 键盘 | Xbox 手柄 | DualSense |
| --- | --- | --- | --- |
| 上一首 | Ctrl+F7 | 十字键左 + X | 十字键左 + □ |
| 下一首 | Ctrl+F8 | 十字键左 + B | 十字键左 + ○ |
| 播放／暂停 | Ctrl+F9 | 十字键左 + Y | 十字键左 + △ |

把 `key_previous`、`key_next`、`key_pause` 或 `pad_previous`、`pad_next`、`pad_pause` 写在 `vi_radio.toml` 中即可改键，例如 `key_pause = "Alt+Space"`、`pad_pause = "DPadLeft+RB"`。键盘支持字母、数字、F1–F24、方向键和常用导航键，可搭配 Ctrl、Alt、Shift。手柄支持十字键、四个面键和两侧肩键，组合键最后一个键负责触发。把单个设置写成 `"off"` 可禁用该项。用 `keyboard_shortcuts = false` 或 `controller_skip = false` 可以关闭对应的一组快捷键。改完重启游戏。

## 显示和播放设置

默认对包含假名的歌名和歌手信息启用日文显示兼容模式。假名转成罗马字，能映射的传统汉字转成简体，并去掉重复的括号别名。可用 `japanese_text = "original"` 恢复客户端上报的原文字形。

可选设置为 `album_art = true`（显示客户端提供的专辑封面）、`pause_on_start = false`（进入游戏前正在播放的音乐可继续在桌面播放），以及 `world_radios = true`（也让场景内调到当前电台的收音机播放）。原版的本地文件响度设置仅在选择 Spotify 时适用。此改版不连接上游的自动更新服务。

## 排查

- 电台无声时，先检查所选客户端是否出现在 Windows 系统媒体卡片里，再查看插件目录的 `vi_radio.log`。看到 `no unique Windows media session` 表示插件没有找到唯一对应的媒体会话。部分网易云版本可能不提供该会话。
- 如果游戏异常退出后播放器仍很小声，在 Windows 音量混合器恢复该播放器的音量。插件也会用 `vi_radio_<播放器>_volume.txt` 中保存的值尝试恢复。
- QQ Music 和 NetEase Music 默认使用各自的 Windows 客户端图标。主电台优先使用可选的 `icon_rgba.bin`，双电台模式下网易云使用自己的内置图标。

## 构建

安装 Rust 1.100.1 MSVC 工具链、Visual Studio C++ Build Tools 和 Windows SDK。进入 `asi` 目录执行 `cargo build --release --locked`。把输出的 `target\release\vi_radio.dll` 复制为 `vi_radio.asi`。运行 `cargo test --release --locked` 可执行单元测试。

修改内置图标后，给对应的 PNG 重新生成 RGBA 数据。例如网易云图标使用 `python tools/make_icon.py assets/netease.png assets/netease.rgba`。

## 原作者与贡献者

- **c4k3ss** 创作了 GTA VI Spotify Radio，提供原版电台与音频接入。本项目基于 [v0.3.2-rc.4](https://github.com/c4k3ss/GTA-VI-Spotify-Radio/releases/tag/v0.3.2-rc.4)。[GitHub 主页](https://github.com/c4k3ss)
- **wusheng0103-ui** 维护本改版，提出 QQ 音乐和网易云音乐适配需求，并进行游戏内测试。[GitHub 主页](https://github.com/wusheng0103-ui)
- **GPT（OpenAI）** 协助代码实现、排查、自动化测试和文档编写。

源码沿用上游的 [MIT 许可证](LICENSE)，保留原始版权声明。客户端图标归各自的权利人所有。
