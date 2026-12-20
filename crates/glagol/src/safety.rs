//! Which actions need the user's permission. When in doubt, ask.

/// Word beginnings that mean money, sending, deletion, installation or settings.
const RISKY_STEMS: &[&str] = &[
    "удал",
    "стереть",
    "очист",
    "сброс",
    "отправит",
    "отправк",
    "опубл",
    "оплат",
    "платеж",
    "купит",
    "купл",
    "покуп",
    "заказ",
    "оформит",
    "перевест",
    "подпис",
    "установ",
    "переустан",
    "деинстал",
    "примен",
    "форматироват",
    "замен",
    "перезап",
    "перезагр",
    "заверш",
    "разреш",
    "приня",
    "соглас",
    "подтверд",
    "продолж",
    "голосов",
    "звон",
    "позвон",
    "видеозвон",
    "delet",
    "remov",
    "eras",
    "reset",
    "discard",
    "purchas",
    "checkout",
    "subscri",
    "install",
    "uninstall",
    "publish",
    "submit",
    "transfer",
    "format",
    "overwrit",
    "replac",
    "restart",
    "shutdown",
    "accept",
    "confirm",
    "continu",
];

/// Short words that would match too much as beginnings.
const RISKY_WORDS: &[&str] = &[
    "да", "ок", "ok", "yes", "send", "pay", "buy", "order", "post", "clear", "empty", "apply", "allow", "agree",
    "call", "record",
];

const RISKY_PHRASES: &[&str] = &["не сохран", "don't save"];

/// Everything in these programs changes how the computer works.
const SETTINGS_APPS: &[&str] = &["systemsettings", "control", "regedit", "mmc", "taskmgr", "msiexec"];

/// Enter here runs a command, so the assistant does not press keys in them.
const TERMINALS: &[&str] = &["windowsterminal", "openconsole", "wezterm-gui", "alacritty", "mintty"];

/// Password managers: the assistant does not see them at all.
const HIDDEN_APPS: &[&str] = &[
    "keepass",
    "keepassxc",
    "bitwarden",
    "1password",
    "lastpass",
    "dashlane",
    "enpass",
    "nordpass",
    "roboform",
    "protonpass",
    "proton pass",
    "credentialuibroker",
];

const SECRET_FIELDS: &[&str] = &["парол", "password", "passwd", "passphrase", "cvv", "cvc", "пин-код", "pin code"];

pub fn is_risky_name(name: &str) -> bool {
    let name = normal(name);
    name.is_empty()
        || RISKY_PHRASES.iter().any(|phrase| name.contains(phrase))
        || name
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| RISKY_WORDS.contains(&word) || RISKY_STEMS.iter().any(|stem| word.starts_with(stem)))
}

/// A long row, such as a chat with its last message, is judged by its first
/// words: the rest is content, not what pressing the row does.
pub fn is_risky_row(name: &str) -> bool {
    let name = clean(name, usize::MAX);
    if name.chars().count() <= 40 {
        return is_risky_name(&name);
    }
    is_risky_name(&name.split(' ').take(2).collect::<Vec<_>>().join(" "))
}

pub fn is_settings_app(process: &str) -> bool {
    SETTINGS_APPS.contains(&process.to_lowercase().as_str())
}

pub fn is_terminal(process: &str, window_class: &str) -> bool {
    window_class == "ConsoleWindowClass" || TERMINALS.contains(&process.to_lowercase().as_str())
}

pub fn is_hidden_app(process: &str) -> bool {
    HIDDEN_APPS.contains(&process.to_lowercase().as_str())
}

/// A "show password" button can turn a password field into a plain one.
pub fn is_secret_field(name: &str) -> bool {
    let name = normal(name);
    SECRET_FIELDS.iter().any(|word| name.contains(word))
}

fn normal(text: &str) -> String {
    clean(text, usize::MAX).to_lowercase().replace('ё', "е").replace('’', "'")
}

/// One printable line. Invisible characters could hide what a button says.
pub fn clean(text: &str, limit: usize) -> String {
    let invisible = |c: char| matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    let visible: String =
        text.chars().filter(|c| !invisible(*c)).map(|c| if c.is_control() { ' ' } else { c }).collect();
    let line = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_before_risky_buttons() {
        for name in [
            "Удалить",
            "Отправить сообщение",
            "Купить сейчас",
            "Не сохранять",
            "Don’t save",
            "Install",
            "OK",
            "Да",
            "Платёж",
            "У\u{200b}далить",
            "",
            "Применить",
            "Запись голосового сообщения",
            "Позвонить",
        ] {
            assert!(is_risky_name(name), "{name}");
        }
    }

    #[test]
    fn does_not_ask_about_ordinary_buttons() {
        for name in ["Семь", "Равно", "Умножить на", "Открыть меню", "Отправленные", "Файл", "Формат", "Дата", "Search"]
        {
            assert!(!is_risky_name(name), "{name}");
        }
    }

    #[test]
    fn judges_long_rows_by_their_beginning() {
        assert!(!is_risky_row("Избранное, вчера в 18:05, да, надо купить молоко и отправить письмо"));
        assert!(is_risky_row("Удалить чат у всех участников без возможности восстановления"));
        assert!(is_risky_row("Очистить историю"));
    }

    #[test]
    fn knows_secret_fields_and_hidden_apps() {
        assert!(is_secret_field("Введите Пароль"));
        assert!(!is_secret_field("Почта"));
        assert!(is_hidden_app("KeePassXC"));
        assert!(!is_hidden_app("notepad"));
        assert!(is_settings_app("SystemSettings"));
        assert!(is_terminal("cmd", "ConsoleWindowClass"));
        assert!(is_terminal("WindowsTerminal", ""));
    }

    #[test]
    fn cleans_text_into_one_short_line() {
        assert_eq!(clean(" а\r\n б\u{202e}\tв ", 80), "а б в");
        assert_eq!(clean("привет", 3), "при…");
    }
}
