# Менеджер буфера обмена

Локальная история буфера обмена для Arch Linux, Wayland и niri. Для сбора текста композитор должен предоставлять `ext-data-control-v1`.

## Запуск

```sh
cargo run -- daemon
cargo run -- show
cargo run -- hide
cargo run -- quit
```

`daemon` запускает фоновый процесс и возвращает управление терминалу. `show` показывает окно, при необходимости запуская менеджер. Вызов без аргументов равнозначен `show`. Если окно уже видно, `show` сохраняет его состояние и текущий фокус. `hide` и Esc скрывают окно, сохраняя историю и фоновый сбор. `quit` завершает процесс.

Enter и повторный клик копируют выбранную запись и скрывают окно. Ctrl+C копирует запись и оставляет окно открытым. Вставить содержимое можно через Ctrl+V в нужном приложении.

## Вызов из niri

Установите бинарник в каталог из `PATH`, например командой `cargo install --path .`. Добавьте правило окна в конфигурацию niri, а сочетание клавиш — в существующий блок `binds`.

```kdl
window-rule {
    match app-id="^clipboard-manager$"
    open-floating true
    open-focused true
    focus-ring { off; }
    border { off; }
}

binds {
    Mod+V { spawn "clipboard-manager" "show"; }
}
```

Правило открывает окно поверх остальных, по центру текущего монитора и с фокусом. [Документация правил niri](https://github.com/niri-wm/niri/wiki/Configuration%3A-Window-Rules)

Состояние разработки и сценарии приёмки описаны в [PROGRESS.md](PROGRESS.md).
