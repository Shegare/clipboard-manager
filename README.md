# Clipboard Manager

[Русский](README.ru.md)

Local clipboard history for Wayland. Requires a compositor that supports the `ext-data-control-v1` protocol.

- Text, image, file, and folder history persists across restarts.
- You can search, preview, pin, and manually reorder entries.
- You can copy a selected entry to the clipboard or paste it automatically into the previous window.

![Clipboard history window with a text entry preview](assets/screenshots/clipboard-history.png)

## Installation and usage

On Arch Linux x86_64, use the GitHub CLI (`gh`) to download and install the latest package from [GitHub Releases](https://github.com/Shegare/clipboard-manager/releases).

**Bash**

```bash
gh release download --repo Shegare/clipboard-manager \
  --pattern '*-x86_64.pkg.tar.zst' --output clipboard-manager.pkg.tar.zst &&
  doas pacman -U ./clipboard-manager.pkg.tar.zst
```

**Nushell**

```nu
do {
  do --capture-errors {
    ^gh release download --repo Shegare/clipboard-manager --pattern '*-x86_64.pkg.tar.zst' --output clipboard-manager.pkg.tar.zst
  }
  ^doas pacman -U ./clipboard-manager.pkg.tar.zst
}
```

If you use `sudo`, replace `doas` with `sudo`.

To build the Arch package from a checkout, run `makepkg -s` in the project directory. To publish a new version, update the version in `Cargo.toml`, `Cargo.lock`, and `PKGBUILD`, then push the matching tag (for example, `v0.1.0`). GitHub Actions builds and tests the package before attaching it to the release.

Building requires Rust and the `sqlite` package. To run from the project directory, use `cargo run -- show`.

To install from source, run the following command and make sure `~/.local/bin` is in your `PATH`.

```sh
cargo install --locked --path . --root "$HOME/.local"
```

`show` opens the window, `toggle` toggles its visibility, and `hide` hides it. `daemon` starts recording clipboard history in the background, and `quit` stops the clipboard manager.

## History window shortcuts

| Keys | Action |
| --- | --- |
| `↑` / `↓`, `Ctrl+K` / `Ctrl+J` | Navigate the history |
| `Ctrl+F` | Focus the search field |
| `Tab` | Toggle the pinned entries filter |
| `Enter` | Copy the selected entry and paste it into the previous window |
| `Ctrl+C` | Copy the selected entry while keeping the window open |
| `Del` | Delete the selected entry from the history |
| `Esc` | Hide the window |

## Example setup with niri

Add the startup command at the top level of `~/.config/niri/config.kdl`.

```kdl
spawn-at-startup "clipboard-manager" "daemon"
```

Add this shortcut to your existing `binds` block to open the history window.

```kdl
Alt+Shift+V { spawn "clipboard-manager" "toggle"; }
```

Add this rule at the top level after your general `window-rule` blocks. It opens the clipboard manager as a focused floating window, removes niri's focus ring and border, and rounds the window corners.

```kdl
window-rule {
    match app-id="^clipboard-manager$"
    open-floating true
    open-focused true
    focus-ring { off; }
    border { off; }
    geometry-corner-radius 14
    clip-to-geometry true
}
```

If a general rule sets `open-maximized-to-edges true`, add `open-maximized-to-edges false` to the clipboard manager's rule. This option is available starting with niri 25.11. [niri window rules](https://niri-wm.github.io/niri/Configuration:-Window-Rules.html)

## Waybar tray

Open `~/.config/waybar/config.jsonc` or `~/.config/waybar/config`. Add `"tray"` alongside the other modules in the existing `modules-right` array.

```json
{
  "modules-right": ["tray"]
}
```

Restart Waybar. To show the tray icon in the current session, run `clipboard-manager daemon`. Left-click the icon to open the history window or right-click it for a menu with commands to show or hide the window or quit the clipboard manager.

## Configuration and history storage

The clipboard manager reads settings from `$XDG_CONFIG_HOME/clipboard-manager/config.toml` (defaults to `~/.config/clipboard-manager/config.toml`). Specify only the settings you want to change. To use the Russian interface, set `language = "ru-RU"` in the `[General]` section. See the example for language, appearance, window, and history limit settings. [Example configuration](config.example.toml)

History is stored unencrypted in `$XDG_DATA_HOME/clipboard-manager/` (defaults to `~/.local/share/clipboard-manager/`). The SQLite database is stored in `history.db` and images are stored in the `images/` directory. File and folder entries store the paths to the original items. Automatic cleanup skips pinned entries.

## License

This project is licensed under the GNU General Public License, version 3 or any later version. [License text](LICENSE)
