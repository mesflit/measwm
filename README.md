# measwm

A Wayland compositor for Mesale OS, written from scratch in Rust on
[Smithay](https://github.com/Smithay/smithay). Windows sit side by side on a
strip that scrolls; the bar and the app menu are part of the compositor, so
there is nothing else to install, configure or keep running.

![measwm running foot and a test client](docs/live-horizon.png)

## Two looks, one engine

**horizon** (default): a cobalt sky with stars, glass panels and one floating
bar. The active workspace is a pill, the others dots. The menu, *Zenith*,
rises out of the bar: a search field, filters, and apps with their own icons.

| desktop | menu | search |
|---|---|---|
| ![](docs/horizon-desktop.png) | ![](docs/horizon-menu.png) | ![](docs/horizon-search.png) |

**tiles**: flat, square and bold. The bar becomes a strip of numbered
workspaces and the menu is a full-screen start screen of live tiles (clock,
system, search) and apps.

| desktop | menu | search |
|---|---|---|
| ![](docs/tiles-desktop.png) | ![](docs/tiles-menu.png) | ![](docs/tiles-search.png) |

`Super+Shift+T` switches between them while running, or set `theme` in the
configuration.

## The menu

Open it with `Super` (tap and release), `Super+Space` or the star button.
Type to search applications and open windows at once.

- `=` starts the calculator: `= 2^10/4`, `= sqrt(2)*pi`; Enter copies the result.
- `>` runs a command; `Shift+Enter` runs whatever you typed.
- `Tab` cycles the filters (all, apps, windows, run, calc).
- Apps you open often rank higher; the counts stay in `$XDG_STATE_HOME/measwm`.
- Lock, Log out, Sleep, Restart and Shut down are found by name.

## Keys

| keys | action |
|---|---|
| `Super+Return` | terminal (the first of `terminal` that is installed) |
| `Super`, `Super+Space`, `Super+D` | menu |
| `Super+Q` | close window |
| `Super+←/→`, `Super+H/L` | focus column |
| `Super+↑/↓`, `Super+K/J` | focus window in column |
| `Super+Shift+arrows` | move column / window |
| `Super+[`, `Super+]` | take into column / put out of column |
| `Super+R` | cycle column width |
| `Super+M`, `Super+C` | maximize column, center column |
| `Super+F`, `Super+V` | fullscreen, floating |
| `Super+1…9`, `Super+Shift+1…9` | go to / move to workspace |
| `Super+Tab` | next monitor |
| `Super+Shift+R`, `Super+Shift+T` | reload configuration, switch theme |
| `Super+Shift+E` | quit |
| `Super+Escape` | lock (swaylock, hyprlock or gtklock) |
| volume, brightness, keyboard light keys | change the level, shown above the bar; held down, they repeat; with `Shift`, 1 % steps |
| mute, mic mute, play, next, previous | through `wpctl` (or `pactl`) and `playerctl` |
| `Print`, `Shift+Print` | screenshot to the clipboard, of everything or an area |

Super + drag moves floating windows. Scrolling over the bar changes workspace.

Volume and brightness need no setup: the backlight is changed through sysfs
or, without write access, through logind, as the active session may. Binds
can use the actions `volume-up 5`, `volume-down 5`, `volume-mute`,
`mic-mute`, `brightness-up 5`, `brightness-down 5`, `keyboard-light-up`,
`keyboard-light-down`, `play-pause`, `next-track`, `previous-track`,
`stop-media`, `lock`, `suspend`, `reboot` and `power-off`.

In a session, measwm also passes its environment (`WAYLAND_DISPLAY`,
`DISPLAY`, ...) to D-Bus and systemd, so portals and Steam find it, starts a
polkit agent and, when installed, mako for notifications in the theme's
colours, and the tray helper (below). `measwm-portals.conf` sends screen sharing and screenshots to
xdg-desktop-portal-wlr and the rest to the GTK portal.

## Tray

Apps' status icons (StatusNotifierItem: Steam, Discord, Telegram, nm-applet
with `--indicator`, ...) sit in the bar before the clock. Left click opens the
app, middle click its second action, right click its menu, drawn by measwm.
The D-Bus side is `measwm-tray`, a small Python helper (python3-gi) that
measwm starts from `/usr/lib/measwm/measwm-tray` (or `$MEASWM_TRAY`) and
talks to in JSON lines; without it there is no tray and nothing else changes.

## Configuration

`$XDG_CONFIG_HOME/measwm/config.kdl` (or `$MEASWM_CONFIG`). Without one, the
built-in default applies; `measwm --default-config` prints it as a starting
point. The file is reloaded as soon as it is saved; a mistake shows in the bar
with its line number and the previous configuration stays in use.
`measwm --check-config` checks it without starting.

