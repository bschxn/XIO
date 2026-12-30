//! 바이너리 출력과 값을 화면에 보이는 방식. `set raw`와 `set lineno`가 여기서 적용된다.

use crate::expr::{Value, with_radix};
use crate::history;
use crate::screen::Screen;
use crate::style::{self, Style};
use crate::text::{self, Piece, Sgr};

/// hex로 보일 때 한 줄에 놓는 바이트 수
const HEX_ROW: usize = 16;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HexStyle {
    /// `-e`: 순서를 뒤집는다. 바이너리 출력은 줄마다 따로 뒤집는다
    pub reverse: bool,
    /// `-p`: 공백 없이 붙인다
    pub plain: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Settings {
    pub raw: Option<HexStyle>,
    pub lineno: bool,
}

// ---------------------------------------------------------------------------
// 실시간 출력
// ---------------------------------------------------------------------------

/// 바이너리 출력을 오는 대로 화면에 옮긴다.
pub struct View {
    /// 지금 줄의 번호. 히스토리 칸마다 1부터 센다
    line: usize,
    /// 지금 줄에서 이미 보인 바이트 수
    shown: usize,
    /// 더 와야 어떻게 보일지 정할 수 있는 바이트. 잘린 한글이나 색 지정, 뒤집을 줄의 앞부분
    held: Vec<u8>,
    /// 바로 앞에 보인 바이트
    previous: u8,
    /// 바이너리가 켜 둔 색. 프롬프트를 그리느라 끊긴 색을 되살릴 때 쓴다
    sgr: Vec<u8>,
}

impl View {
    pub fn new() -> Self {
        Self {
            line: 1,
            shown: 0,
            held: Vec::new(),
            previous: b'\n',
            sgr: Vec::new(),
        }
    }

    /// 새 히스토리 칸이 시작됐다.
    pub fn start_entry(&mut self) {
        self.line = 1;
        self.shown = 0;
    }

    /// 지금 줄을 처음부터 다시 보일 참이다.
    pub fn restart_line(&mut self) {
        self.shown = 0;
    }

    /// 바이너리를 새로 실행했다.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// 들고 있는 바이트가 있다. 한동안 더 오지 않으면 `flush`를 불러야 한다.
    pub fn is_waiting(&self) -> bool {
        !self.held.is_empty()
    }

    /// `direct`는 직접 모드인가. 그때는 화면 지우기 같은 제어가 터미널에서처럼 동작한다.
    pub fn feed(&mut self, data: &[u8], settings: Settings, direct: bool, screen: &mut Screen) {
        self.held.extend(data);
        self.show(false, settings, direct, screen);
    }

    /// 들고 있던 바이트를 더 기다리지 않고 보인다.
    pub fn flush(&mut self, settings: Settings, direct: bool, screen: &mut Screen) {
        self.show(true, settings, direct, screen);
    }

    fn show(&mut self, last: bool, settings: Settings, direct: bool, screen: &mut Screen) {
        let data = std::mem::take(&mut self.held);
        let rest = match settings.raw {
            Some(hex) => self.show_hex(&data, last, hex, settings, screen),
            None => self.show_text(&data, last, settings, direct, screen),
        };
        self.held.extend(rest);
    }

    /// 보이지 않는 바이트를 `\x00`으로 드러낸다. 남긴 바이트를 돌려준다.
    fn show_text<'a>(
        &mut self,
        mut data: &'a [u8],
        last: bool,
        settings: Settings,
        direct: bool,
        screen: &mut Screen,
    ) -> &'a [u8] {
        while !data.is_empty() {
            match text::leading_sgr(data) {
                Sgr::Complete(len) => {
                    self.set_color(&data[..len], screen);
                    self.previous = b'm';
                    data = &data[len..];
                    continue;
                }
                Sgr::Incomplete if !last => return data,
                _ => {}
            }
            // 줄 끝의 \r\n은 줄바꿈 하나로 본다
            match data {
                [b'\r'] if !last => return data,
                [b'\r', b'\n', ..] => data = &data[1..],
                _ => {}
            }
            if direct {
                let len = match data {
                    [b'\r' | 0x07 | 0x08, ..] => 1,
                    _ => match text::leading_csi(data) {
                        Sgr::Complete(len) => len,
                        Sgr::Incomplete if !last => return data,
                        _ => 0,
                    },
                };
                if len > 0 {
                    screen.control(&data[..len]);
                    self.previous = b'\r';
                    data = &data[len..];
                    continue;
                }
            }
            let (piece, len) = text::next_piece(data, self.previous, last);
            if piece == Piece::Incomplete {
                return data;
            }
            if screen.at_line_start() {
                margin(settings, (self.shown == 0).then_some(self.line), screen);
            }
            self.shown += len;
            match piece {
                Piece::Binary(b"\n") => self.end_line(screen),
                Piece::Binary(b"\t") => {
                    screen.resume_binary(&self.sgr);
                    screen.tab();
                }
                Piece::Binary(bytes) => put_escaped(bytes, screen),
                Piece::Text(text) => {
                    for c in text.chars() {
                        if text::is_visible(c) {
                            screen.resume_binary(&self.sgr);
                            screen.push_binary(c);
                        } else {
                            put_escaped(c.encode_utf8(&mut [0; 4]).as_bytes(), screen);
                        }
                    }
                }
                Piece::Incomplete => {}
            }
            self.previous = data[len - 1];
            data = &data[len..];
        }
        data
    }

    fn show_hex<'a>(
        &mut self,
        data: &'a [u8],
        last: bool,
        hex: HexStyle,
        settings: Settings,
        screen: &mut Screen,
    ) -> &'a [u8] {
        for line in data.split_inclusive(|&b| b == b'\n') {
            let ended = line.ends_with(b"\n");
            if hex.reverse && !ended && !last {
                return line;
            }
            for byte in in_order(line, hex) {
                put_hex(byte, self.shown, hex, screen, |screen, first| {
                    margin(settings, first.then_some(self.line), screen);
                });
                self.shown += 1;
            }
            if ended {
                self.end_line(screen);
            }
        }
        &[]
    }

    fn end_line(&mut self, screen: &mut Screen) {
        screen.newline();
        self.line += 1;
        self.shown = 0;
    }

    fn set_color(&mut self, sgr: &[u8], screen: &mut Screen) {
        if matches!(sgr, b"\x1b[m" | b"\x1b[0m") || self.sgr.len() > 256 {
            self.sgr.clear();
        }
        self.sgr.extend(sgr);
        screen.binary_color(sgr);
    }
}

