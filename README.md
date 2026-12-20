# GLaGOL

Открытый голосовой помощник для Windows. Сказано — сделано.

Проект в самом начале: пока есть вход через ChatGPT и текстовые просьбы. Что строим, описано в [концепте](docs/concept.md), правила — в [AGENTS.md](AGENTS.md).

## Сборка

Нужны [Rust](https://rustup.rs) и [Bun](https://bun.sh).

```powershell
powershell -ExecutionPolicy Bypass -File scripts/build.ps1
```

Программа появится в `dist`:

```powershell
.\dist\glagol.exe ask открой блокнот
```

При первом запуске откроется браузер для входа в ChatGPT.

## Лицензия

Код GLaGOL — [MIT](LICENSE). Папка `login/third_party/openai-siwc-local` содержит код OpenAI под отдельной некоммерческой лицензией.
