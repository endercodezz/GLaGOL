//! Resolve a fresh target before each action. Never match against formatted window text.
use super::*;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NamedStep {
    action: Action,
    kind: String,
    name: String,
    position: Position,
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Press,
    Right,
    SetText,
    PressKey,
    Wait,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Position {
    Unique,
    First,
    Last,
}

impl Position {
    fn select<T>(&self, mut matches: impl DoubleEndedIterator<Item = T>) -> Result<Option<T>> {
        match self {
            Self::First => Ok(matches.next()),
            Self::Last => Ok(matches.next_back()),
            Self::Unique => {
                let first = matches.next();
                if matches.next().is_some() {
                    bail!("подходит несколько элементов, уточни выбор");
                }
                Ok(first)
            }
        }
    }
}

impl Desktop {
    pub(crate) fn named_step(
        &mut self,
        window: isize,
        step: &NamedStep,
        stop: &CancellationToken,
        confirm: Confirm,
    ) -> Result<String> {
        let kind = step.kind.trim().to_lowercase();
        let name = step.name.trim().to_lowercase();
        if kind.is_empty() && name.is_empty() {
            bail!("нужно название или вид элемента");
        }
        let hwnd = HWND(window as _);
        let info = open_window(window)?;
        if is_terminal(&info.process, &class_name(hwnd)) {
            bail!("в терминале действует сам пользователь");
        }
        self.wake_page(hwnd);
        let start = Instant::now();
        loop {
            if stop.is_cancelled() {
                bail!("остановлено");
            }
            // Never press through a popup, even when its controls are inaccessible.
            let popups = menus(hwnd);
            let root = popups.first().copied().unwrap_or(hwnd);
            let elements = self.scan(root)?;
            let matches = elements.into_iter().filter_map(|element| {
                let role = unsafe { element.CachedControlType() }.ok()?;
                if !kind.is_empty() && kind != kind_name(role) {
                    return None;
                }
                let label = unsafe { element.CachedName() }.ok()?.display().to_string();
                if !name.is_empty() && name != label.trim().to_lowercase() {
                    return None;
                }
                Some((element, role, label))
            });
            if let Some((element, role, label)) = step.position.select(matches)? {
                let secret = unsafe { element.CurrentIsPassword() }.map_or(true, |v| v.as_bool());
                let known = Known { window, element, kind: role, secret };
                let element = &known.element;
                let live = live_name(element)?;
                if live != label || is_password(&known, &live) || !unsafe { element.CurrentIsEnabled() }?.as_bool() {
                    bail!("элемент изменился или недоступен");
                }
                live_process(element)?;
                if stop.is_cancelled() {
                    bail!("остановлено");
                }
                match step.action {
                    Action::Wait => return Ok("элемент появился".into()),
                    Action::Right => {
                        self.point(element);
                        click_middle(window, element, "right")?;
                        return Ok("нажал правой кнопкой".into());
                    }
                    _ => {}
                }
                self.last_id += 1;
                let id = self.last_id;
                self.known.insert(id, known);
                let result = match step.action {
                    Action::Press => self.press(id, confirm),
                    Action::PressKey => self.press_key(id, &step.value, confirm),
                    Action::SetText => self.set_text(id, &step.value, confirm),
                    _ => unreachable!(),
                };
                self.known.remove(&id);
                return result;
            }
            if start.elapsed() >= Duration::from_secs(2) {
                bail!("элемент не появился");
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_targets_need_an_explicit_position() {
        assert!(Position::Unique.select(1..3).is_err());
        assert_eq!(Position::First.select(1..3).unwrap(), Some(1));
        assert_eq!(Position::Last.select(1..3).unwrap(), Some(2));
        assert_eq!(Position::Unique.select(0..0).unwrap(), None);
    }
}