/// 줄 번호. 앞줄에서 이어지는 줄이면 번호 자리를 비워 둔다.
fn margin(settings: Settings, line: Option<usize>, screen: &mut Screen) {
    if settings.lineno {
        let number = line.map_or(String::new(), |n| n.to_string());
        screen.put(style::DIM, &format!("{number:>3} │ "));
    }
}

/// hex로 보일 순서. 뒤집을 때는 줄바꿈까지 빠짐없이 뒤집는다.
fn in_order(data: &[u8], hex: HexStyle) -> Vec<u8> {
    let mut data = data.to_vec();
    if hex.reverse {
        data.reverse();
    }
    data
}

/// hex 한 바이트. `index`는 이 줄에서 몇 번째 바이트인가. `margin`은 화면 줄의 맨 앞에서 부른다.
fn put_hex(
    byte: u8,
    index: usize,
    hex: HexStyle,
    screen: &mut Screen,
    margin: impl Fn(&mut Screen, bool),
) {
    if !hex.plain && index > 0 && index.is_multiple_of(HEX_ROW) {
        screen.fresh_line();
    }
    if screen.at_line_start() {
        margin(screen, index == 0);
    } else if !hex.plain {
        // 8바이트마다 틈을 두면 주소 하나씩 끊어 읽기 좋다
        let wide = index.is_multiple_of(HEX_ROW / 2);
        screen.put(style::PLAIN, if wide { "  " } else { " " });
    }
    screen.put(byte_style(byte), &format!("{byte:02x}"));
}

