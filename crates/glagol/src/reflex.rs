//! Simple requests that need no model: the program understands them itself, at once
//! and without the network. All the words are in `phrases.toml`.
//!
//! The rule that makes it safe: every word of the request must be understood.
//! One strange word, and the whole request goes to the model.

mod count;
mod phrases;
mod sound;

use chrono::{Datelike, NaiveDateTime, Timelike};
use serde::Deserialize;

pub use phrases::load;
use phrases::{Command, Do, Found, Phrases};
pub use sound::{closest, closest_in_any_case};

/// A page is about 6 notches of the wheel.
const PAGE: i32 = 6;

#[derive(Clone, Debug, PartialEq)]
pub enum Wish {
    /// The name as it is in the Start menu.
    OpenApp(String),
    /// What the user called it: the open windows are known only later.
    CloseApp(String),
    /// What to say and where to go.
    OpenLink(String, String),
    Media(Media),
    /// From 0 to 100.
    Volume(u32),
    /// Up or down by so many percent.
    Louder(i32),
    NowPlaying,
    Timer {
        seconds: u64,
        about: String,
    },
    CancelTimers,
    NewChat,
    /// `screen` is empty for the present monitor, `place` is one of the places of `arrange_window`.
    Arrange {
        window: Target,
        screen: String,
        place: String,
    },
    /// Down is positive.
    Scroll {
        window: Target,
        notches: i32,
    },
    /// The first of these buttons in the windows of this program.
    Press {
        app: String,
        buttons: Vec<String>,
        answer: String,
    },
    Say(String),
}

/// Which window is meant.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// What the user called it: the open windows are known only later.
    Named(String),
    /// "Его": the one that was opened or touched last.
    Last,
    /// The one the user looks at.
    Front,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Media {
    Play,
    Pause,
    Next,
    Previous,
    Mute,
}

/// What the program knows at this moment.
pub struct Situation<'a> {
    /// The name of the assistant: people begin with it.
    pub name: &'a str,
    pub apps: &'a [String],
    pub now: NaiveDateTime,
}

/// Everything the program can do for this request, or nothing: then the model must think.
pub fn understand(text: &str, about: &Situation) -> Option<Vec<Wish>> {
    let words = words(text, about.name);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    if words.is_empty() || words.len() > 24 {
        return None;
    }
    let phrases = phrases::now();
    if phrases.is_call(&words) {
        return Some(vec![Wish::Say(phrases.calls_answer.clone())]);
    }
    if let Some(wishes) = one(&phrases, &words, about) {
        return Some(wishes);
    }
    // "Открой почту и включи музыку": both parts must be clear.
    let parts: Vec<_> = words.split(|word| phrases.joins(word)).filter(|part| !part.is_empty()).collect();
    if !(2..=4).contains(&parts.len()) {
        return None;
    }
    let wishes: Option<Vec<_>> = parts.into_iter().map(|part| one(&phrases, part, about)).collect();
    Some(wishes?.into_iter().flatten().collect())
}

fn one(phrases: &Phrases, words: &[&str], about: &Situation) -> Option<Vec<Wish>> {
    let (command, found) = phrases.find(words, about.apps)?;
    wishes(phrases, &command, found, about)
}

