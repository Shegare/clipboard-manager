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

Установите бинарник командой `cargo install --locked --path . --root "$HOME/.local"`. `cargo run` собирает бинарник в каталоге проекта. Для бинда укажите абсолютный путь к установленному бинарнику, поскольку niri запускает команды со своим `PATH`. Замените `/home/USER` на путь к своему домашнему каталогу. Добавьте правило окна в конфигурацию niri, а сочетание клавиш — в существующий блок `binds`.

```kdl
window-rule {
    match app-id="^clipboard-manager$"
    open-floating true
    open-maximized-to-edges false
    open-focused true
    focus-ring { off; }
    border { off; }
}

binds {
    Alt+Shift+V { spawn "/home/USER/.local/bin/clipboard-manager" "show"; }
}
```

Правило открывает плавающее окно с фокусом по центру рабочей области текущего монитора. Если в конфигурации есть общее правило с `open-maximized-to-edges true`, разместите правило менеджера после него. Строка `open-maximized-to-edges false` отключит разворачивание до краёв для менеджера. Эта настройка доступна с niri 25.11. [Документация правил niri](https://github.com/niri-wm/niri/wiki/Configuration%3A-Window-Rules)

Для проверки запуска из сессии niri выполните `niri msg action spawn -- "$HOME/.local/bin/clipboard-manager" show`. Сообщения командной строки и журнал ошибок выводятся на английском, интерфейс — на русском.

Состояние разработки и сценарии приёмки описаны в [PROGRESS.md](PROGRESS.md).
