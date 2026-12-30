//! 화면 그리기. 프롬프트는 늘 맨 아랫줄에 두고, 다른 출력은 모두 그 위에 이어 붙인다.
//! Tab으로 고르는 목록만 프롬프트 아래에 둔다. 프롬프트의 일부라서 함께 지워진다.
//!
//! 바이너리 출력은 `name? `처럼 줄이 끝나지 않은 채 멈추곤 한다. 그 끝 위치(`col`)를 기억해 두었다가
//! 출력이 더 오면 프롬프트를 지우고 그 자리로 돌아가 이어 쓴다.

use std::io::{self, Write};

use crate::style::{self, Note, Style};
use crate::sys;
use crate::text;

/// 프롬프트 줄의 글자 하나.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cell {
    pub ch: char,
    pub style: Style,
}

struct Prompt {
    cells: Vec<Cell>,
    /// 프롬프트 아래에 보이는 줄들. 저마다 화면 폭보다 짧다
    menu: Vec<Vec<Cell>>,
    cursor: usize,
    /// 프롬프트의 첫 줄에서 커서가 있는 줄까지
    row: usize,
    /// 프롬프트가 시작하는 열. 출력 뒤에 이어 붙였으면 0보다 크다
    start: usize,
    /// 출력이 끝난 줄의 아랫줄에 그렸는가
    below: bool,
}

/// 터미널에 지금 적용된 색.
#[derive(PartialEq)]
enum Current {
    Own(Style),
    /// 바이너리가 정한 색. XIO는 무슨 색인지 모른다
    Binary,
}

pub struct Screen {
    cols: usize,
    color: bool,
    /// 모아 두었다가 `flush`에서 한 번에 쓴다. 나눠 쓰면 프롬프트가 깜빡인다
    frame: Vec<u8>,
    /// 프롬프트를 뺀 출력이 끝난 열. 화면 폭과 같으면 줄이 꽉 찬 상태다
    col: usize,
    /// 그 줄에 글자가 있는가. `\r`로 돌아가면 열이 0이어도 글자는 남아 있다
    line_used: bool,
    prompt: Option<Prompt>,
    current: Current,
}

impl Screen {
    pub fn new(cols: usize, color: bool) -> Self {
        Self {
            cols,
            color,
            frame: Vec::new(),
            col: 0,
            line_used: false,
            prompt: None,
            current: Current::Own(style::PLAIN),
        }
    }