fn wishes(phrases: &Phrases, command: &Command, found: Found, about: &Situation) -> Option<Vec<Wish>> {
    let place = |found: &str| match (found, &command.place) {
        ("", Some(place)) => place.clone(),
        ("", None) => "same".into(),
        (place, _) => place.into(),
    };
    let wish = match command.action {
        Do::Media => Wish::Media(command.key?),
        Do::NowPlaying => Wish::NowPlaying,
        Do::Louder => Wish::Louder(command.percent?),
        Do::Volume => {
            let percent = found.number.or(command.percent.map(f64::from))?;
            Wish::Volume((0.0..=100.0).contains(&percent).then_some(percent as u32)?)
        }
        Do::Timer => Wish::Timer { seconds: found.seconds?, about: found.text },
        Do::CancelTimers => Wish::CancelTimers,
        Do::NewChat => Wish::NewChat,
        Do::Say => {
            let time = format!("{}:{:02}", about.now.hour(), about.now.minute());
            let text = command.text.as_ref()?.replace("{time}", &time).replace("{date}", &date(about.now));
            Wish::Say(text.replace("{name}", about.name))
        }
        Do::Count => Wish::Say(format!("Получается {}", found.sum)),
        Do::Search => {
            let engine = phrases.engine(found.engine.as_ref().or(command.engine.as_ref())?)?;
            let address = reqwest::Url::parse_with_params("https://a/", [("q", &found.text)]).ok()?;
            let query = address.query()?.strip_prefix("q=")?;
            Wish::OpenLink(format!("Ищу {}: {}", engine.name, found.text), format!("{}{query}", engine.address))
        }
        Do::OpenLink => match found.site {
            Some((name, address)) => Wish::OpenLink(format!("Открываю {name}"), address),
            None => Wish::OpenLink(command.answer.clone()?, command.address.clone()?),
        },
        Do::OpenApp => {
            let open = Wish::OpenApp(found.app.or(command.app.clone())?);
            if found.screen.is_empty() {
                open
            } else {
                let there = Wish::Arrange { window: Target::Last, screen: found.screen, place: place(&found.place) };
                return Some(vec![open, there]);
            }
        }
        Do::CloseApp => match found.window? {
            Target::Named(app) => Wish::CloseApp(app),
            // Too easy to close a wrong one.
            _ => return None,
        },
        Do::Arrange => {
            let place = place(&found.place);
            // "Верни обратно окно" is about the window that was moved, not about the one in front.
            let window = match found.window {
                Some(Target::Front) | None if matches!(place.as_str(), "back" | "correct" | "repeat" | "another") => {
                    Target::Last
                }
                window => window.unwrap_or(Target::Front),
            };
            Wish::Arrange { window, screen: found.screen, place }
        }
        Do::Scroll => {
            let page = match found.amount.as_str() {
                "little" => PAGE / 2,
                "much" => PAGE * 4,
                _ => PAGE,
            };
            // "Ещё ниже" goes on where it was.
            let window = found.window.filter(|window| *window != Target::Front).unwrap_or(Target::Last);
            Wish::Scroll { window, notches: if found.direction == "up" { -page } else { page } }
        }
        Do::Press => Wish::Press {
            app: command.app.clone()?,
            buttons: command.buttons.split(',').map(|name| name.trim().to_lowercase()).collect(),
            answer: command.answer.clone().unwrap_or_else(|| "Готово".into()),
        },
    };
    Some(vec![wish])
}

/// Lowercase words, numbers and signs, without the name of the assistant at the beginning.
fn words(text: &str, name: &str) -> Vec<String> {
    let text = text.to_lowercase().replace('ё', "е");
    let mut words: Vec<String> = Vec::new();
    for piece in text.split_whitespace() {
        let piece = piece.trim_matches(|c: char| "«»\"'“”()!?…;".contains(c)).trim_end_matches(['.', ':']);
        let comma = piece.ends_with(',');
        let piece = piece.trim_end_matches(',');
        // "пожалуйста-ка", but "wi-fi" and "-5" stay.
        let piece = piece.strip_suffix("-ка").unwrap_or(piece);
        if !piece.is_empty() {
            words.push(piece.into());
        }
        if comma {
            words.push(",".into());
        }
    }
    let name = name.to_lowercase().replace('ё', "е");
    if words.len() > 1 && words[0] == name {
        words.remove(0);
        if words[0] == "," {
            words.remove(0);
        }
    }
    words
}

