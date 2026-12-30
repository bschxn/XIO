//! 터미널이 보내는 바이트를 키로 바꾼다.

use crate::text;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    /// UTF-8이 아닌 바이트
    Byte(u8),
    /// `Ctrl('C')`처럼 대문자
    Ctrl(char),
    Alt(char),
    Enter,
    Tab,
    /// Shift+Tab
    BackTab,
    Escape,
    Backspace,
    AltBackspace,
    Delete,
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    Home,
    End,
    Unknown,
}

impl Key {
    /// 터미널이 이 키에 보내는 바이트. 여러 바이트를 보내는 키는 없다.
    pub fn control_byte(self) -> Option<u8> {
        match self {
            Self::Byte(byte) => Some(byte),
            Self::Ctrl(c) => Some(c as u8 & 0x1f),
            Self::Enter => Some(b'\r'),
            Self::Tab => Some(b'\t'),
            Self::Escape => Some(0x1b),
            Self::Backspace => Some(0x7f),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct KeyReader {
    /// 아직 끝나지 않은 글자나 시퀀스
    held: Vec<u8>,
}

impl KeyReader {
    pub fn read(&mut self, input: &[u8]) -> Vec<Key> {
        let mut data = std::mem::take(&mut self.held);
        data.extend(input);
        let mut rest = &data[..];
        let mut keys = Vec::new();
        while !rest.is_empty() {
            let Some((key, len)) = parse(rest) else {
                self.held = rest.into();
                break;
            };
            keys.push(key);
            rest = &rest[len..];
        }
        keys
    }
}

fn parse(data: &[u8]) -> Option<(Key, usize)> {
    let key = match data[0] {
        b'\r' | b'\n' => Key::Enter,
        b'\t' => Key::Tab,
        0x7f => Key::Backspace,
        0x1b => return parse_escape(data),
        byte @ 0..=0x1f => Key::Ctrl((byte | 0x40) as char),
        _ => {
            return match text::decode(data) {
                (text::Decoded::Char(c), len) => Some((Key::Char(c), len)),
                (text::Decoded::Byte(byte), len) => Some((Key::Byte(byte), len)),
                (text::Decoded::Incomplete, _) => None,
            };
        }
    };
    Some((key, 1))
}

fn parse_escape(data: &[u8]) -> Option<(Key, usize)> {
    match data.get(1) {
        // 터미널은 시퀀스를 한 번에 보내므로 ESC만 왔으면 ESC 키를 누른 것이다
        None | Some(0x1b) => Some((Key::Escape, 1)),
        Some(b'[') => {
            let end = 2 + data[2..].iter().position(|b| (0x40..=0x7e).contains(b))?;
            Some((csi(&data[2..end], data[end]), end + 1))
        }
        Some(b'O') if data.len() > 2 => Some((csi(&[], data[2]), 3)),
        Some(0x7f) => Some((Key::AltBackspace, 2)),
        Some(&byte) if byte.is_ascii_graphic() => Some((Key::Alt(byte as char), 2)),
        Some(_) => Some((Key::Unknown, 2)),
    }
}

fn csi(params: &[u8], end: u8) -> Key {
    // 1;3은 Alt, 1;5는 Ctrl과 함께 누른 것
    let word = params.ends_with(b";5") || params.ends_with(b";3");
    match (end, params) {
        (b'A', _) => Key::Up,
        (b'B', _) => Key::Down,
        (b'C', _) if word => Key::WordRight,
        (b'D', _) if word => Key::WordLeft,
        (b'C', _) => Key::Right,
        (b'D', _) => Key::Left,
        (b'H', _) | (b'~', b"1" | b"7") => Key::Home,
        (b'Z', _) => Key::BackTab,
        (b'F', _) | (b'~', b"4" | b"8") => Key::End,
        (b'~', b"3") => Key::Delete,
        _ => Key::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(input: &[u8]) -> Vec<Key> {
        KeyReader::default().read(input)
    }

    #[test]
    fn plain_and_control_keys() {
        assert_eq!(
            read(b"a\x03\r\x7f\t\0"),
            [
                Key::Char('a'),
                Key::Ctrl('C'),
                Key::Enter,
                Key::Backspace,
                Key::Tab,
                Key::Ctrl('@')
            ]
        );
        assert_eq!(read(b"\xff"), [Key::Byte(0xff)]);
    }

    #[test]
    fn arrows_and_editing_keys() {
        assert_eq!(
            read(b"\x1b[A\x1bOB\x1b[1;5C\x1b[D\x1b[3~\x1b[H\x1b[4~\x1bb\x1b\x7f\x1b[15~\x1b[Zx"),
            [
                Key::Up,
                Key::Down,
                Key::WordRight,
                Key::Left,
                Key::Delete,
                Key::Home,
                Key::End,
                Key::Alt('b'),
                Key::AltBackspace,
                Key::Unknown,
                Key::BackTab,
                Key::Char('x')
            ]
        );
        assert_eq!(read(b"\x1b"), [Key::Escape]);
    }

    #[test]
    fn a_character_split_between_reads() {
        let mut reader = KeyReader::default();
        let bytes = "한".as_bytes();
        assert_eq!(reader.read(&bytes[..1]), []);
        assert_eq!(reader.read(&bytes[1..]), [Key::Char('한')]);
    }

    #[test]
    fn control_bytes_round_trip() {
        for byte in (0..0x20).chain([0x7f, 0xff]) {
            let expected = if byte == b'\n' { b'\r' } else { byte };
            assert_eq!(read(&[byte])[0].control_byte(), Some(expected), "{byte:#x}");
        }
    }
}
