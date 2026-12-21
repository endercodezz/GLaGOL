//! Simple requests that need no model: the program understands them itself, at once
//! and without the network.
//!
//! The rule that makes it safe: every word of the request must be understood.
//! One strange word, and the whole request goes to the model.

mod count;
mod sound;

use chrono::{Datelike, NaiveDateTime, Timelike};

pub use sound::closest;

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
    Say(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// Words that change nothing.
const FILLERS: &str = " пожалуйста плиз пж ну эй слушай давай ка а мне мой мою моё мое мои мы сейчас быстро быстренько \
    можешь можете можно хочу нужно надо просто снова опять еще ещё же там тут эту этот это ";
/// Words before a name.
const KINDS: &str = " программу приложение программа игру игра сайт браузер страницу страничку окно ";

const OPEN: &str = " открой откройте открыть открывай запусти запустите запустить запускай включи включить вруби врубай \
    зайди перейди загрузи стартуй покажи ";
const CLOSE: &str = " закрой закройте закрыть закрывай выключи выруби вырубай убей заверши ";
const COUNT: &str = " сколько будет посчитай посчитать вычисли равно ";

/// Everything the program can do for this request, or nothing: then the model must think.
pub fn understand(text: &str, about: &Situation) -> Option<Vec<Wish>> {
    let words = words(text, about.name);
    if words.is_empty() || words.len() > 24 {
        return None;
    }
    if let Some(wish) = one(&words, about) {
        return Some(vec![wish]);
    }
    // "Открой почту и включи музыку": both parts must be clear.
    let parts: Vec<_> = words.split(|word| ["и", "потом", "затем", ","].contains(&word.as_str())).collect();
    let parts = parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>();
    if !(2..=4).contains(&parts.len()) {
        return None;
    }
    parts.into_iter().map(|part| one(part, about)).collect()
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

fn has(list: &str, word: &str) -> bool {
    list.split(' ').any(|known| known == word)
}

fn one(words: &[String], about: &Situation) -> Option<Wish> {
    let all: Vec<&str> = words.iter().map(String::as_str).collect();
    // The words of a search or a reminder stay as they are.
    if let Some(wish) = search(&all).or_else(|| timer(&all)) {
        return Some(wish);
    }
    let words: Vec<&str> = all.iter().copied().filter(|word| *word != "," && !has(FILLERS, word)).collect();
    if words.is_empty() {
        return None;
    }
    let line = words.join(" ");
    phrase(&line, about)
        .or_else(|| volume(&words))
        .or_else(|| count(&words))
        .or_else(|| open(&words, about))
        .or_else(|| close(&words))
}

/// Requests that are always said in the same few ways.
fn phrase(line: &str, about: &Situation) -> Option<Wish> {
    let is = |list: &[&str]| list.contains(&line);
    let wish = if is(&[
        "пауза",
        "поставь на паузу",
        "на паузу",
        "останови музыку",
        "выключи музыку",
        "останови видео",
        "выруби музыку",
        "стоп музыка",
    ]) {
        Wish::Media(Media::Pause)
    } else if is(&[
        "играй",
        "продолжи",
        "продолжай",
        "включи музыку",
        "вруби музыку",
        "продолжи музыку",
        "сними с паузы",
        "продолжи видео",
        "верни музыку",
    ]) {
        Wish::Media(Media::Play)
    } else if is(&[
        "дальше",
        "следующий",
        "следующая",
        "следующий трек",
        "следующая песня",
        "включи следующий трек",
        "включи следующую песню",
        "включи следующую",
        "переключи трек",
        "переключи песню",
        "переключи музыку",
        "другую песню",
        "включи другую песню",
    ]) {
        Wish::Media(Media::Next)
    } else if is(&[
        "предыдущий",
        "предыдущий трек",
        "предыдущая песня",
        "включи предыдущий трек",
        "включи предыдущую песню",
        "верни песню",
        "верни трек",
    ]) {
        Wish::Media(Media::Previous)
    } else if is(&["выключи звук", "включи звук", "убери звук", "без звука", "верни звук"])
    {
        Wish::Media(Media::Mute)
    } else if is(&[
        "что играет",
        "что за песня",
        "что за трек",
        "какая песня играет",
        "какая песня",
        "как называется песня",
        "кто поет",
    ]) {
        Wish::NowPlaying
    } else if is(&["который час", "сколько времени", "сколько время", "время", "какое время", "скажи время"])
    {
        Wish::Say(format!("Сейчас {}:{:02}", about.now.hour(), about.now.minute()))
    } else if is(&[
        "какое сегодня число",
        "какой сегодня день",
        "какая сегодня дата",
        "какой день недели",
        "какой сегодня день недели",
        "сегодня какое число",
        "какое число",
        "дата",
        "какой день",
    ]) {
        Wish::Say(date(about.now))
    } else if is(&[
        "новый разговор",
        "начни новый разговор",
        "новый диалог",
        "начни сначала",
        "забудь разговор",
        "очисти диалог",
    ]) {
        Wish::NewChat
    } else if is(&[
        "отмени таймер",
        "выключи таймер",
        "останови таймер",
        "отмени таймеры",
        "убери таймер",
        "отмени напоминание",
    ]) {
        Wish::CancelTimers
    } else if is(&[
        "привет",
        "здравствуй",
        "здравствуйте",
        "добрый день",
        "доброе утро",
        "добрый вечер",
        "хай",
        "здарова",
    ]) {
        Wish::Say("Привет! Что сделать?".into())
    } else if is(&["спасибо", "спасибо большое", "большое спасибо", "благодарю", "спс", "круто спасибо"])
    {
        Wish::Say("Обращайся".into())
    } else if is(&["как тебя зовут", "ты кто", "кто ты", "как твое имя"]) {
        Wish::Say(format!("Я {}, помощник на этом компьютере", about.name))
    } else if is(&["что ты умеешь", "что умеешь", "что ты можешь", "помощь"]) {
        Wish::Say(
            "Сам, без модели: открываю и закрываю программы и сайты, управляю музыкой и громкостью, считаю, \
             ставлю таймеры, ищу в интернете. С моделью отвечаю на любые вопросы и работаю внутри программ."
                .into(),
        )
    } else {
        return None;
    };
    Some(wish)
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
    format!("Сегодня {day}, {} {}", now.day(), months[now.month0() as usize])
}

fn volume(words: &[&str]) -> Option<Wish> {
    let line = words.join(" ");
    let step = |sign: i32| Some(Wish::Louder(10 * sign));
    match line.as_str() {
        "громче"
        | "сделай громче"
        | "прибавь"
        | "прибавь звук"
        | "прибавь громкость"
        | "увеличь громкость"
        | "погромче"
        | "сделай погромче" => return step(1),
        "тише"
        | "сделай тише"
        | "убавь"
        | "убавь звук"
        | "убавь громкость"
        | "уменьши громкость"
        | "потише"
        | "сделай потише" => return step(-1),
        "звук на максимум" | "громкость на максимум" | "звук на полную" => {
            return Some(Wish::Volume(100));
        }
        "громкость на минимум" | "звук на минимум" => return Some(Wish::Volume(0)),
        _ => {}
    }
    let words: Vec<_> = words
        .iter()
        .map(|word| word.trim_end_matches('%'))
        .filter(|word| !has(" сделай поставь установи на процентов процента процент ", word) && !word.is_empty())
        .collect();
    let number = match words.as_slice() {
        ["громкость" | "звук", number @ ..] | [number @ .., "громкость" | "звук"] => number,
        _ => return None,
    };
    let value = count::number(number)?;
    (0.0..=100.0).contains(&value).then_some(Wish::Volume(value as u32))
}

fn count(words: &[&str]) -> Option<Wish> {
    let start = words.iter().take_while(|word| has(COUNT, word)).count();
    let answer = count::solve(&words[start..])?;
    Some(Wish::Say(format!("Получается {answer}")))
}

fn open(words: &[&str], about: &Situation) -> Option<Wish> {
    let (verb, rest) = words.split_first()?;
    if !sound::is_word(OPEN, verb, CLOSE) {
        return None;
    }
    let rest: Vec<_> = rest.iter().copied().skip_while(|word| has(" в на ", word) || has(KINDS, word)).collect();
    let wanted = match rest.as_slice() {
        // "Открой браузер": the word that was skipped was the name.
        [] if words.contains(&"браузер") => "браузер".to_owned(),
        [] => return None,
        rest if rest.len() > 5 => return None,
        rest => rest.join(" "),
    };
    if wanted == "браузер" {
        return Some(Wish::OpenLink("Открываю браузер".into(), "https://www.google.com/".into()));
    }
    // "Покажи" and "включи" have many meanings, so only a clear name counts.
    if let Some(app) = closest(about.apps.iter().map(String::as_str), &wanted) {
        return Some(Wish::OpenApp(app.into()));
    }
    if let Some((_, name, address)) = SITES.iter().find(|(names, ..)| names.split('|').any(|name| name == wanted)) {
        return Some(Wish::OpenLink(format!("Открываю {name}"), format!("https://{address}")));
    }
    // An address, said or typed.
    let is_address = wanted.is_ascii()
        && wanted.rsplit_once('.').is_some_and(|(name, zone)| {
            !name.is_empty() && zone.len() > 1 && zone.chars().all(|c| c.is_ascii_alphabetic())
        })
        && wanted.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    // Program files look like addresses too.
    let is_file = [".exe", ".bat", ".cmd", ".txt", ".msi", ".zip"].iter().any(|end| wanted.ends_with(end));
    (is_address && !is_file).then(|| Wish::OpenLink(format!("Открываю {wanted}"), format!("https://{wanted}/")))
}

fn close(words: &[&str]) -> Option<Wish> {
    let (verb, rest) = words.split_first()?;
    if !sound::is_word(CLOSE, verb, OPEN) {
        return None;
    }
    let rest: Vec<_> = rest.iter().copied().skip_while(|word| has(KINDS, word)).collect();
    let everything = ["все", "компьютер", "комп", "пк", "свет", "звук", "вкладку", "ноутбук"];
    if rest.is_empty() || rest.len() > 3 || rest.iter().any(|word| everything.contains(word)) {
        return None;
    }
    Some(Wish::CloseApp(rest.join(" ")))
}

/// How people call the site, how to name it, and the address.
const SITES: [(&str, &str, &str); 22] = [
    ("ютуб|ютьюб|youtube|ютюб|утуб", "YouTube", "www.youtube.com/"),
    ("гугл|google", "Google", "www.google.com/"),
    ("яндекс|yandex", "Яндекс", "ya.ru/"),
    ("вк|вконтакте|контакт|vk", "ВКонтакте", "vk.com/"),
    ("гмейл|gmail|джимейл|гугл почту|почту гугл", "Gmail", "mail.google.com/"),
    ("яндекс почту|почту яндекс", "Яндекс Почту", "mail.yandex.ru/"),
    ("гитхаб|github|гитхап", "GitHub", "github.com/"),
    ("википедию|википедия|вики|wikipedia", "Википедию", "ru.wikipedia.org/"),
    ("твич|twitch", "Twitch", "www.twitch.tv/"),
    ("рутуб|rutube", "Rutube", "rutube.ru/"),
    ("кинопоиск", "Кинопоиск", "www.kinopoisk.ru/"),
    ("хабр|habr", "Хабр", "habr.com/"),
    ("пикабу", "Пикабу", "pikabu.ru/"),
    ("реддит|reddit", "Reddit", "www.reddit.com/"),
    ("твиттер|икс|twitter|x", "X", "x.com/"),
    ("озон|ozon", "Ozon", "www.ozon.ru/"),
    ("вайлдберриз|вб|wildberries", "Wildberries", "www.wildberries.ru/"),
    ("авито|avito", "Авито", "www.avito.ru/"),
    ("переводчик|гугл переводчик", "Переводчик", "translate.google.com/"),
    ("карты|яндекс карты", "Карты", "yandex.ru/maps/"),
    ("яндекс музыку", "Яндекс Музыку", "music.yandex.ru/"),
    ("чатгпт|chatgpt|чат гпт", "ChatGPT", "chatgpt.com/"),
];

/// Where to search: the words in the request, the name to say, the address before the words.
const SEARCHES: [(&str, &str, &str); 4] = [
    (" ютубе ютьюбе youtube ютуб ютьюб ", "на YouTube", "https://www.youtube.com/results?search_query="),
    (" яндексе яндекс yandex ", "в Яндексе", "https://yandex.ru/search/?text="),
    (" гугле гугл google интернете интернет сети ", "в Google", "https://www.google.com/search?q="),
    (" википедии вики ", "в Википедии", "https://ru.wikipedia.org/w/index.php?search="),
];

/// "Загугли погоду", "найди на ютубе кошек", "поищи рецепт борща в яндексе".
fn search(words: &[&str]) -> Option<Wish> {
    let start = words.iter().take_while(|word| **word == "," || has(FILLERS, word)).count();
    let (verb, rest) = words[start..].split_first()?;
    let (place, asked) = if has(" загугли погугли нагугли ", verb) {
        (&SEARCHES[2], rest)
    } else if has(" найди поищи ищи найти включи ", verb) {
        let place = |word: &str| SEARCHES.iter().find(|(names, ..)| has(names, word));
        match rest {
            ["в" | "на", site, asked @ ..] if place(site).is_some() => (place(site)?, asked),
            [asked @ .., "в" | "на", site] if place(site).is_some() => (place(site)?, asked),
            _ => return None,
        }
    } else {
        return None;
    };
    // "Найди на ютубе кошек и включи первое" is already a job for the model.
    let acts = |word: &&str| {
        has(OPEN, word)
            || has(CLOSE, word)
            || has(" скачай отправь напиши скажи расскажи прочитай выбери сравни ", word)
    };
    if asked.is_empty() || asked.iter().any(acts) {
        return None;
    }
    let asked = asked.join(" ").replace(" ,", ",");
    let address = reqwest::Url::parse_with_params("https://a/", [("q", &asked)]).ok()?;
    let query = address.query()?.strip_prefix("q=")?;
    Some(Wish::OpenLink(format!("Ищу {}: {asked}", place.1), format!("{}{query}", place.2)))
}

/// "Поставь таймер на 5 минут", "напомни через полчаса выключить духовку".
fn timer(words: &[&str]) -> Option<Wish> {
    let words: Vec<_> = words.iter().copied().filter(|word| *word != "," && !has(FILLERS, word)).collect();
    let (words, reminds) = match words.as_slice() {
        ["поставь" | "заведи" | "включи" | "запусти" | "засеки", "таймер", "на", rest @ ..]
        | ["поставь" | "заведи" | "включи" | "запусти" | "засеки", "таймер", rest @ ..]
        | ["таймер", "на", rest @ ..]
        | ["таймер" | "засеки", rest @ ..] => (rest, false),
        ["напомни", "через", rest @ ..] => (rest, true),
        ["через", rest @ .., "напомни"] => (rest, true),
        _ => return None,
    };
    let place = words.iter().position(|word| count::unit(word).is_some())?;
    let unit = count::unit(words[place])?;
    let amount = if place == 0 { 1.0 } else { count::number(&words[..place])? };
    let seconds = (amount * unit as f64).round();
    let about = &words[place + 1..];
    if !(1.0..=86_400.0).contains(&seconds) || (!reminds && !about.is_empty()) {
        return None;
    }
    let about = about.iter().skip_while(|word| has(" о об что чтобы про ", word)).copied().collect::<Vec<_>>();
    Some(Wish::Timer { seconds: seconds as u64, about: about.join(" ") })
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
    fn closes_only_what_is_named() {
        assert_eq!(ask("закрой блокнот"), Some(vec![Wish::CloseApp("блокнот".into())]));
        assert_eq!(ask("закрой всё"), None);
    }
}
