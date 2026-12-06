//! A small generic form widget used by every dialog (add, settings, schedule, properties).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Color;

#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    Text,
    Password,
    Number,
    Bool,
    Choice(Vec<String>),
}

#[derive(Debug, Clone)]
pub struct Field {
    pub id: &'static str,
    pub label: String,
    pub kind: FieldKind,
    pub value: String,
    pub hint: String,
    /// Cursor position in characters (text fields only).
    pub cursor: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormEvent {
    None,
    Submit,
    Cancel,
}

#[derive(Debug, Clone)]
pub struct Form {
    pub title: String,
    pub fields: Vec<Field>,
    pub focus: usize,
    /// Free text shown under the fields (errors, fetched video info, ...).
    pub note: String,
    /// One-line description shown at the top of the dialog.
    pub intro: String,
    /// Colour of the border and of the focused field.
    pub accent: Color,
}

fn byte_index(s: &str, chars: usize) -> usize {
    s.char_indices().nth(chars).map(|(i, _)| i).unwrap_or(s.len())
}

impl Form {
    pub fn new(title: impl Into<String>) -> Self {
        Self { title: title.into(), fields: Vec::new(), focus: 0, note: String::new(), intro: String::new(), accent: Color::Cyan }
    }

    pub fn with_intro(mut self, intro: &str) -> Self {
        self.intro = intro.to_string();
        self
    }

    pub fn with_accent(mut self, accent: Color) -> Self {
        self.accent = accent;
        self
    }

    fn push(mut self, id: &'static str, label: &str, kind: FieldKind, value: String, hint: &str) -> Self {
        let cursor = value.chars().count();
        self.fields.push(Field { id, label: label.to_string(), kind, value, hint: hint.to_string(), cursor });
        self
    }

    pub fn text(self, id: &'static str, label: &str, value: &str, hint: &str) -> Self {
        self.push(id, label, FieldKind::Text, value.to_string(), hint)
    }

    pub fn password(self, id: &'static str, label: &str, value: &str, hint: &str) -> Self {
        self.push(id, label, FieldKind::Password, value.to_string(), hint)
    }

    pub fn number(self, id: &'static str, label: &str, value: u64, hint: &str) -> Self {
        self.push(id, label, FieldKind::Number, value.to_string(), hint)
    }

    pub fn boolean(self, id: &'static str, label: &str, value: bool, hint: &str) -> Self {
        self.push(id, label, FieldKind::Bool, if value { "true" } else { "false" }.to_string(), hint)
    }

    pub fn choice(self, id: &'static str, label: &str, options: &[&str], selected: &str, hint: &str) -> Self {
        let opts: Vec<String> = options.iter().map(|s| s.to_string()).collect();
        let value = if opts.iter().any(|o| o == selected) { selected.to_string() } else { opts.first().cloned().unwrap_or_default() };
        self.push(id, label, FieldKind::Choice(opts), value, hint)
    }

    pub fn field(&self, id: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.id == id)
    }

    pub fn get(&self, id: &str) -> &str {
        self.field(id).map(|f| f.value.as_str()).unwrap_or("")
    }

    pub fn get_bool(&self, id: &str) -> bool {
        self.get(id) == "true"
    }

    pub fn get_u64(&self, id: &str) -> u64 {
        self.get(id).trim().parse().unwrap_or(0)
    }

    pub fn set_choice_options(&mut self, id: &str, options: Vec<String>) {
        if let Some(f) = self.fields.iter_mut().find(|f| f.id == id) {
            if !options.contains(&f.value) {
                f.value = options.first().cloned().unwrap_or_default();
            }
            f.kind = FieldKind::Choice(options);
        }
    }

    /// Inserts pasted text into the focused text field (newlines become spaces).
    /// Appends text to a field, separated by a space when the field is not empty.
    pub fn append(&mut self, id: &str, text: &str) {
        if let Some(f) = self.fields.iter_mut().find(|f| f.id == id) {
            if !f.value.is_empty() && !f.value.ends_with(' ') {
                f.value.push(' ');
            }
            f.value.push_str(text);
            f.cursor = f.value.chars().count();
        }
    }

