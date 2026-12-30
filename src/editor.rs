//! `xio>`에서 치는 한 줄.

use crate::keys::Key;
use crate::text;

#[derive(Default)]
pub struct Editor {
    chars: Vec<char>,
    cursor: usize,
    past: Vec<String>,
    /// ↑↓로 보고 있는 예전 명령의 자리
    browsing: Option<usize>,
    /// ↑를 누르기 전에 치던 줄
    draft: Vec<char>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Submit(String),
    /// Ctrl+C: 치던 줄을 버린다
    Abandon(String),
    ClearScreen,
    /// Tab
    Complete,
    /// 빈 줄에서 Ctrl+D
    Quit,
}

impl Editor {
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    /// 커서 앞의 글.
    pub fn before(&self) -> String {
        self.chars[..self.cursor].iter().collect()
    }

    /// 커서 앞의 `count`글자를 `text`로 바꾼다.
    pub fn replace_before(&mut self, count: usize, text: &str) {
        self.cut(self.cursor.saturating_sub(count), self.cursor);
        text.chars().for_each(|c| self.insert(c));
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn press(&mut self, key: Key) -> Action {
        match key {
            Key::Char(c) => self.insert(c),
            // 보이지 않는 글자가 섞인 채로 붙여 넣으면 `\x00` 모양으로 드러낸다. 문자열 안에서는 같은 뜻이다
            Key::Byte(byte) => text::escape(byte).chars().for_each(|c| self.insert(c)),
            Key::Enter => return Action::Submit(self.submit()),
            Key::Ctrl('C') => {
                let line = self.text();
                self.reset();
                return Action::Abandon(line);
            }
            Key::Ctrl('D') if self.chars.is_empty() => return Action::Quit,
            Key::Ctrl('L') => return Action::ClearScreen,
            Key::Tab => return Action::Complete,

            Key::Left | Key::Ctrl('B') => self.cursor = self.cursor.saturating_sub(1),
            Key::Right | Key::Ctrl('F') => self.cursor = self.chars.len().min(self.cursor + 1),
            Key::Home | Key::Ctrl('A') => self.cursor = 0,
            Key::End | Key::Ctrl('E') => self.cursor = self.chars.len(),
            Key::WordLeft | Key::Alt('b') => self.cursor = self.word_left(),
            Key::WordRight | Key::Alt('f') => self.cursor = self.word_right(),

            Key::Backspace | Key::Ctrl('H') => self.cut(self.cursor.saturating_sub(1), self.cursor),
            Key::Delete | Key::Ctrl('D') => {
                self.cut(self.cursor, self.chars.len().min(self.cursor + 1));
            }
            Key::AltBackspace => self.cut(self.word_left(), self.cursor),
            Key::Alt('d') => self.cut(self.cursor, self.word_right()),
            Key::Ctrl('W') => self.cut(self.space_left(), self.cursor),
            Key::Ctrl('U') => self.cut(0, self.cursor),
            Key::Ctrl('K') => self.cut(self.cursor, self.chars.len()),

            Key::Up | Key::Ctrl('P') => self.older(),
            Key::Down | Key::Ctrl('N') => self.newer(),
            _ => {}
        }
        Action::None
    }

    fn insert(&mut self, c: char) {
        self.chars.insert(self.cursor, c);
        self.cursor += 1;
    }

    fn submit(&mut self) -> String {
        let line = self.text();
        if !line.trim().is_empty() && self.past.last() != Some(&line) {
            self.past.push(line.clone());
        }
        self.reset();
        line
    }

    fn reset(&mut self) {
        self.chars.clear();
        self.cursor = 0;
        self.browsing = None;
    }

    fn cut(&mut self, from: usize, to: usize) {
        self.chars.drain(from..to);
        self.cursor = from;
    }

    fn word_left(&self) -> usize {
        let mut at = self.cursor;
        while at > 0 && !self.chars[at - 1].is_alphanumeric() {
            at -= 1;
        }
        while at > 0 && self.chars[at - 1].is_alphanumeric() {
            at -= 1;
        }
        at
    }

    fn word_right(&self) -> usize {
        let mut at = self.cursor;
        while at < self.chars.len() && !self.chars[at].is_alphanumeric() {
            at += 1;
        }
        while at < self.chars.len() && self.chars[at].is_alphanumeric() {
            at += 1;
        }
        at
    }

    fn space_left(&self) -> usize {
        let mut at = self.cursor;
        while at > 0 && self.chars[at - 1].is_whitespace() {
            at -= 1;
        }
        while at > 0 && !self.chars[at - 1].is_whitespace() {
            at -= 1;
        }
        at
    }

    fn older(&mut self) {
        let at = match self.browsing {
            None if self.past.is_empty() => return,
            None => {
                self.draft = self.chars.clone();
                self.past.len() - 1
            }
            Some(at) => at.saturating_sub(1),
        };
        self.browse(at);
    }

    fn newer(&mut self) {
        match self.browsing {
            None => {}
            Some(at) if at + 1 < self.past.len() => self.browse(at + 1),
            Some(_) => {
                self.chars = std::mem::take(&mut self.draft);
                self.cursor = self.chars.len();
                self.browsing = None;
            }
        }
    }

    fn browse(&mut self, at: usize) {
        self.browsing = Some(at);
        self.chars = self.past[at].chars().collect();
        self.cursor = self.chars.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(editor: &mut Editor, text: &str) {
        for c in text.chars() {
            assert_eq!(editor.press(Key::Char(c)), Action::None);
        }
    }

    fn press(editor: &mut Editor, keys: &[Key]) {
        for &key in keys {
            assert_eq!(editor.press(key), Action::None);
        }
    }

    #[test]
    fn editing_in_the_middle() {
        let mut editor = Editor::default();
        typed(&mut editor, "sen 'A'");
        press(
            &mut editor,
            &[Key::Home, Key::Right, Key::Right, Key::Right],
        );
        typed(&mut editor, "d");
        assert_eq!(editor.text(), "send 'A'");
        assert_eq!(editor.cursor(), 4);
        press(&mut editor, &[Key::Backspace, Key::Delete]);
        assert_eq!(editor.text(), "sen'A'");
        press(&mut editor, &[Key::Ctrl('K')]);
        assert_eq!(editor.text(), "sen");
        press(&mut editor, &[Key::Ctrl('U'), Key::Backspace, Key::Left]);
        assert_eq!(editor.text(), "");
    }

    #[test]
    fn invisible_bytes_are_spelled_out() {
        let mut editor = Editor::default();
        typed(&mut editor, "'a'");
        press(&mut editor, &[Key::Left, Key::Byte(0xc2), Key::Byte(0xa0)]);
        assert_eq!(editor.text(), r"'a\xc2\xa0'");
    }

    #[test]
    fn word_keys() {
        let mut editor = Editor::default();
        typed(&mut editor, "send pack 0x10");
        press(&mut editor, &[Key::WordLeft, Key::WordLeft]);
        assert_eq!(editor.cursor(), 5);
        press(&mut editor, &[Key::WordRight, Key::Ctrl('W')]);
        assert_eq!(editor.text(), "send  0x10");
        press(&mut editor, &[Key::End, Key::AltBackspace]);
        assert_eq!(editor.text(), "send  ");
    }

    #[test]
    fn past_lines_and_the_draft_come_back() {
        let mut editor = Editor::default();
        for line in ["run", "sl 1", "sl 1", " "] {
            typed(&mut editor, line);
            assert_eq!(editor.press(Key::Enter), Action::Submit(line.into()));
        }
        press(&mut editor, &[Key::Down]);
        typed(&mut editor, "dra");
        press(&mut editor, &[Key::Up]);
        assert_eq!(editor.text(), "sl 1");
        press(&mut editor, &[Key::Up, Key::Up]);
        assert_eq!(editor.text(), "run");
        press(&mut editor, &[Key::Down, Key::Down]);
        assert_eq!(editor.text(), "dra");
    }

    #[test]
    fn control_d_quits_only_on_an_empty_line() {
        let mut editor = Editor::default();
        typed(&mut editor, "ab");
        press(&mut editor, &[Key::Home, Key::Ctrl('D')]);
        assert_eq!(editor.text(), "b");
        assert_eq!(editor.press(Key::Ctrl('C')), Action::Abandon("b".into()));
        assert_eq!(editor.press(Key::Ctrl('D')), Action::Quit);
    }
}
