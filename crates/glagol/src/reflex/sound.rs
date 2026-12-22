//! Compares names by how they sound: "фаерфокс" is Firefox.

/// The program that is surely meant, or nothing.
pub fn closest<'a>(names: impl Iterator<Item = &'a str> + Clone, wanted: &str) -> Option<&'a str> {
    let wanted = wanted.trim().to_lowercase();
    if let Some(real) = super::phrases::now().real_name(&wanted)
        && let Some(name) = names.clone().find(|name| name.to_lowercase() == real)
    {
        return Some(name);
    }
    let sounds = sound(&wanted);
    let length = sounds.chars().count();
    // Short names are too easy to confuse: they must be the same.
    let allowed = match length {
        0..=1 => return None,
        2..=5 => 0,
        6..=7 => 1,
        _ => 2,
    };
    let differs = |name: &str| {
        let full = distance(&sound(name), &sounds);
        // "Chrome" is enough for "Google Chrome", but the whole name is better.
        let words = name.split([' ', '-']).filter(|_| length >= 5);
        let part = words.map(|word| distance(&sound(word), &sounds) * 4 + 3).min().unwrap_or(usize::MAX);
        (full * 4).min(part)
    };
    let safe = names.filter(|name| !crate::safety::is_risky_name(name));
    let best = safe.map(|name| (differs(name), name.chars().count(), name)).min()?;
    (best.0 / 4 <= allowed).then_some(best.2)
}

/// The same for "в стиме" and "окно дискорда": the ending can be not a part of the name.
pub fn closest_in_any_case<'a>(names: impl Iterator<Item = &'a str> + Clone, wanted: &str) -> Option<&'a str> {
    let wanted = wanted.trim().to_lowercase();
    let without = wanted.trim_end_matches(['а', 'е', 'у', 'ы', 'и', 'я', 'ю']);
    closest(names.clone(), &wanted).or_else(|| closest(names, without))
}

/// The same letters for the same sounds of Russian and English.
fn sound(name: &str) -> String {
    let mut latin = String::new();
    for letter in name.to_lowercase().chars() {
        let same = letter.to_string();
        latin += match letter {
            'а' | 'я' => "a",
            'б' => "b",
            'в' => "v",
            'г' => "g",
            'д' => "d",
            'е' | 'э' | 'ё' => "e",
            'ж' => "j",
            'з' => "z",
            'и' | 'й' | 'ы' => "i",
            'к' => "k",
            'л' => "l",
            'м' => "m",
            'н' => "n",
            'о' => "o",
            'п' => "p",
            'р' => "r",
            'с' => "s",
            'т' => "t",
            'у' | 'ю' => "u",
            'ф' => "f",
            'х' => "h",
            'ц' => "ts",
            'ч' => "ch",
            'ш' | 'щ' => "sh",
            letter if letter.is_ascii_alphanumeric() || letter == '+' => &same,
            _ => "",
        };
    }
    for (spelled, sounds) in [
        ("ph", "f"),
        ("sch", "sh"),
        ("ck", "k"),
        ("ce", "se"),
        ("ci", "si"),
        ("oo", "u"),
        ("ea", "i"),
        ("ee", "i"),
        ("fire", "faier"),
        ("w", "v"),
        ("x", "ks"),
        ("y", "i"),
        ("qu", "kv"),
    ] {
        latin = latin.replace(spelled, sounds);
    }
    let mut heard = String::new();
    let mut letters = latin.chars().peekable();
    while let Some(letter) = letters.next() {
        // "ch" stays, any other "c" is "k".
        let letter = if letter == 'c' && letters.peek() != Some(&'h') { 'k' } else { letter };
        if !heard.ends_with(letter) {
            heard.push(letter);
        }
    }
    heard
}

/// How many letters to change, add or remove.
pub fn distance(one: &str, other: &str) -> usize {
    let other: Vec<_> = other.chars().collect();
    let mut row: Vec<_> = (0..=other.len()).collect();
    for (index, letter) in one.chars().enumerate() {
        let mut corner = row[0];
        row[0] = index + 1;
        for place in 0..other.len() {
            let changed = corner + usize::from(letter != other[place]);
            corner = row[place + 1];
            row[place + 1] = changed.min(row[place] + 1).min(corner + 1);
        }
    }
    row[other.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hears_the_same_in_two_languages() {
        for (russian, english) in
            [("дискорд", "Discord"), ("стим", "Steam"), ("эксель", "Excel"), ("ворд", "Word"), ("блендер", "Blender")]
        {
            assert_eq!(sound(russian), sound(english));
        }
        assert_eq!(distance("кот", "скотч"), 2);
    }

    #[test]
    fn does_not_choose_by_chance() {
        let names = ["Steam", "Uninstall Telegram", "Paint", "Word"];
        for wanted in ["стих", "телеграм", "принт", "код", "удалить", "порт", ""] {
            assert_eq!(closest(names.into_iter(), wanted), None, "{wanted}");
        }
    }
}
