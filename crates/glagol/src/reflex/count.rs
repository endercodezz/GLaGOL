//! Numbers in digits and in words, and simple arithmetic.

const WORDS: [(&str, f64); 47] = [
    ("ноль", 0.0),
    ("один", 1.0),
    ("одну", 1.0),
    ("одна", 1.0),
    ("два", 2.0),
    ("две", 2.0),
    ("три", 3.0),
    ("четыре", 4.0),
    ("пять", 5.0),
    ("шесть", 6.0),
    ("семь", 7.0),
    ("восемь", 8.0),
    ("девять", 9.0),
    ("десять", 10.0),
    ("одиннадцать", 11.0),
    ("двенадцать", 12.0),
    ("тринадцать", 13.0),
    ("четырнадцать", 14.0),
    ("пятнадцать", 15.0),
    ("шестнадцать", 16.0),
    ("семнадцать", 17.0),
    ("восемнадцать", 18.0),
    ("девятнадцать", 19.0),
    ("двадцать", 20.0),
    ("тридцать", 30.0),
    ("сорок", 40.0),
    ("пятьдесят", 50.0),
    ("шестьдесят", 60.0),
    ("семьдесят", 70.0),
    ("восемьдесят", 80.0),
    ("девяносто", 90.0),
    ("сто", 100.0),
    ("двести", 200.0),
    ("триста", 300.0),
    ("четыреста", 400.0),
    ("пятьсот", 500.0),
    ("шестьсот", 600.0),
    ("семьсот", 700.0),
    ("восемьсот", 800.0),
    ("девятьсот", 900.0),
    ("полтора", 1.5),
    ("полторы", 1.5),
    ("пол", 0.5),
    ("пара", 2.0),
    ("пару", 2.0),
    ("четверть", 0.25),
    ("половина", 0.5),
];

/// All the words together are one number: "сто двадцать пять", "2,5", "10 000".
pub fn number(words: &[&str]) -> Option<f64> {
    if let [word] = words
        && word.starts_with(|c: char| c.is_ascii_digit())
    {
        return word.replace(',', ".").parse().ok();
    }
    if words.len() > 1 && words.iter().all(|word| word.chars().all(|c| c.is_ascii_digit())) {
        // Only groups of a big number: "10 000", not "5 7".
        return words[1..].iter().all(|word| word.len() == 3).then(|| words.concat().parse().ok())?;
    }
    let (mut whole, mut group, mut last) = (0.0, 0.0, f64::MAX);
    for word in words {
        if ["тысяча", "тысячу", "тысячи", "тысяч"].contains(word) {
            whole += if group == 0.0 { 1000.0 } else { group * 1000.0 };
            (group, last) = (0.0, f64::MAX);
            continue;
        }
        let value = WORDS.iter().find(|(known, _)| known == word)?.1;
        // "Двадцать пять" goes down, "пять двадцать" is not a number.
        let fits =
            last == f64::MAX || (last >= 100.0 && value < 100.0) || (last >= 20.0 && value < 10.0 && value > 0.0);
        if !fits {
            return None;
        }
        group += value;
        last = value;
    }
    (!words.is_empty()).then_some(whole + group)
}