fn byte_style(byte: u8) -> Style {
    match byte {
        0 => style::DIM,
        b' '..=b'~' => style::PLAIN,
        _ => style::ESCAPE,
    }
}

// ---------------------------------------------------------------------------
// 값
// ---------------------------------------------------------------------------

/// `print`. 숫자는 10진수와 16진수를 함께, 문자열은 보이지 않는 바이트를 드러내서 보인다.
pub fn print_value(value: &Value, settings: Settings, screen: &mut Screen) {
    match value {
        Value::Int { value, .. } => {
            print_integer(*value, screen);
            screen.newline();
        }
        Value::Float(value) => {
            screen.put(style::NUMBER, &value.to_string());
            screen.newline();
        }
        Value::Bytes { data, .. } if data.is_empty() => print_empty(screen),
        Value::Bytes { data, first_line } => {
            for (i, line) in history::lines(data).into_iter().enumerate() {
                if let Some(first) = first_line {
                    margin(settings, Some(first + i), screen);
                }
                print_text(line, screen);
                screen.newline();
            }
        }
    }
}

pub fn print_integer(value: i128, screen: &mut Screen) {
    screen.put(style::NUMBER, &value.to_string());
    screen.put(style::OPTION, &format!(" ({})", with_radix(value, 16)));
}

pub fn print_text(data: &[u8], screen: &mut Screen) {
    for (style, text) in text_pieces(data) {
        screen.put(style, &text);
    }
}

/// 보이는 글자와, `\x00`처럼 풀어 쓴 바이트를 색이 바뀌는 데서 끊은 것.
pub fn text_pieces(mut data: &[u8]) -> Vec<(Style, String)> {
    let mut pieces: Vec<(Style, String)> = Vec::new();
    let mut put = |style, text: &str| match pieces.last_mut() {
        Some((last, all)) if *last == style => all.push_str(text),
        _ => pieces.push((style, text.into())),
    };
    let escape = |bytes: &[u8]| bytes.iter().map(|&b| text::escape(b)).collect::<String>();
    let mut previous = b'\n';
    while !data.is_empty() {
        let (piece, len) = text::next_piece(data, previous, true);
        match piece {
            Piece::Text(text) => {
                for c in text.chars() {
                    let mut buf = [0; 4];
                    let char = c.encode_utf8(&mut buf);
                    if text::is_visible(c) {
                        put(style::TEXT, char);
                    } else {
                        put(style::ESCAPE, &escape(char.as_bytes()));
                    }
                }
            }
            _ => put(style::ESCAPE, &escape(&data[..len])),
        }
        previous = data[len - 1];
        data = &data[len..];
    }
    pieces
}

fn put_escaped(bytes: &[u8], screen: &mut Screen) {
    for &byte in bytes {
        screen.put(style::ESCAPE, &text::escape(byte));
    }
}

/// `raw`. 값을 `send`가 보낼 바이트 그대로 보인다.
pub fn print_hex(value: Value, hex: HexStyle, settings: Settings, screen: &mut Screen) {
    let first_line = match value {
        Value::Bytes { first_line, .. } => first_line,
        _ => None,
    };
    let data = value.into_bytes();
    if data.is_empty() {
        return print_empty(screen);
    }
    // 히스토리에서 온 줄이면 화면에서 본 줄과 맞춘다. 아니면 0x0a도 줄바꿈이 아니라 값의 일부다
    let rows: Vec<&[u8]> = match first_line {
        Some(_) => data.split_inclusive(|&b| b == b'\n').collect(),
        None => vec![&data],
    };
    for (i, row) in rows.into_iter().enumerate() {
        for (index, byte) in in_order(row, hex).into_iter().enumerate() {
            put_hex(byte, index, hex, screen, |screen, first| {
                if let Some(line) = first_line {
                    margin(settings, first.then_some(line + i), screen);
                }
            });
        }
        screen.newline();
    }
}

fn print_empty(screen: &mut Screen) {
    screen.put(style::DIM, "(empty)");
    screen.newline();
}
