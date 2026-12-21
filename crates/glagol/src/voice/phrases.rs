//! Cuts a growing answer into phrases, so the voice starts before the model ends.

/// Longer phrases sound worse and start later.
const LONGEST: usize = 280;

#[derive(Default)]
pub struct Phrases {
    text: String,
}

impl Phrases {
    /// Adds a piece of the answer and returns the phrases that are ready.
    pub fn push(&mut self, piece: &str) -> Vec<String> {
        self.text.push_str(piece);
        let mut ready = Vec::new();
        while let Some(end) = end_of_phrase(&self.text) {
            let rest = self.text.split_off(end);
            ready.extend(for_voice(&std::mem::replace(&mut self.text, rest)));
        }
        ready
    }

    /// The answer is over: returns what is left.
    pub fn finish(&mut self) -> Option<String> {
        for_voice(&std::mem::take(&mut self.text))
    }
}

/// The place after a finished sentence. Needs the next character to be sure.
fn end_of_phrase(text: &str) -> Option<usize> {
    let mut previous = ' ';
    let mut comma = None;
    let mut space = None;
    for (count, (index, c)) in text.char_indices().enumerate() {
        let after = index + c.len_utf8();
        let next = text[after..].chars().next()?;
        if c == '\n' && count > 0 {
            return Some(after);
        }
        if matches!(c, '.' | '!' | '?' | '…') && next.is_whitespace() {
            // "1. Сначала", "и т. д."
            let word = text[..index].rsplit(char::is_whitespace).next().unwrap_or_default();
            let short = c == '.' && (previous.is_numeric() || word.chars().count() < 2);
            if !short {
                return Some(after);
            }
        }
        if matches!(c, ',' | ';' | ':') && next.is_whitespace() {
            comma = Some(after);
        }
        if c.is_whitespace() {
            space = Some(after);
        }
        if count >= LONGEST {
            return comma.or(space).or(Some(after));
        }
        previous = c;
    }
    None
}

/// Leaves only what can be pronounced.
fn for_voice(text: &str) -> Option<String> {
    let words = text.split_whitespace().filter_map(|word| {
        if word.contains("://") {
            return Some("ссылка".to_owned());
        }
        let word: String =
            word.chars().filter(|c| !matches!(c, '*' | '`' | '#' | '_' | '|' | '~') && !is_picture(*c)).collect();
        (!word.is_empty()).then_some(word)
    });
    let line = words.collect::<Vec<_>>().join(" ");
    let line = line.trim_start_matches(['-', '•', '>', ' ']);
    line.chars().any(char::is_alphanumeric).then(|| line.to_owned())
}

fn is_picture(c: char) -> bool {
    matches!(c, '\u{2190}'..='\u{21ff}' | '\u{2300}'..='\u{27bf}' | '\u{2b00}'..='\u{2bff}' | '\u{fe0f}' | '\u{200d}' | '\u{1f000}'..='\u{1faff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str, size: usize) -> Vec<String> {
        let mut phrases = Phrases::default();
        let letters: Vec<char> = text.chars().collect();
        let mut list: Vec<_> =
            letters.chunks(size).flat_map(|part| phrases.push(&part.iter().collect::<String>())).collect();
        list.extend(phrases.finish());
        list
    }

    #[test]
    fn cuts_the_same_way_whatever_the_pieces() {
        let text = "Ага, ищу. Нашёл 3.5 видео! Включить?\n1. Первое и т. д. здесь\n- **Второе** 🙂";
        let expected = ["Ага, ищу.", "Нашёл 3.5 видео!", "Включить?", "1. Первое и т. д. здесь", "Второе"];
        for size in 1..20 {
            assert_eq!(split(text, size), expected, "{size}");
        }
    }

    #[test]
    fn cuts_long_text_and_skips_what_cannot_be_said() {
        let long = "слово ".repeat(200);
        let list = split(&long, 7);
        assert!(list.len() > 3 && list.iter().all(|phrase| phrase.chars().count() <= LONGEST + 1));
        assert_eq!(list.join(" "), long.trim());
        assert_eq!(split("Смотри https://a.b/c?d=1 тут", 5), ["Смотри ссылка тут"]);
        assert!(split("--- 🙂 ***", 3).is_empty());
    }
}