/// Seconds in a unit of time.
pub fn unit(word: &str) -> Option<u64> {
    match word {
        "секунда" | "секунду" | "секунды" | "секунд" | "сек" => Some(1),
        "минута" | "минуту" | "минуты" | "минут" | "мин" | "минутку" => Some(60),
        "полчаса" => Some(1800),
        "час" | "часа" | "часов" => Some(3600),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Token {
    Number(f64),
    Sign(char),
}

/// The answer in words of a person, or nothing if this is not arithmetic.
pub fn solve(words: &[&str]) -> Option<String> {
    let text = spread(&words.join(" "));
    let mut words: Vec<_> = text.split_whitespace().collect();
    // "Умножь 5 на 6", "раздели 10 на 4".
    let on = match words.first()? {
        &"раздели" | &"подели" => '/',
        &"умножь" | &"помножь" => '*',
        _ => '\0',
    };
    if on != '\0' {
        words.remove(0);
    }
    let mut tokens = Vec::new();
    let mut from = 0;
    let mut place = 0;
    while place <= words.len() {
        let sign = match &words[place..] {
            [] => Some((' ', 0)),
            ["умножить" | "помножить", "на", ..] => Some(('*', 2)),
            ["разделить" | "делить" | "поделить", "на", ..] => Some(('/', 2)),
            ["процентов" | "процента" | "процент" | "%", "от", ..] => Some(('%', 2)),
            ["плюс" | "+", ..] => Some(('+', 1)),
            ["минус" | "-", ..] => Some(('-', 1)),
            ["*", ..] => Some(('*', 1)),
            ["/", ..] => Some(('/', 1)),
            ["на", ..] => Some((if on == '\0' { '*' } else { on }, 1)),
            _ => None,
        };
        let Some((sign, length)) = sign else {
            place += 1;
            continue;
        };
        // A minus before a number, not between two.
        if from == place && sign == '-' && words.len() > place + 1 {
            tokens.extend([Token::Number(0.0), Token::Sign('-')]);
        } else {
            tokens.push(Token::Number(number(&words[from..place])?));
            if length > 0 {
                tokens.push(Token::Sign(sign));
            }
        }
        if length == 0 {
            break;
        }
        place += length;
        from = place;
    }
    // One number alone is not a question.
    if tokens.len() < 3 {
        return None;
    }
    let answer = value(&tokens)?;
    (answer.is_finite() && answer.abs() < 1e15).then(|| show(answer))
}

/// Puts spaces around the signs: "2+2" is typed without them.
fn spread(text: &str) -> String {
    let mut spaced = String::new();
    for letter in text.chars() {
        match letter {
            '+' | '*' | '/' | '%' => spaced.extend([' ', letter, ' ']),
            '×' | '·' | 'x' | 'х' if spaced.trim_end().ends_with(|c: char| c.is_ascii_digit()) => spaced += " * ",
            '÷' | ':' => spaced += " / ",
            '−' | '–' | '-' => spaced += " - ",
            _ => spaced.push(letter),
        }
    }
    spaced
}

/// Multiplication goes before addition.
fn value(tokens: &[Token]) -> Option<f64> {
    let mut sum = 0.0;
    let mut term = f64::NAN;
    let mut sign = '+';
    let mut plus = 1.0;
    for token in tokens {
        match *token {
            Token::Sign(next) => sign = next,
            Token::Number(number) => match sign {
                '+' | '-' => {
                    if !term.is_nan() {
                        sum += plus * term;
                    }
                    plus = if sign == '+' { 1.0 } else { -1.0 };
                    term = number;
                }
                '*' => term *= number,
                '/' if number != 0.0 => term /= number,
                '%' => term = term / 100.0 * number,
                _ => return None,
            },
        }
    }
    Some(sum + plus * term)
}

fn show(number: f64) -> String {
    let text = format!("{number:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".into() } else { text.replace('.', ",") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(text: &str) -> Option<String> {
        solve(&text.split(' ').collect::<Vec<_>>())
    }

    #[test]
    fn solves() {
        for (text, answer) in [
            ("2+2", "4"),
            ("100-30-20", "50"),
            ("-5 + 3", "-2"),
            ("0,1 + 0,2", "0,3"),
            ("раздели 10 на 4", "2,5"),
            ("три тысячи двести минус сто", "3100"),
            ("10 000 * 2", "20000"),
            ("7х8", "56"),
            ("20 процентов от 50 плюс 1", "11"),
        ] {
            assert_eq!(count(text).as_deref(), Some(answer), "{text}");
        }
        for text in ["5", "5 7", "5 +", "+", "яблоко плюс груша", "пять двадцать плюс 1", "1/0", "на"]
        {
            assert_eq!(count(text), None, "{text}");
        }
    }
}
