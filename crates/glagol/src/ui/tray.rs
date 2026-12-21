//! The icon near the clock.

use std::sync::Arc;

use anyhow::Result;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::icon;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Show,
    NewChat,
    Settings,
    Quit,
}

const ITEMS: [(Choice, &str, &str); 4] = [
    (Choice::Show, "show", "Открыть"),
    (Choice::NewChat, "new", "Новый разговор"),
    (Choice::Settings, "settings", "Настройки"),
    (Choice::Quit, "quit", "Выйти"),
];

/// The icon disappears when the returned value is dropped.
pub fn show(name: &str, chosen: impl Fn(Choice) + Send + Sync + Clone + 'static) -> Result<TrayIcon> {
    let menu = Menu::new();
    for (choice, id, text) in ITEMS {
        if choice == Choice::Quit {
            menu.append(&PredefinedMenuItem::separator())?;
        }
        menu.append(&MenuItem::with_id(id, text, true, None))?;
    }
    let size = 32;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(format!("{name} — GLaGOL"))
        .with_icon(Icon::from_rgba(icon::pixels(size), size, size)?)
        .build()?;
    let on_click = chosen.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
            on_click(Choice::Show);
        }
    }));
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if let Some((choice, ..)) = ITEMS.into_iter().find(|(_, id, _)| event.id().as_ref() == *id) {
            chosen(choice);
        }
    })));
    Ok(tray)
}
