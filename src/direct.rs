//! 직접 모드에서 치는 한 줄.
//!
//! 바이너리의 입력은 터미널이 아니라서 친 글자를 화면에 보이고 Backspace로 지우는 일이 저절로 되지 않는다.
//! 평소에 터미널이 하던 만큼을 여기서 대신한다.

use crate::keys::Key;
use crate::text;

#[derive(Default)]
pub struct DirectLine {
    typed: Vec<Typed>,
    /// Ctrl+V를 눌렀다. 다음 키는 뜻을 따지지 않고 그대로 친다
    literal: bool,
}

struct Typed {
    bytes: Vec<u8>,
    /// 화면에 보이는 모양
    shown: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Send(Vec<u8>),
    /// Ctrl+C: `xio>`로 돌아간다
    Leave,
    /// Ctrl+V Ctrl+C: 바이너리에 Ctrl+C를 보낸다
    Interrupt,
    /// 빈 줄에서 Ctrl+D: 입력을 끝낸다
    EndInput,
}

impl DirectLine {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// 화면에 보일 글자.
    pub fn text(&self) -> String {
        self.typed.iter().map(|typed| &*typed.shown).collect()
    }

    pub fn press(&mut self, key: Key) -> Action {
        if std::mem::take(&mut self.literal) {
            if key == Key::Ctrl('C') {
                self.typed.clear();
                return Action::Interrupt;
            }
            self.type_key(key);
            return Action::None;
        }
        match key {
            Key::Enter => {
                let mut data = self.take();
                data.push(b'\n');
                return Action::Send(data);
            }
            Key::Ctrl('C') => {
                self.typed.clear();
                return Action::Leave;
            }
            Key::Ctrl('D') if self.typed.is_empty() => return Action::EndInput,
            // 줄바꿈 없이 지금까지 친 것만 보낸다
            Key::Ctrl('D') => return Action::Send(self.take()),
            Key::Ctrl('V') => self.literal = true,
            Key::Backspace | Key::Ctrl('H') => {
                self.erase();
            }
            Key::Ctrl('U') => while self.erase().is_some() {},
            Key::Ctrl('W') => {
                while self.ends_with_space() == Some(true) {
                    self.erase();
                }
                while self.ends_with_space() == Some(false) {
                    self.erase();
                }
            }
            _ => self.type_key(key),
        }
        Action::None
    }

    fn type_key(&mut self, key: Key) {
        let (bytes, shown) = match (key, key.control_byte()) {
            (Key::Char(c), _) => (c.to_string().into_bytes(), c.to_string()),
            (Key::Byte(byte), _) => (vec![byte], text::escape(byte)),
            // 터미널이 제어 문자를 보여 주는 모양: 0x01은 ^A, 0x7f는 ^?
            (_, Some(byte)) => (vec![byte], format!("^{}", (byte ^ 0x40) as char)),
            // 화살표처럼 줄 편집에 쓰는 키는 바이너리에 보낼 글자가 없다
            _ => return,
        };
        self.typed.push(Typed { bytes, shown });
    }

    fn erase(&mut self) -> Option<()> {
        self.typed.pop().map(drop)
    }

    fn ends_with_space(&self) -> Option<bool> {
        self.typed.last().map(|typed| typed.bytes == b" ")
    }

    fn take(&mut self) -> Vec<u8> {
        let typed = std::mem::take(&mut self.typed);
        typed.into_iter().flat_map(|typed| typed.bytes).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press_all(keys: &[Key]) -> Action {
        let mut line = DirectLine::default();
        let (last, before) = keys.split_last().unwrap();
        for &key in before {
            assert_eq!(line.press(key), Action::None);
        }
        line.press(*last)
    }

    fn sent(data: &[u8]) -> Action {
        Action::Send(data.into())
    }

    #[test]
    fn a_line_with_corrections() {
        use Key::{Backspace, Char, Ctrl, Enter};
        assert_eq!(press_all(&[Char('a'), Enter]), sent(b"a\n"));
        assert_eq!(press_all(&[Enter]), sent(b"\n"));
        assert_eq!(
            press_all(&[Char('a'), Char('한'), Backspace, Char('b'), Enter]),
            sent(b"ab\n")
        );
        assert_eq!(
            press_all(&[Char('a'), Char(' '), Char('b'), Char(' '), Ctrl('W'), Enter]),
            sent(b"a \n")
        );
        assert_eq!(
            press_all(&[Char('a'), Ctrl('U'), Backspace, Enter]),
            sent(b"\n")
        );
    }

    #[test]
    fn control_keys_are_bytes_unless_they_mean_something() {
        use Key::{Char, Ctrl, Enter, Escape, Up};
        assert_eq!(press_all(&[Ctrl('A'), Up, Enter]), sent(b"\x01\n"));
        assert_eq!(press_all(&[Ctrl('V'), Ctrl('D'), Enter]), sent(b"\x04\n"));
        assert_eq!(press_all(&[Ctrl('V'), Escape, Enter]), sent(b"\x1b\n"));
        assert_eq!(press_all(&[Ctrl('C')]), Action::Leave);
        assert_eq!(press_all(&[Ctrl('V'), Ctrl('C')]), Action::Interrupt);
        assert_eq!(press_all(&[Ctrl('D')]), Action::EndInput);
        assert_eq!(press_all(&[Char('a'), Ctrl('D')]), sent(b"a"));
    }
}
