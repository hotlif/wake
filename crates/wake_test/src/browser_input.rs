//! One ordered device state per page, owned by its CDP operation dispatcher.
use super::BrowserInputTarget as Point;
use serde::Deserialize;
use wake_test_browser::{
    BrowserError, BrowserPage, InputModifiers as Mods, KeyboardInput, PointerButton as Button,
    PointerEventType as Pointer, PointerInput,
};

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Event {
    Click {
        target: Point,
        button: Button,
        count: std::num::NonZeroU16,
    },
    Move {
        target: Point,
    },
    Down {
        button: Button,
    },
    Up {
        button: Button,
    },
    Drag {
        from: Point,
        to: Point,
    },
    Scroll {
        x: f64,
        y: f64,
    },
    Type {
        text: String,
    },
    Paste {
        text: String,
    },
    Repeat {
        key: String,
        count: std::num::NonZeroU16,
    },
    Press {
        key: String,
        modifiers: u8,
    },
    KeyDown {
        key: String,
    },
    KeyUp {
        key: String,
    },
    Reset,
}

#[derive(Default)]
pub(super) struct Devices {
    pub upload_sequence: u64,
    x: f64,
    y: f64,
    buttons: u8,
    keys: Vec<KeyboardInput>,
}

fn named_keyboard_input(key: &str, modifiers: Mods) -> Option<KeyboardInput> {
    let (code, virtual_key) = match key {
        "Shift" => ("ShiftLeft", 16),
        "Control" => ("ControlLeft", 17),
        "Alt" => ("AltLeft", 18),
        "Meta" => ("MetaLeft", 91),
        "PageUp" => ("PageUp", 33),
        "PageDown" => ("PageDown", 34),
        "Insert" => ("Insert", 45),
        "Tab" => ("Tab", 9),
        "Enter" => ("Enter", 13),
        "Backspace" => ("Backspace", 8),
        "Escape" => ("Escape", 27),
        "Delete" => ("Delete", 46),
        "Home" => ("Home", 36),
        "End" => ("End", 35),
        "ArrowLeft" => ("ArrowLeft", 37),
        "ArrowUp" => ("ArrowUp", 38),
        "ArrowRight" => ("ArrowRight", 39),
        "ArrowDown" => ("ArrowDown", 40),
        _ => return None,
    };
    let mut input = KeyboardInput::new(key, code);
    input.windows_virtual_key_code = virtual_key;
    input.native_virtual_key_code = virtual_key;
    input.modifiers = modifiers;
    Some(input)
}

// Physical keys on a US keyboard. The matching positions share a code and VK.
const PLAIN: &str = "1234567890-`=[]\\;',./";
const SHIFTED: &str = "!@#$%^&*()_~+{}|:\"<>?";

fn character_keyboard_input(character: char) -> Option<KeyboardInput> {
    let base = SHIFTED
        .find(character)
        .map(|i| PLAIN.as_bytes()[i] as char)
        .unwrap_or(character);
    let mut input = if character.is_ascii_alphabetic() {
        let uppercase = character.to_ascii_uppercase();
        let mut input = KeyboardInput::new(character.to_string(), format!("Key{uppercase}"));
        input.windows_virtual_key_code = uppercase as u32;
        input.native_virtual_key_code = uppercase as u32;
        if character.is_ascii_uppercase() {
            input.modifiers = Mods::SHIFT;
        }
        input
    } else if base.is_ascii_digit() {
        let mut input = KeyboardInput::new(character.to_string(), format!("Digit{base}"));
        input.windows_virtual_key_code = base as u32;
        input.native_virtual_key_code = base as u32;
        input
    } else if character == ' ' {
        let mut input = KeyboardInput::new(" ", "Space");
        input.windows_virtual_key_code = 32;
        input.native_virtual_key_code = 32;
        input
    } else {
        let (code, vk) = match base {
            ';' => ("Semicolon", 186),
            '=' => ("Equal", 187),
            ',' => ("Comma", 188),
            '-' => ("Minus", 189),
            '.' => ("Period", 190),
            '/' => ("Slash", 191),
            '`' => ("Backquote", 192),
            '[' => ("BracketLeft", 219),
            '\\' => ("Backslash", 220),
            ']' => ("BracketRight", 221),
            '\'' => ("Quote", 222),
            _ => return None,
        };
        let mut input = KeyboardInput::new(character.to_string(), code);
        input.windows_virtual_key_code = vk;
        input.native_virtual_key_code = vk;
        input
    };
    if base != character {
        input.modifiers = Mods::SHIFT;
    }
    input.text = Some(character.to_string());
    input.unmodified_text = Some(character.to_string());
    Some(input)
}

fn modifier(key: &str) -> Mods {
    match key {
        "Shift" => Mods::SHIFT,
        "Control" => Mods::CONTROL,
        "Alt" => Mods::ALT,
        "Meta" => Mods::META,
        _ => Mods::NONE,
    }
}