    pub fn flush(&mut self) -> io::Result<()> {
        if self.frame.is_empty() {
            return Ok(());
        }
        let result = sys::write_all(sys::STDOUT, &self.frame);
        self.frame.clear();
        result
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn at_line_start(&self) -> bool {
        self.col == 0
    }

    // ----- 출력 ------------------------------------------------------------

    pub fn put(&mut self, style: Style, text: &str) {
        self.hide_prompt();
        self.set_style(style);
        text.chars().for_each(|c| self.push(c));
    }

    pub fn newline(&mut self) {
        self.hide_prompt();
        self.frame.extend(b"\r\n");
        self.col = 0;
        self.line_used = false;
    }

    /// 줄 중간이면 줄을 바꾼다.
    pub fn fresh_line(&mut self) {
        if self.col > 0 || self.line_used {
            self.set_style(style::PLAIN);
            self.newline();
        }
    }

    /// 프롬프트를 지우고, 출력이 줄 중간에서 끝났으면 줄을 바꾼다.
    pub fn end_line(&mut self) {
        self.hide_prompt();
        self.fresh_line();
    }

    pub fn note(&mut self, note: Note, text: &str) {
        let (mark, mark_style, text_style) = note.look();
        self.end_line();
        self.put(mark_style, mark);
        self.put(text_style, text);
        self.newline();
    }

    /// 다른 프로그램이 터미널을 쓰는 동안. 바이너리가 정한 색이 그 프로그램의 글자에 묻지 않게 한다.
    pub fn lend(&mut self) {
        self.set_style(style::PLAIN);
    }

    /// 다른 프로그램이 터미널을 쓰고 끝났다.
    ///
    /// 커서가 어디 있는지 모르므로, 한 줄을 채울 만큼 공백을 찍는다. 줄 맨 앞이었으면 그 줄에 머물고,
    /// 줄 중간이었으면 다음 줄로 넘어간다. zsh도 이렇게 한다.
    pub fn take_back(&mut self, cols: usize) {
        self.cols = cols;
        self.col = 0;
        self.line_used = false;
        self.current = Current::Binary;
        self.set_style(style::PLAIN);
        self.frame.resize(self.frame.len() + cols, b' ');
        self.frame.extend(b"\r\x1b[J");
    }

    /// 다음 탭 자리까지 띄운다.
    pub fn tab(&mut self) {
        for _ in 0..8 - self.col % 8 {
            self.push(' ');
        }
    }

    /// 이어서 `push_binary`로 쓸 바이너리의 색을 살린다.
    pub fn resume_binary(&mut self, sgr: &[u8]) {
        self.hide_prompt();
        if self.current != Current::Binary {
            self.set_style(style::PLAIN);
            self.frame.extend(sgr);
            self.current = Current::Binary;
        }
    }

    /// 바이너리가 색을 바꿨다. 지금 바이너리의 색으로 쓰는 중이 아니면 `resume_binary`가 나중에 살린다.
    pub fn binary_color(&mut self, sgr: &[u8]) {
        if self.current == Current::Binary {
            self.frame.extend(sgr);
        }
    }

    pub fn push_binary(&mut self, c: char) {
        self.push(c);
    }

    /// 화면 지우기나 커서 옮기기 같은 제어 시퀀스(`ESC [ …`)와 제어 문자를 그대로 내보내고 열을 맞춘다.
    pub fn control(&mut self, data: &[u8]) {
        let Some((last, rest)) = data.split_last() else {
            return;
        };
        self.hide_prompt();
        self.frame.extend(data);
        let params = rest.strip_prefix(b"\x1b[").unwrap_or_default();
        let number = |text: &[u8]| str::from_utf8(text).ok()?.parse::<usize>().ok();
        let first = number(params).unwrap_or(1).max(1);
        let right = self.cols.saturating_sub(1);
        match last {
            b'\r' => self.col = 0,
            0x08 | b'D' => self.col = self.col.saturating_sub(first),
            b'C' => self.col = (self.col + first).min(right),
            b'G' => self.col = (first - 1).min(right),
            b'H' | b'f' => {
                let column = params.split(|&b| b == b';').nth(1).and_then(number);
                self.col = (column.unwrap_or(1).max(1) - 1).min(right);
                self.line_used = false;
            }
            _ => {}
        }
    }

    pub fn clear(&mut self) {
        self.set_style(style::PLAIN);
        self.frame.extend(b"\x1b[H\x1b[2J");
        self.col = 0;
        self.line_used = false;
        self.prompt = None;
    }

    fn push(&mut self, c: char) {
        let width = text::width(c);
        if self.col + width > self.cols {
            self.col = 0;
        }
        self.col += width;
        self.line_used = true;
        self.push_char(c);
    }

    fn push_cells(&mut self, cells: &[Cell]) {
        for cell in cells {
            self.set_style(cell.style);
            self.push_char(cell.ch);
        }
        self.set_style(style::PLAIN);
    }

    fn push_char(&mut self, c: char) {
        self.frame.extend(c.encode_utf8(&mut [0; 4]).as_bytes());
    }

    fn set_style(&mut self, style: Style) {
        let style = if self.color { style } else { style::PLAIN };
        if self.current == Current::Own(style) {
            return;
        }
        let sgr = match style.0 {
            "" => "\x1b[0m".to_string(),
            code => format!("\x1b[0;{code}m"),
        };
        self.frame.extend(sgr.as_bytes());
        self.current = Current::Own(style);
    }

    // ----- 프롬프트 ----------------------------------------------------------

    /// `inline`이면 끝나지 않은 출력 줄에 이어서, 아니면 늘 새 줄에 그린다.
    pub fn show_prompt(
        &mut self,
        cells: Vec<Cell>,
        cursor: usize,
        inline: bool,
        menu: Vec<Vec<Cell>>,
    ) {
        if let Some(prompt) = &self.prompt
            && prompt.cursor == cursor
            && prompt.cells == cells
            && prompt.menu == menu
        {
            return;
        }
        self.hide_prompt();
        self.set_style(style::PLAIN);
        let start = if inline && self.col < self.cols {
            self.col
        } else {
            0
        };
        let below = start == 0 && (self.col > 0 || self.line_used);
        if below {
            self.frame.extend(b"\r\n");
        }
        self.push_cells(&cells);

        let (end_row, end_col) = self.position(&cells, cells.len(), start);
        if end_row > 0 && end_col == 0 {
            // 줄을 꽉 채우면 터미널은 다음 글자가 올 때까지 커서를 넘기지 않는다
            self.frame.extend(b"\r\n");
        }
        for line in &menu {
            self.frame.extend(b"\r\n");
            self.push_cells(line);
        }
        let (row, col) = self.position(&cells, cursor, start);
        self.frame.push(b'\r');
        self.move_cursor(menu.len() + end_row - row, 'A');
        self.move_cursor(col, 'C');
        self.prompt = Some(Prompt {
            cells,
            menu,
            cursor,
            row,
            start,
            below,
        });
    }

    /// 프롬프트 줄을 화면에 남기고 다음 줄로 간다.
    pub fn accept_prompt(&mut self) {
        let Some(prompt) = self.prompt.take() else {
            return;
        };
        let (end_row, end_col) = self.position(&prompt.cells, prompt.cells.len(), prompt.start);
        self.move_cursor(end_row - prompt.row, 'B');
        if end_row == 0 || end_col > 0 {
            self.frame.push(b'\n');
        }
        self.frame.push(b'\r');
        if !prompt.menu.is_empty() {
            self.frame.extend(b"\x1b[J");
        }
        self.col = 0;
        self.line_used = false;
    }

    /// 프롬프트를 지우고 커서를 출력이 끝난 자리로 되돌린다.
    fn hide_prompt(&mut self) {
        let Some(prompt) = self.prompt.take() else {
            return;
        };
        self.frame.push(b'\r');
        self.move_cursor(prompt.row, 'A');
        self.move_cursor(prompt.start, 'C');
        self.frame.extend(b"\x1b[J");
        if self.col >= self.cols {
            // 꽉 찬 줄에 이어 쓸 글자는 어차피 다음 줄, 곧 지금 자리로 온다
            self.col = 0;
            self.line_used = false;
        } else if prompt.below {
            self.move_cursor(1, 'A');
            self.move_cursor(self.col, 'C');
        }
    }

    pub fn resize(&mut self, cols: usize) {
        self.cols = cols;
        let Some(prompt) = self.prompt.take() else {
            return;
        };
        // 터미널이 줄을 새 폭에 맞춰 다시 접는다. 프롬프트는 어디로 갔는지 계산할 수 있지만,
        // 그 위의 출력은 알 수 없으므로 이어 쓰지 않고 새 줄에서 시작한다
        let start = prompt.start % cols;
        let (row, _) = self.position(&prompt.cells, prompt.cursor, start);
        self.col = 0;
        self.line_used = false;
        self.prompt = Some(Prompt {
            row,
            start,
            below: false,
            ..prompt
        });
        self.hide_prompt();
        if start > 0 {
            self.frame.extend(b"\r\n");
        }
    }

    fn move_cursor(&mut self, count: usize, direction: char) {
        if count > 0 {
            let _ = write!(self.frame, "\x1b[{count}{direction}");
        }
    }

    /// `start`열부터 쓸 때 `index`번째 글자가 놓이는 (줄, 열).
    fn position(&self, cells: &[Cell], index: usize, start: usize) -> (usize, usize) {
        let (mut row, mut col) = (0, start);
        for (i, cell) in cells.iter().enumerate() {
            let width = text::width(cell.ch);
            if col + width > self.cols {
                row += 1;
                col = 0;
            }
            if i == index {
                return (row, col);
            }
            col += width;
        }
        if col >= self.cols {
            (row + 1, 0)
        } else {
            (row, col)
        }
    }
}
