# Lumen

A light glass desktop for Windows 11, written in Rust. It replaces the taskbar with a floating dock and a slim top bar, and puts a glass clock on your wallpaper.

![The glass clock standing behind a mountain ridge](docs/clock.jpg)

## Features

- **Dock**: floating glass dock with magnification, running-app dots, CPU, memory and battery rings, and pinned apps. It slides away when a window covers it.
- **Top bar**: network, volume, battery, search and control icons. Each opens its own small panel.
- **Show desktop**: click the thin strip in the top-right corner, and click again to bring your windows back.
- **Glass clock**: finds the skyline in your wallpaper and stands behind it. Without a clear skyline it stays in front.
- **App launcher**: search and open any installed app, from the search icon or `Alt+Space`.
- **Notch** (optional, off by default): time, a week calendar and media controls.
- **Wallpapers**: six original ones, drawn by the `wallgen` tool in this repo.

Lumen uses Windows' own compositor for the live blur and sleeps when nothing changes. On the PC it was developed on, it idles at close to 0% CPU with about 45–85 MB of memory.

## Install

1. Download the zip from [Releases](https://github.com/zubbicodes/Lumen/releases) and extract it to a folder you want to keep, such as `C:\Users\you\Lumen`.
2. Run `lumen.exe`. It isn't code-signed, so Windows may show a SmartScreen warning.

On first launch Lumen:

- sets itself to start with Windows
- changes your wallpaper to Dune
- hides the Windows taskbar while it runs

## Undo

Click the moon at the top left, untick **Start with Windows**, then choose **Quit Lumen**. The taskbar comes back. Your previous wallpaper's path is saved as `original_wallpaper` in `config.txt`.

If the taskbar ever goes missing, run:

```powershell
.\lumen.exe --restore-taskbar
```

## Build

You need [Rust](https://rustup.rs) with the MSVC toolchain.

```powershell
cd lumen
cargo build --release
```

To draw the wallpapers, run this from `wallgen`, then put the `Wallpapers` folder next to `lumen.exe`:

```powershell
cargo run --release -- ..\Wallpapers 2560 1440
```

## Good to know

- Lumen is an early version, tested on one Windows 11 PC with a single display.
- It runs on top of Explorer and does not modify any system files.
- Tray icons are still in the Windows taskbar. The down arrow in the bar shows it for a moment.

## License

[MIT](LICENSE)