fn key_input(key: &str, held: Mods) -> Result<KeyboardInput, String> {
    if let Some(mut input) = named_keyboard_input(key, held) {
        if key == "Enter" && held == Mods::NONE {
            input.text = Some("\r".into());
        }
        return Ok(input);
    }
    if let Some(n) = key
        .strip_prefix('F')
        .and_then(|n| n.parse::<u32>().ok())
        .filter(|n| (1..=12).contains(n))
    {
        let mut input = KeyboardInput::new(key, key);
        input.windows_virtual_key_code = 111 + n;
        input.native_virtual_key_code = 111 + n;
        input.modifiers = held;
        return Ok(input);
    }
    let c = if key == "Space" {
        ' '
    } else if key.len() == 1 {
        key.as_bytes()[0] as char
    } else {
        return Err(format!("Unknown key: {key}"));
    };
    let shortcut = held.bits() & !Mods::SHIFT.bits() != 0;
    let shifted = held.bits() & Mods::SHIFT.bits() != 0;
    let c = if shifted {
        PLAIN
            .find(c)
            .map(|i| SHIFTED.as_bytes()[i] as char)
            .unwrap_or_else(|| c.to_ascii_uppercase())
    } else if shortcut {
        c.to_ascii_lowercase()
    } else {
        c
    };
    let mut input = character_keyboard_input(c).ok_or_else(|| format!("Unknown key: {key}"))?;
    input.modifiers = input.modifiers.union(held);
    if shortcut {
        input.text = None;
        input.unmodified_text = None;
        if c.eq_ignore_ascii_case(&'a') && (held == Mods::CONTROL || held == Mods::META) {
            input.commands.push("selectAll".into());
        }
    }
    Ok(input)
}

fn message(e: BrowserError) -> String {
    e.to_string()
}

impl Devices {
    fn modifiers(&self) -> Mods {
        self.keys
            .iter()
            .fold(Mods::NONE, |mods, k| mods.union(modifier(&k.key)))
    }

    fn key_down(&mut self, page: &BrowserPage, key: &str) -> Result<(), String> {
        let mut input = key_input(key, self.modifiers().union(modifier(key)))?;
        input.auto_repeat = self.keys.iter().any(|k| k.code == input.code);
        page.key_down(&input).map_err(message)?;
        if !input.auto_repeat {
            self.keys.push(input)
        }
        Ok(())
    }

    fn release(&mut self, page: &BrowserPage, index: usize) -> Result<(), String> {
        let mut input = self.keys.remove(index);
        input.text = None;
        input.unmodified_text = None;
        input.commands.clear();
        input.modifiers = self.modifiers();
        page.key_up(&input).map_err(message)
    }

    fn press(&mut self, page: &BrowserPage, key: &str, modifiers: u8) -> Result<(), String> {
        // Unwind only keys introduced by this press, even if dispatch fails.
        let start = self.keys.len();
        let mut result = (|| {
            for name in ["Control", "Alt", "Shift", "Meta"] {
                if modifiers & modifier(name).bits() != 0
                    && !self.keys.iter().any(|k| k.key == name)
                {
                    self.key_down(page, name)?;
                }
            }
            self.key_down(page, key)
        })();
        while self.keys.len() > start {
            result = result.and(self.release(page, self.keys.len() - 1));
        }
        result
    }

    fn pointer(&self) -> PointerInput {
        let mut input = PointerInput::at(self.x, self.y);
        input.buttons = self.buttons;
        input.modifiers = self.modifiers();
        input
    }

    fn move_to(&mut self, page: &BrowserPage, target: Point) -> Result<(), String> {
        self.x = target.x;
        self.y = target.y;
        page.dispatch_pointer_event(Pointer::Move, &self.pointer())
            .map_err(message)
    }

    fn button(
        &mut self,
        page: &BrowserPage,
        button: Button,
        down: bool,
        count: u32,
    ) -> Result<(), String> {
        let mut input = self.pointer();
        if down == (self.buttons & button.buttons() != 0) {
            return Err(format!("Invalid mouse button transition: {button:?}"));
        }
        input.button = button;
        input.buttons ^= button.buttons();
        input.click_count = count;
        page.dispatch_pointer_event(if down { Pointer::Down } else { Pointer::Up }, &input)
            .map_err(message)?;
        self.buttons = input.buttons;
        Ok(())
    }

    pub(super) fn batch(&mut self, page: &BrowserPage, events: &[Event]) -> Result<(), String> {
        let held: Vec<_> = self.keys.iter().map(|k| k.code.clone()).collect();
        let buttons = self.buttons;
        for (index, event) in events.iter().enumerate() {
            if let Err(error) = self.dispatch(page, event) {
                let mut failures = vec![format!("Input step {}: {error}", index + 1)];
                if let Err(e) = self.release_new(page, &held, buttons) {
                    failures.push(format!("input cleanup: {e}"));
                }
                return Err(failures.join("; "));
            }
        }
        Ok(())
    }

