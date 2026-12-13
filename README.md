# GTA VI Music Radio

**English** · [简体中文](README.zh-CN.md)

Play QQ Music, NetEase Cloud Music, or Spotify through GTA VI's car radio. The mod uses the desktop player's Windows media session for track information and playback controls, then feeds that player's audio into the game's radio mixer.

[Download the Windows ZIP](https://github.com/wusheng0103-ui/GTA-VI-Music-Radio/releases/latest)

## Features

- Use a single player or add separate **QQ Music** and **NetEase Music** stations. The tuned station determines the audio and playback controls.
- See the current title and artist on the radio wheel. QQ Music and NetEase Music have their own station icons.
- Use configurable keyboard shortcuts, Xbox controller combinations, or DualSense combinations to skip tracks and play or pause.
- Show Japanese kana as romaji for the in-game font. The original spelling is available through a setting.

## Install

1. Use Windows 11, the GTA VI Xbox Series build **1.0.2.1**, and a compatible ASI loader.
2. Close the game. Extract `vi_radio.asi` and `vi_radio.toml` from the Release ZIP into your loader's mod directory. Vodka uses `Vodka\mods`, larp uses `Larp\mods`, and a standalone VISE setup uses its `plugins` directory.
3. When upgrading, back up your old ASI or DLL and keep your existing `vi_radio.toml`. Leave only one copy of the plugin in the loader's search paths.
4. Open the selected Windows desktop music app and play a track. Enable its **System Media Transport Controls (SMTC)** setting if Windows does not show it in the media controls. In QQ Music, look under **Settings → General → Notifications**. In NetEase Music, look under **Settings → General → System**.
5. Start the game, get into a vehicle, and tune to the station on the radio wheel.

## Configuration

Edit `vi_radio.toml` next to the plugin and restart the game.

| `player` value | Stations |
| --- | --- |
| `"qqmusic"` (default) | QQ Music |
| `"netease"` | NetEase Music |
| `"both"` | QQ Music and NetEase Music |
| `"spotify"` | Spotify |

Dual mode uses two available stock radio-wheel entries. Both desktop apps may stay open, and only the currently tuned app supplies the car radio. In dual mode, the optional album-cover display applies to QQ Music.

### Default controls

| Action | Keyboard | Xbox | DualSense |
| --- | --- | --- | --- |
| Previous track | Ctrl+F7 | D-pad left + X | D-pad left + Square |
| Next track | Ctrl+F8 | D-pad left + B | D-pad left + Circle |
| Play or pause | Ctrl+F9 | D-pad left + Y | D-pad left + Triangle |

Set `key_previous`, `key_next`, `key_pause` or `pad_previous`, `pad_next`, `pad_pause` to change the controls. Examples are `key_pause = "Alt+Space"` and `pad_pause = "DPadLeft+RB"`. Use `"off"` to disable a binding. `keyboard_shortcuts = false` and `controller_skip = false` disable each input group.

Other settings include `album_art = true` for album covers, `pause_on_start = false` to let existing desktop playback continue until you tune in, `world_radios = true` to allow nearby radios tuned to the station to play it, and `japanese_text = "original"` to keep the app's original text. An optional `icon_rgba.bin` overrides the primary station icon.

## Troubleshooting

- If the station is silent, check that the player and track appear in the Windows media controls. `no unique Windows media session` in `vi_radio.log` means the mod could not find a single session for that player.
- If the desktop player's volume stays low after a crash, restore it in the Windows Volume Mixer. The mod also saves the previous level in `vi_radio_<player>_volume.txt`.
- For a game-specific report, include the compatibility layer version, the selected radio mode, and the relevant portion of `vi_radio.log`.

## Build

Use the pinned Rust 1.100.1 MSVC toolchain, Visual Studio C++ Build Tools, and the Windows SDK. From `asi`, run `cargo build --release --locked` and copy `target/release/vi_radio.dll` as `vi_radio.asi`. Run `cargo test --release --locked` for the test suite.

## Credits and contributors

- **c4k3ss** created **GTA VI Spotify Radio** and its original radio and audio integration. This project is based on [v0.3.2-rc.4](https://github.com/c4k3ss/GTA-VI-Spotify-Radio/releases/tag/v0.3.2-rc.4). [GitHub profile](https://github.com/c4k3ss)
- **wusheng0103-ui** maintains this adaptation, directs the QQ Music and NetEase support, and tests it in game. [GitHub profile](https://github.com/wusheng0103-ui)
- **GPT (OpenAI)** assisted with implementation, troubleshooting, automated testing, and documentation.

The source is distributed under the [MIT license](LICENSE), with the original copyright notice retained. The application logos belong to their respective owners.
