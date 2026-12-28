# Performance

## Windows, 28 December 2026

Ryzen 9 8945H with Radeon 780M graphics (the RTX 4070 stayed unused), Windows 11, 1920x1080, 30 FPS, sound muted, pausing turned off. Each wallpaper ran alone; the numbers were read after seven seconds and cover the process and its children. Private memory is the private working set, the number Task Manager shows. Once a wallpaper has loaded, the app gives pages it no longer needs back to Windows, so this is much lower than the committed memory, which counts them. Graphics memory comes on top.

| Running | Private memory | Committed | CPU, of one core |
| --- | ---: | ---: | ---: |
| Manager, closed to the tray | 0.5 MB | 5 MB | under 1% |
| Picture (1080p, drawn by WebView2) | 12 MB | 151 MB | 1% |
| Ten widgets | 18 MB | 26 MB | not measured |
| In The Early Morning Forest (`1959836574`) | 29 MB | 153 MB | 4% |
| Stray Feline (`3085606089`) | 36 MB | 284 MB | 7% |
| Rainy Day, a web page (`1403160205`) | 44 MB | 363 MB | 38% |
| Lofi Cafe (`2370927443`) | 134 MB | 474 MB | 11% |
| 4K video (`3854914404`) | 146 MB | 501 MB | 5% |

```powershell
.\target\release\frame-tools.exe run-wallpaper 2370927443 --fps 30 --no-pause --no-tray --mute --seconds 25
```

## Earlier measurements

### Windows, a 2.x build

Measured on Windows 11 (Ryzen 9 8945H, Radeon 780M, RTX 4070 idle), 1920×1080 at 30 FPS, on an earlier 2.x build.

<p align="center">
  <img src="assets/benchmark-memory.svg" alt="Memory use of frame-rust and Wallpaper Engine" width="860" />
</p>

<details>
<summary>More numbers, and how to reproduce them</summary>

<p align="center">
  <img src="assets/benchmark-gpu.svg" alt="GPU load and scene load time" width="860" />
</p>

| Scene (Steam Workshop) | Working set | Private commit | Cold load |
| --- | ---: | ---: | ---: |
| In The Early Morning Forest (`1959836574`, 11 particle systems) | 18.3 MB | 145.2 MB | 261 ms |
| Cat with Headphones on Roof (`3477054430`, 4× 3D models) | 31.4 MB | 169.8 MB | 314 ms |
| LoFi/Chill, Cozy Dreams (`2447397404`, 27 effects, clock, music) | 36.7 MB | 242.0 MB | 353 ms |
| Stray Feline (`3085606089`, 9 effects, 21-bone puppet, audio) | 44.9 MB | 226.0 MB | 527 ms |
| *Wallpaper Engine `wallpaper64.exe`, same machine, Stray Feline* | *202.3 MB* | *308.6 MB* | |

| Condition | Measured |
| --- | --- |
| Closed to the tray | 10.7 MB working set, 2.0 MB private for the manager |
| Fullscreen or maximized app | 0% GPU |
| Discrete GPU on a hybrid laptop | 0% |
| Web wallpaper at 30 FPS | 70% less WebView2 and 77% less DWM GPU time than uncapped |

```powershell
cargo build --release -p frame-ui -p frame-tools
.\target\release\frame-tools.exe render-scene "<workshop-dir>\3085606089" --out bench.png --size 1920x1080 --time 1.0
.\target\release\frame-tools.exe run-wallpaper 3085606089 --fps 30 --no-pause --no-tray --seconds 10
```

</details>

### Linux, 3.0.0

Measured with the 3.0.0 `.deb` on Ubuntu 26.04 with GNOME 50 (i7-12650H, Intel UHD graphics, RTX 3050 Ti not used), on one virtual 1920×1080 display at 30 FPS.

| Wallpaper | Memory | Graphics memory | CPU (one core) | GPU: 3D | GPU: video |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1080p video (H.264) | 78 MB | 93 MB | 3% | 4% | 8% |
| 4K video (H.264) | 101 MB | 232 MB | 4% | 11% | 22% |
| Picture (1080p) | 74 MB | 96 MB | under 1% | 0% | 0% |
| GIF (480×270) | 71 MB | 59 MB | 2% | 1% | 0% |
| Small scene (3 layers, 1 particle system) | 41 MB | 64 MB | 2% | 1% | 0% |
| Web page (simple canvas animation) | 158 MB | 153 MB | 6% | 4% | 0% |
| *Manager closed to the tray* | *18 MB* | *0 MB* | *0%* | *0%* | *0%* |
| *Manager window open, empty library* | *223 MB* | *169 MB* | *under 1%* | *0%* | *0%* |

- **Memory** is proportional set size (PSS): private memory plus a fair share of shared libraries, added up over all processes. **Graphics memory** comes on top; integrated graphics take it from normal RAM.
- The manager is a separate process, so add its row to the wallpaper's.
- These numbers can't be compared with the Windows ones: the computer, the wallpapers and the way memory is counted are all different. Steam Workshop scenes have not been measured on Linux.