    fn release_new(
        &mut self,
        page: &BrowserPage,
        held: &[String],
        buttons: u8,
    ) -> Result<(), String> {
        let mut result = Ok(());
        for index in (0..self.keys.len()).rev() {
            if !held.contains(&self.keys[index].code) {
                result = result.and(self.release(page, index));
            }
        }
        for button in [
            Button::Left,
            Button::Right,
            Button::Middle,
            Button::Back,
            Button::Forward,
        ] {
            if (self.buttons & !buttons) & button.buttons() != 0 {
                result = result.and(self.button(page, button, false, 1));
            }
        }
        result
    }

    pub(super) fn dispatch(&mut self, page: &BrowserPage, event: &Event) -> Result<(), String> {
        match *event {
            Event::Move { target } => self.move_to(page, target),
            Event::Down { button } => self.button(page, button, true, 1),
            Event::Up { button } => self.button(page, button, false, 1),
            Event::Click {
                target,
                button,
                count,
            } => {
                self.move_to(page, target)?;
                for count in 1..=u32::from(count.get()) {
                    self.button(page, button, true, count)?;
                    self.button(page, button, false, count)?;
                }
                Ok(())
            }
            Event::Scroll { x, y } => {
                let mut input = self.pointer();
                input.delta_x = x;
                input.delta_y = y;
                page.dispatch_pointer_event(Pointer::Wheel, &input)
                    .map_err(message)
            }
            Event::Drag { from, to } => {
                self.move_to(page, from)?;
                self.button(page, Button::Left, true, 1)?;
                let moved = self
                    .move_to(
                        page,
                        Point {
                            x: (from.x + to.x) / 2.,
                            y: (from.y + to.y) / 2.,
                        },
                    )
                    .and_then(|()| self.move_to(page, to));
                moved.and(self.button(page, Button::Left, false, 1))
            }
            Event::Repeat { ref key, count } => {
                for _ in 0..count.get() {
                    self.press(page, key, 0)?;
                }
                Ok(())
            }
            Event::Paste { ref text } => {
                // Chromium contexts can share a clipboard. Keep Wake paste operations
                // in this host from interleaving their write and trusted paste.
                static CLIPBOARD: std::sync::Mutex<()> = std::sync::Mutex::new(());
                let _guard = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
                page.write_clipboard_text(text).map_err(message)?;
                let mut input = key_input("v", Mods::CONTROL)?;
                input.commands.push("paste".into());
                page.press_key(&input).map_err(message)
            }
            Event::Type { ref text } => {
                let mods = self.modifiers();
                // Preserve individual key events for physical keys. Consecutive IME
                // characters can share a single CDP insertText without a JS round trip.
                let mut start = 0;
                for (offset, c) in text.char_indices() {
                    if !c.is_ascii() {
                        continue;
                    }
                    let end = offset + 1;
                    let Ok(input) = key_input(&text[offset..end], mods) else {
                        continue;
                    };
                    if start < offset {
                        page.insert_text(&text[start..offset]).map_err(message)?;
                    }
                    page.press_key(&input).map_err(message)?;
                    start = end;
                }
                if start < text.len() {
                    page.insert_text(&text[start..]).map_err(message)?;
                }
                Ok(())
            }
            Event::Press { ref key, modifiers } => self.press(page, key, modifiers),
            Event::KeyDown { ref key } => self.key_down(page, key),
            Event::KeyUp { ref key } => {
                let code = key_input(key, self.modifiers())?.code;
                let index = self
                    .keys
                    .iter()
                    .position(|k| k.code == code)
                    .ok_or_else(|| format!("Key not held: {key}"))?;
                self.release(page, index)
            }
            Event::Reset => {
                self.release_new(page, &[], 0)?;
                if self.x != 0. || self.y != 0. {
                    self.move_to(page, Point { x: 0., y: 0. })?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifted_symbols_share_physical_codes_with_base_keys() {
        assert_eq!(PLAIN.len(), SHIFTED.len());
        for (base, shifted) in PLAIN.chars().zip(SHIFTED.chars()) {
            let plain = key_input(&base.to_string(), Mods::NONE).unwrap();
            let symbol = key_input(&base.to_string(), Mods::SHIFT).unwrap();
            assert_eq!(symbol.key, shifted.to_string());
            assert_eq!(symbol.code, plain.code);
            assert_eq!(
                symbol.windows_virtual_key_code,
                plain.windows_virtual_key_code
            );
            assert_eq!(symbol, key_input(&shifted.to_string(), Mods::NONE).unwrap());
        }
    }
}