    pub fn paste(&mut self, text: &str) {
        let Some(f) = self.fields.get_mut(self.focus) else { return };
        if !matches!(f.kind, FieldKind::Text | FieldKind::Password | FieldKind::Number) {
            return;
        }
        let clean: String = text.trim().chars().map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c }).collect();
        let at = byte_index(&f.value, f.cursor);
        f.value.insert_str(at, &clean);
        f.cursor += clean.chars().count();
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> FormEvent {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let n = self.fields.len();
        match key.code {
            KeyCode::Esc => return FormEvent::Cancel,
            KeyCode::Enter => return FormEvent::Submit,
            KeyCode::Char('s') if ctrl => return FormEvent::Submit,
            KeyCode::Tab | KeyCode::Down if n > 0 => {
                self.focus = (self.focus + 1) % n;
                return FormEvent::None;
            }
            KeyCode::BackTab | KeyCode::Up if n > 0 => {
                self.focus = (self.focus + n - 1) % n;
                return FormEvent::None;
            }
            _ => {}
        }
        let Some(f) = self.fields.get_mut(self.focus) else { return FormEvent::None };
        match &f.kind {
            FieldKind::Bool => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right) {
                    f.value = if f.value == "true" { "false" } else { "true" }.to_string();
                }
            }
            FieldKind::Choice(options) => {
                if options.is_empty() {
                    return FormEvent::None;
                }
                let i = options.iter().position(|o| *o == f.value).unwrap_or(0);
                let next = match key.code {
                    KeyCode::Right | KeyCode::Char(' ') => Some((i + 1) % options.len()),
                    KeyCode::Left => Some((i + options.len() - 1) % options.len()),
                    _ => None,
                };
                if let Some(j) = next {
                    f.value = options[j].clone();
                }
            }
            FieldKind::Text | FieldKind::Password | FieldKind::Number => {
                let numeric = f.kind == FieldKind::Number;
                let len = f.value.chars().count();
                match key.code {
                    KeyCode::Char('u') if ctrl => {
                        f.value.clear();
                        f.cursor = 0;
                    }
                    KeyCode::Char('w') if ctrl => {
                        let upto = byte_index(&f.value, f.cursor);
                        let head = f.value[..upto].trim_end().to_string();
                        let keep = head.rfind(' ').map(|i| i + 1).unwrap_or(0);
                        let new_cursor = head[..keep].chars().count();
                        f.value = format!("{}{}", &head[..keep], &f.value[upto..]);
                        f.cursor = new_cursor;
                    }
                    KeyCode::Char('a') if ctrl => f.cursor = 0,
                    KeyCode::Char('e') if ctrl => f.cursor = len,
                    KeyCode::Char(c) if !ctrl && (!numeric || c.is_ascii_digit()) => {
                        let at = byte_index(&f.value, f.cursor);
                        f.value.insert(at, c);
                        f.cursor += 1;
                    }
                    KeyCode::Backspace if f.cursor > 0 => {
                        let at = byte_index(&f.value, f.cursor - 1);
                        f.value.remove(at);
                        f.cursor -= 1;
                    }
                    KeyCode::Delete if f.cursor < len => {
                        let at = byte_index(&f.value, f.cursor);
                        f.value.remove(at);
                    }
                    KeyCode::Left => f.cursor = f.cursor.saturating_sub(1),
                    KeyCode::Right => f.cursor = (f.cursor + 1).min(len),
                    KeyCode::Home => f.cursor = 0,
                    KeyCode::End => f.cursor = len,
                    _ => {}
                }
            }
        }
        FormEvent::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn edits_text_with_unicode() {
        let mut f = Form::new("t").text("a", "A", "é", "");
        f.handle_key(key(KeyCode::Char('x')));
        assert_eq!(f.get("a"), "éx");
        f.handle_key(key(KeyCode::Left));
        f.handle_key(key(KeyCode::Backspace));
        assert_eq!(f.get("a"), "x");
    }

    #[test]
    fn number_fields_reject_letters_and_choices_cycle() {
        let mut f = Form::new("t").number("n", "N", 5, "").choice("c", "C", &["a", "b"], "a", "");
        f.handle_key(key(KeyCode::Char('z')));
        assert_eq!(f.get("n"), "5");
        f.handle_key(key(KeyCode::Tab));
        f.handle_key(key(KeyCode::Right));
        assert_eq!(f.get("c"), "b");
        f.handle_key(key(KeyCode::Right));
        assert_eq!(f.get("c"), "a");
    }

    #[test]
    fn paste_turns_newlines_into_spaces() {
        let mut f = Form::new("t").text("u", "U", "", "");
        f.paste("http://a\nhttp://b\n");
        assert_eq!(f.get("u"), "http://a http://b");
    }
}