```kdl
theme "tiles"
accent "#3b2cff"
terminal "foot" "alacritty" "kitty"

layout {
    gaps 12
    column-widths 0.333 0.5 0.667 1.0
    default-column-width 0.5
}

output "eDP-1" {
    scale 1.5
    mode "2880x1800@120"
}

input {
    keyboard { layout "tr"; }
    touchpad { tap #true; natural-scroll #true; }
}

binds {
    Super+B { spawn "firefox"; }
}

// Applied on top; skipped while the file does not exist.
include "~/.config/mesale/measwm.kdl"
```

`include` lets a settings app keep its own file: changes to it reload like
the main file, and output scale, mode and on/off apply at once. measwm lists
its displays, their modes and scales in `$XDG_RUNTIME_DIR/measwm/outputs.json`
for such apps. On Mesale OS this is how Mesale Center sets everything.

## Performance

- **No work when nothing changes.** Frames are drawn only when a client
  commits, the pointer moves or the layout animates. An idle desktop wakes up
  for the clock and the status line every few seconds and does nothing else.
- **The UI is drawn on the CPU once, not every frame.** The bar, the menu and
  the sky are rasterized only when their content changes (the bar in about
  0.3 ms, the menu in 2–3 ms) and handed to the GPU as textures; damage
  tracking then skips them.
- **Direct scanout.** A fullscreen window is shown alone, so its buffers go to
  the display without a copy. The cursor uses the hardware cursor plane, and
  clients get dmabuf feedback about which buffers allow scanout.
- **No stalls on slow clients.** A buffer is used only once the GPU has
  finished it (implicit fences, or explicit sync where the kernel supports
  it).
- **Release builds** use fat LTO, one codegen unit and `panic = "abort"`.
  For the CPU you build on, add `RUSTFLAGS="-C target-cpu=native"`; for a
  distribution, `-C target-cpu=x86-64-v3` is a good floor.

## GPUs

AMD, Intel and NVIDIA through DRM/KMS and GBM:

- Hybrid laptops render on the primary GPU and copy only to the outputs of
  the other one.
- On NVIDIA (proprietary driver, `nvidia-drm.modeset=1`), overlay planes are
  left unused, and explicit sync (`linux-drm-syncobj`) is offered when the
  kernel supports it.
- `MEASWM_DRM_DEVICE=/dev/dri/renderD129` picks another primary GPU.

## Protocols

xdg-shell, xdg-decoration (no title bars), wlr-layer-shell, viewporter,
fractional-scale, presentation-time, linux-dmabuf v4, linux-drm-syncobj,
data-device, primary-selection, wlr-data-control, relative-pointer,
pointer-constraints, cursor-shape, xdg-activation, xdg-output,
ext-session-lock (swaylock, hyprlock, gtklock), ext-idle-notify (swayidle),
idle-inhibit, wlr-screencopy (grim, wf-recorder, screen sharing portals). X11 apps work
through [xwayland-satellite](https://github.com/Supreeeme/xwayland-satellite)
when it is installed.

## Building and running

```sh
cargo build --release
# or, with Nix
nix build            # measwm itself
nix build .#tree     # the files of the Debian package Mesale OS ships
```

Build dependencies: libudev, libinput, libseat, libgbm, libEGL, libxkbcommon,
libdrm, and fontconfig's `fc-match` at run time to find fonts (Inter, or Noto
Sans and DejaVu Sans; JetBrains Mono for commands). App icons come from the
icon theme (`icon-theme`, else GTK's, then hicolor), PNG or SVG.

- From a text console, `measwm` takes over the displays (needs seatd or
  logind).
- Inside another desktop, it opens as a window, which is handy for trying it.
- Display managers can start it with `resources/measwm.desktop`, installed to
  `/usr/share/wayland-sessions/`.

`MEASWM_LOG=measwm=debug` turns on more logging.
`measwm --snapshot DIR` draws the pictures above.

## Limits

- The desktop behind the menu is blurred from one copy taken when it opens;
  the bar's glass is translucent over the sky, not blurred.
- Text has no complex shaping: Latin, Greek and Cyrillic are fine, but
  scripts such as Arabic are not.
- Window corners are square; only measwm's own UI is rounded.
- No lock screen of its own: Super+Escape runs swaylock. A locker that
  crashes leaves the session locked, and a new one may take over.
- No wallpaper of its own: the sky, or a client on the background layer
  such as swaybg.
- Screen copies are into shared memory only (no dmabuf copies), and there is
  no wlr-output-management: displays are set in the configuration.

A crash writes its reason to `~/.local/state/measwm/crash.log`.

## License

GPL-3.0-or-later.
