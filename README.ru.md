# Менеджер буфера обмена

[English](README.md)

Локальная история буфера обмена для Wayland. Требуется композитор с поддержкой протокола `ext-data-control-v1`.

- История текста, изображений, файлов и папок сохраняется между запусками.
- Записи можно искать, просматривать, закреплять и переставлять вручную.
- Выбранную запись можно скопировать в буфер или автоматически вставить в предыдущее окно.

![Окно истории буфера обмена с предпросмотром текстовой записи](assets/screenshots/clipboard-history.png)

## Установка и запуск

На Arch Linux x86_64 скачайте и установите последний пакет из [GitHub Releases](https://github.com/Shegare/clipboard-manager/releases) с помощью GitHub CLI (`gh`).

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

Если вы пользуетесь `sudo`, замените `doas` на `sudo`.

Для сборки Arch-пакета запустите `makepkg -s` в каталоге проекта. Чтобы опубликовать новую версию, обновите номер версии в `Cargo.toml`, `Cargo.lock` и `PKGBUILD`, затем отправьте соответствующий тег (например, `v0.1.0`). GitHub Actions соберёт и проверит пакет, затем прикрепит его к релизу.

Для сборки нужны Rust и пакет `sqlite`. Запустить из каталога проекта можно командой `cargo run -- show`.

Для установки из исходников выполните следующую команду и убедитесь, что `~/.local/bin` есть в `PATH`.

```sh
cargo install --locked --path . --root "$HOME/.local"
```

`show` открывает окно, `toggle` переключает его видимость, `hide` скрывает окно. `daemon` запускает сбор истории в фоне, а `quit` завершает работу менеджера.

## Клавиши в окне истории

| Клавиши | Действие |
| --- | --- |
| `↑` / `↓`, `Ctrl+K` / `Ctrl+J` | Перемещение по истории |
| `Ctrl+F` | Фокус на поле поиска |
| `Tab` | Переключение фильтра закреплённых записей |
| `Enter` | Копирование записи и вставка в предыдущее окно |
| `Ctrl+C` | Копирование выбранной записи без закрытия окна |
| `Del` | Удаление выбранной записи из истории |
| `Esc` | Скрытие окна |

## Пример настройки для niri

В `~/.config/niri/config.kdl` добавьте автозапуск на верхнем уровне.

```kdl
spawn-at-startup "clipboard-manager" "daemon"
```

Для вызова окна добавьте привязку в существующий блок `binds`.

```kdl
Alt+Shift+V { spawn "clipboard-manager" "toggle"; }
```

Добавьте правило окна на верхнем уровне, после общих `window-rule`. Оно открывает менеджер в плавающем режиме с фокусом, убирает рамки niri и скругляет углы окна.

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

Если общее правило задаёт `open-maximized-to-edges true`, добавьте `open-maximized-to-edges false` в правило менеджера. Параметр доступен с niri 25.11. [Правила окон niri](https://niri-wm.github.io/niri/Configuration:-Window-Rules.html)

## Трей Waybar

Откройте `~/.config/waybar/config.jsonc` или `~/.config/waybar/config`. Добавьте `"tray"` в существующий массив `modules-right` рядом с остальными модулями.

```json
{
  "modules-right": ["tray"]
}
```

Перезапустите Waybar. Чтобы значок появился в текущей сессии, запустите `clipboard-manager daemon`. Левый клик открывает историю, правый — меню с командами показа, скрытия и выхода.

## Настройки и хранение истории

Настройки читаются из `$XDG_CONFIG_HOME/clipboard-manager/config.toml` (по умолчанию `~/.config/clipboard-manager/config.toml`). В [config.example.toml](config.example.toml) можно посмотреть параметры языка, оформления, окна и лимитов истории. Достаточно указать параметры, которые вы хотите изменить. Для русского интерфейса задайте `language = "ru-RU"` в секции `[General]`.

История хранится без шифрования в `$XDG_DATA_HOME/clipboard-manager/` (по умолчанию `~/.local/share/clipboard-manager/`). База SQLite находится в `history.db`, изображения — в каталоге `images/`. Для файлов и папок сохраняются пути к исходным объектам. Закреплённые записи исключены из автоматической очистки.

## Лицензия

Проект распространяется по лицензии GNU General Public License версии 3 или любой более поздней версии. [Текст лицензии](LICENSE)