fn date(now: NaiveDateTime) -> String {
    let days = ["понедельник", "вторник", "среда", "четверг", "пятница", "суббота", "воскресенье"];
    let months = [
        "января",
        "февраля",
        "марта",
        "апреля",
        "мая",
        "июня",
        "июля",
        "августа",
        "сентября",
        "октября",
        "ноября",
        "декабря",
    ];
    let day = days[now.weekday().num_days_from_monday() as usize];
    format!("{day}, {} {}", now.day(), months[now.month0() as usize])
}

/// "5 минут", "1 час 30 минут".
pub fn duration(seconds: u64) -> String {
    let form = |number: u64, [one, few, many]: [&str; 3]| {
        let word = match (number % 10, number % 100) {
            (_, 11..=14) => many,
            (1, _) => one,
            (2..=4, _) => few,
            _ => many,
        };
        (number > 0).then(|| format!("{number} {word}"))
    };
    let parts = [
        form(seconds / 3600, ["час", "часа", "часов"]),
        form(seconds / 60 % 60, ["минуту", "минуты", "минут"]),
        form(seconds % 60, ["секунду", "секунды", "секунд"]),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(text: &str) -> Option<Vec<Wish>> {
        let apps = [
            "Firefox",
            "Приватный просмотр Firefox",
            "Telegram",
            "Discord",
            "Steam",
            "Spotify",
            "Google Chrome",
            "Калькулятор",
            "Блокнот",
            "Notepad++",
            "Visual Studio Code",
            "OBS Studio",
            "Настройки",
            "Excel",
            "Word",
            "Uninstall Telegram",
            "Проводник",
            "Paint",
            "Диспетчер задач",
            "Counter-Strike 2",
        ];
        let apps = apps.map(String::from);
        let now = chrono::NaiveDate::from_ymd_opt(2026, 12, 22).unwrap().and_hms_opt(9, 5, 0).unwrap();
        understand(text, &Situation { name: "Говорун", apps: &apps, now })
    }

    fn said(text: &str) -> Option<String> {
        match ask(text)?.as_slice() {
            [Wish::Say(answer)] => Some(answer.clone()),
            _ => None,
        }
    }

    #[test]
    fn opens_programs_however_they_are_called() {
        for (text, app) in [
            ("открой фаерфокс", "Firefox"),
            ("Открой Файрфокс.", "Firefox"),
            ("Говорун, запусти, пожалуйста, телеграм", "Telegram"),
            ("открой телегу", "Telegram"),
            ("вруби дискорд", "Discord"),
            ("запусти стим", "Steam"),
            ("открой спотифай", "Spotify"),
            ("открой хром", "Google Chrome"),
            ("отрой калькулятор", "Калькулятор"),
            ("открой программу блокнот", "Блокнот"),
            ("открой эксель", "Excel"),
            ("открой ворд", "Word"),
            ("открой вс код", "Visual Studio Code"),
            ("можешь открыть обс", "OBS Studio"),
            ("открой диспетчер задач", "Диспетчер задач"),
            ("запусти кс", "Counter-Strike 2"),
        ] {
            assert_eq!(ask(text), Some(vec![Wish::OpenApp(app.into())]), "{text}");
        }
    }

    #[test]
    fn leaves_the_rest_to_the_model() {
        for text in [
            "открой телеграм и напиши маме, что я задержусь",
            "открой последнее письмо от Ивана",
            "открой файл с отчётом",
            "какая столица Франции",
            "открой firefox и найди там билеты в Казань",
            "расскажи про фаерфокс",
            "закрой все вкладки кроме первой",
            "выключи компьютер",
            "удали телеграм",
            "напиши письмо",
            "найди мой паспорт",
            "сколько людей живёт в Москве",
            "не открывай телеграм",
            "открой",
            "",
            "включи что-нибудь весёлое",
            "запусти setup.exe",
            "почему стим не запускается",
        ] {
            assert_eq!(ask(text), None, "{text}");
        }
    }

    #[test]
    fn does_several_things() {
        let wishes = ask("открой стим, включи музыку и сделай потише").unwrap();
        assert_eq!(wishes, [Wish::OpenApp("Steam".into()), Wish::Media(Media::Play), Wish::Louder(-10)]);
    }

    #[test]
    fn counts_and_knows_the_time() {
        for (text, answer) in [
            ("посчитай 12 на 7", "Получается 84"),
            ("сколько будет 2 + 2 * 2?", "Получается 6"),
            ("сколько будет двадцать пять умножить на четыре", "Получается 100"),
            ("15% от 300", "Получается 45"),
            ("сколько будет 10 разделить на 4", "Получается 2,5"),
            ("который час?", "Сейчас 9:05"),
            ("какое сегодня число", "Сегодня вторник, 22 декабря"),
        ] {
            assert_eq!(said(text).as_deref(), Some(answer), "{text}");
        }
        assert_eq!(said("сколько будет 5 разделить на 0"), None);
        assert_eq!(said("2026"), None);
    }

    #[test]
    fn searches_and_opens_sites() {
        let link = |text: &str| match ask(text).unwrap_or_default().as_slice() {
            [Wish::OpenLink(_, link)] => link.clone(),
            other => format!("{other:?}"),
        };
        assert_eq!(link("открой ютуб"), "https://www.youtube.com/");
        assert_eq!(link("открой habr.com"), "https://habr.com/");
        assert_eq!(link("загугли a&b"), "https://www.google.com/search?q=a%26b");
        assert!(link("найди на ютубе кошек и собак").starts_with("https://www.youtube.com/results?search_query=%D0"));
        assert!(link("поищи рецепт борща в яндексе").starts_with("https://yandex.ru/search/?text=%D1"));
        assert_eq!(ask("найди на ютубе кошек и включи первое видео"), None);
    }

    #[test]
    fn sets_volume_and_timers() {
        assert_eq!(ask("громкость 30"), Some(vec![Wish::Volume(30)]));
        assert_eq!(ask("сделай звук на пятьдесят процентов"), Some(vec![Wish::Volume(50)]));
        assert_eq!(ask("громкость 300"), None);
        let timer = |seconds, about: &str| Some(vec![Wish::Timer { seconds, about: about.into() }]);
        assert_eq!(ask("поставь таймер на 5 минут"), timer(300, ""));
        assert_eq!(ask("таймер на полчаса"), timer(1800, ""));
        assert_eq!(ask("напомни через десять минут выключить духовку"), timer(600, "выключить духовку"));
        assert_eq!(ask("напомни через час"), timer(3600, ""));
        assert_eq!(ask("напомни завтра позвонить"), None);
        assert_eq!(duration(5400), "1 час 30 минут");
        assert_eq!(duration(61), "1 минуту 1 секунду");
    }

    #[test]
    fn moves_windows() {
        let arrange = |window, screen, place| {
            Some(vec![Wish::Arrange { window, screen: String::from(screen), place: String::from(place) }])
        };
        let named = |name: &str| Target::Named(name.into());
        for text in [
            "Вынеси дискорд на основной монитор.",
            "перенеси на главный экран дискорд",
            "Братан, перекинь дискорд на основной",
        ] {
            assert_eq!(ask(text), arrange(named("дискорд"), "main", "same"), "{text}");
        }
        assert_eq!(ask("перенеси это окно на второй монитор"), arrange(Target::Front, "other", "same"));
        assert_eq!(ask("поставь телеграм слева"), arrange(named("телеграм"), "", "left"));
        assert_eq!(ask("перенеси хром на левый монитор во весь экран"), arrange(named("хром"), "left", "full"));
        assert_eq!(ask("разверни стим"), arrange(named("стим"), "", "full"));
        assert_eq!(ask("открой его поверх других окон."), arrange(Target::Last, "", "front"));
        assert_eq!(ask("выведи дискорд на передний план"), arrange(named("дискорд"), "", "front"));
        for text in ["перекинь Discord с одного на другой монитор.", "перекинь обратно Discord на другой монитор"]
        {
            assert_eq!(ask(text), arrange(named("discord"), "other", "same"), "{text}");
        }
        for text in ["перенеси обратно окно.", "верни его обратно", "верни как было", "перенеси его назад"]
        {
            assert_eq!(ask(text), arrange(Target::Last, "", "back"), "{text}");
        }
        assert_eq!(ask("а теперь Spotify туда же"), arrange(named("spotify"), "", "there"));
        for (phrase, place) in [
            ("обратно", "back"),
            ("отмени", "back"),
            ("нет, на другой", "correct"),
            ("ещё раз", "repeat"),
            ("и другое тоже", "another"),
        ] {
            assert_eq!(ask(phrase), arrange(Target::Last, "", place), "{phrase}");
        }
        assert_eq!(ask("верни музыку"), Some(vec![Wish::Media(Media::Play)]));
        assert_eq!(ask("сверни его"), arrange(Target::Last, "", "minimize"));

        let there = |screen| Wish::Arrange { window: Target::Last, screen: String::from(screen), place: "same".into() };
        for text in ["Открой Дискорд и вынеси его на основной монитор", "открой дискорд на основном мониторе"]
        {
            assert_eq!(ask(text), Some(vec![Wish::OpenApp("Discord".into()), there("main")]), "{text}");
        }
        for text in [
            "перенеси дискорд и стим на основной монитор",
            "перенеси дискорд",
            "поставь на второй",
            "разверни на весь экран",
            "перенеси встречу с Ваней на другой день",
            "поставь песню на другой колонке",
            "разверни мысль",
        ] {
            let wishes = ask(text);
            // A strange name is not a window, and then the request goes to the model.
            let is_strange = matches!(wishes.as_deref(), Some([Wish::Arrange { window: Target::Named(_), .. }]));
            assert!(wishes.is_none() || is_strange, "{text}: {wishes:?}");
        }
    }

    #[test]
    fn scrolls_and_leaves_calls() {
        let scroll = |window, notches| Some(vec![Wish::Scroll { window, notches }]);
        let named = |name: &str| Target::Named(name.into());
        assert_eq!(ask("ты можешь вниз пролистать Спотифа?"), scroll(named("спотифа"), 6));
        assert_eq!(ask("Пролистай немного вверх в спотифае"), scroll(named("спотифае"), -3));
        for text in ["ещё ниже", "пролистай ниже", "листай страницу вниз"] {
            assert_eq!(ask(text), scroll(Target::Last, 6), "{text}");
        }
        for text in ["пролистай до 80 трека", "ещё ниже, до восьмидесятого трека", "что ниже по улице", "дальше"]
        {
            let wishes = ask(text);
            assert!(!matches!(wishes.as_deref(), Some([Wish::Scroll { .. }])), "{text}: {wishes:?}");
        }
        for text in ["ты можешь выйти из войса?", "выйди из голосового канала", "положи трубку"]
        {
            let wishes = ask(text);
            assert!(
                matches!(wishes.as_deref(), Some([Wish::Press { app, .. }]) if app == "discord"),
                "{text}: {wishes:?}"
            );
        }
        assert_eq!(ask("зайди обратно в войс"), None);
        assert_eq!(said("Братик.").as_deref(), Some("Что сделать?"));
        assert!(said("ты кто").is_some_and(|answer| answer.contains("Говорун")));
    }

    #[test]
    fn finds_names_in_any_case() {
        let open = ["Spotify", "Discord", "steam", "Telegram"];
        for (said, name) in
            [("спотифае", "Spotify"), ("дискорда", "Discord"), ("стиме", "steam"), ("телеграме", "Telegram")]
        {
            assert_eq!(closest_in_any_case(open.into_iter(), said), Some(name), "{said}");
        }
        assert_eq!(closest_in_any_case(open.into_iter(), "мысль"), None);
    }

    #[test]
    fn closes_only_what_is_named() {
        assert_eq!(ask("закрой блокнот"), Some(vec![Wish::CloseApp("блокнот".into())]));
        assert_eq!(ask("закрой всё"), None);
    }
}
