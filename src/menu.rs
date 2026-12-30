//! Tab으로 고르는 후보 목록. 치는 줄 아래에 있다가 고르고 나면 사라진다. zsh의 `menu select`를 따른다.
//!
//! 첫 Tab은 보여 주기만 하고, 두 번째 Tab부터 하나씩 고른다. 고르고 있는 것은 줄에도 바로 적힌다.

use crate::complete::Choice;
use crate::editor::Editor;
use crate::keys::Key;
use crate::screen::Cell;
use crate::style;
use crate::text;

/// 이름 사이의 틈
const GAP: usize = 2;

pub struct Menu {
    choices: Vec<Choice>,
    /// 이름마다의 폭. 수천 개일 수 있어 한 번만 잰다
    name_widths: Vec<usize>,
    selected: Option<usize>,
    /// 고르기 전에 치던 낱말
    typed: String,
    /// 커서 앞에 적힌 낱말의 글자 수
    written: usize,
    /// 목록을 본 뒤 줄을 고쳤다. 다음 Tab은 후보를 새로 찾는다
    stale: bool,
}

/// 목록을 그릴 자리.
#[derive(Debug, Clone, Copy)]
pub struct Room {
    pub cols: usize,
    pub rows: usize,
}

/// 키를 누른 결과.
#[derive(Debug, PartialEq, Eq)]
pub struct Reaction {
    /// 목록이 키를 썼다. 아니면 줄에 넘겨야 한다
    pub used: bool,
    /// 목록이 아직 열려 있다
    pub open: bool,
}

/// 한 번에 보이는 후보. 위에서 아래로 놓고, 다 차면 오른쪽으로 간다.
#[derive(Debug, PartialEq, Eq)]
struct Page {
    start: usize,
    end: usize,
    rows: usize,
    /// 열마다 차지하는 폭
    widths: Vec<usize>,
}

impl Menu {
    /// 고르면 커서 앞의 `count`글자를 바꾼다.
    pub fn new(choices: Vec<Choice>, count: usize, editor: &Editor) -> Self {
        let before = editor.before();
        let kept = before.chars().count() - count;
        let name_widths = choices.iter().map(|choice| text::text_width(&choice.name));
        Self {
            name_widths: name_widths.collect(),
            choices,
            selected: None,
            typed: before.chars().skip(kept).collect(),
            written: count,
            stale: false,
        }
    }

    pub fn press(&mut self, key: Key, room: Room, editor: &mut Editor) -> Reaction {
        let used = |open| Reaction { used: true, open };
        let pass = |open| Reaction { used: false, open };
        let last = self.choices.len() - 1;
        let page = self.page(room);
        let next = match (key, self.selected) {
            (Key::Tab | Key::BackTab, None) if self.stale => return pass(false),
            (Key::Tab, None) => 0,
            (Key::BackTab, None) => last,
            // 치는 동안 보고 칠 수 있게 남겨 둔다
            (Key::Char(_) | Key::Byte(_) | Key::Backspace, None) => {
                self.stale = true;
                return pass(true);
            }
            (Key::Escape, None) => return used(false),
            (_, None) => return pass(false),

            (Key::Tab | Key::Down | Key::Ctrl('N'), Some(at)) => (at + 1) % (last + 1),
            (Key::BackTab | Key::Up | Key::Ctrl('P'), Some(at)) => {
                at.checked_sub(1).unwrap_or(last)
            }
            (Key::Right, Some(at)) if at + page.rows < page.end => at + page.rows,
            (Key::Right, Some(_)) if page.end <= last => page.end,
            (Key::Left, Some(at)) if at >= page.start + page.rows => at - page.rows,
            (Key::Left, Some(_)) if page.start > 0 => page.start - 1,
            (Key::Left | Key::Right, Some(_)) => return used(true),
            (Key::Enter, Some(at)) => {
                if self.choices[at].spaced {
                    editor.replace_before(0, " ");
                }
                return used(false);
            }
            (Key::Escape, Some(_)) => {
                editor.replace_before(self.written, &self.typed);
                return used(false);
            }
            // 폴더를 고르고 있으면 이름 끝에 이미 `/`가 있다
            (Key::Char('/'), Some(at)) if self.choices[at].text.ends_with('/') => {
                return used(false);
            }
            (_, Some(_)) => return pass(false),
        };
        let text = &self.choices[next].text;
        editor.replace_before(self.written, text);
        self.written = text.chars().count();
        self.selected = Some(next);
        used(true)
    }

    fn page(&self, room: Room) -> Page {
        let count = self.choices.len();
        // 열이 많을수록 줄이 적다. 다 들어가는 가장 납작한 모양을 고른다
        let whole = (1..=room.cols).rev().find_map(|columns| {
            let rows = count.div_ceil(columns);
            let widths = (rows <= room.rows).then(|| self.widths(0, count, rows, room.cols))??;
            Some(Page {
                start: 0,
                end: count,
                rows,
                widths,
            })
        });
        // 안 되면 쪽을 나누고, 한 줄은 어디쯤 보고 있는지 알리는 데 쓴다
        whole.unwrap_or_else(|| {
            let rows = room.rows.saturating_sub(1).max(1);
            let mut page = self.page_from(0, rows, room.cols);
            while self.selected.is_some_and(|at| at >= page.end) {
                page = self.page_from(page.end, rows, room.cols);
            }
            page
        })
    }

    fn page_from(&self, start: usize, rows: usize, cols: usize) -> Page {
        let (end, widths) = (2..=cols)
            .rev()
            .find_map(|columns| {
                let end = self.choices.len().min(start + rows * columns);
                Some((end, self.widths(start, end, rows, cols)?))
            })
            // 한 열로도 넘치는 이름은 잘라서 보인다
            .unwrap_or((self.choices.len().min(start + rows), vec![cols]));
        Page {
            start,
            end,
            rows: rows.min(end - start),
            widths,
        }
    }

    /// `rows`줄씩 끊은 열마다의 폭. 화면을 넘으면 `None`. 한 열뿐이면 잘라서 보이므로 넘지 않는다.
    fn widths(&self, start: usize, end: usize, rows: usize, cols: usize) -> Option<Vec<usize>> {
        let columns = self.name_widths[start..end].chunks(rows);
        let only = columns.len() == 1;
        let mut left = cols + GAP - 1;
        columns
            .map(|names| {
                let width = names.iter().max().unwrap_or(&0) + GAP;
                left = match left.checked_sub(width) {
                    None if only => 0,
                    left => left?,
                };
                Some(width)
            })
            .collect()
    }

    /// 화면에 그릴 줄들.
    pub fn lines(&self, room: Room) -> Vec<Vec<Cell>> {
        if room.rows == 0 {
            return Vec::new();
        }
        let page = self.page(room);
        let mut lines: Vec<Vec<Cell>> = (page.start..page.start + page.rows)
            .map(|first| {
                let choices = (first..page.end).step_by(page.rows);
                self.line(choices.zip(&page.widths), room.cols)
            })
            .collect();
        let count = self.choices.len();
        if page.end - page.start < count && room.rows > 1 {
            let text = format!("{}-{} of {count}", page.start + 1, page.end);
            lines.push(cells(&text, style::DIM, room.cols));
        }
        lines
    }

    fn line<'a>(
        &self,
        choices: impl Iterator<Item = (usize, &'a usize)>,
        cols: usize,
    ) -> Vec<Cell> {
        let mut line = Vec::new();
        let mut gap = 0;
        for (at, width) in choices {
            let choice = &self.choices[at];
            let style = if self.selected == Some(at) {
                style::SELECTED
            } else {
                choice.style
            };
            line.extend(cells(&" ".repeat(gap), style::PLAIN, cols));
            line.extend(cells(&choice.name, style, cols));
            gap = width.saturating_sub(self.name_widths[at]);
        }
        line
    }
}

/// 화면 폭보다 긴 글은 자른다.
fn cells(text: &str, style: style::Style, cols: usize) -> Vec<Cell> {
    let mut width = 0;
    text.chars()
        .take_while(|&c| {
            width += text::width(c);
            width < cols
        })
        .map(|ch| Cell { ch, style })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOM: Room = Room { cols: 20, rows: 5 };

    fn open(line: &str, count: usize, names: &[&str]) -> (Menu, Editor) {
        let mut editor = Editor::default();
        line.chars().for_each(|c| {
            editor.press(Key::Char(c));
        });
        let choices = names.iter().map(|&name| Choice {
            style: style::PLAIN,
            name: name.into(),
            text: name.into(),
            spaced: !name.ends_with('/'),
        });
        (Menu::new(choices.collect(), count, &editor), editor)
    }

    /// 고르고 있는 것은 `[ ]`로 감싼다.
    fn shown(menu: &Menu, room: Room) -> String {
        let lines = menu.lines(room).into_iter().map(|line| {
            let mut text = String::new();
            let mut selected = false;
            for cell in line {
                if (cell.style == style::SELECTED) != selected {
                    text.push(if selected { ']' } else { '[' });
                    selected = !selected;
                }
                text.push(cell.ch);
            }
            text + if selected { "]" } else { "" }
        });
        lines.collect::<Vec<_>>().join("\n")
    }

    const USED: Reaction = Reaction {
        used: true,
        open: true,
    };
    const DONE: Reaction = Reaction {
        used: true,
        open: false,
    };
    const LEFT: Reaction = Reaction {
        used: false,
        open: false,
    };

    #[test]
    fn tab_walks_and_enter_accepts() {
        let (mut menu, mut editor) = open("file ", 0, &["src/", "vuln", "vuln.c"]);
        assert_eq!(shown(&menu, ROOM), "src/  vuln  vuln.c");
        let mut press = |key| (menu.press(key, ROOM, &mut editor), editor.text());
        assert_eq!(press(Key::Tab), (USED, "file src/".into()));
        assert_eq!(press(Key::Tab), (USED, "file vuln".into()));
        assert_eq!(press(Key::Tab), (USED, "file vuln.c".into()));
        assert_eq!(press(Key::Tab), (USED, "file src/".into()));
        assert_eq!(press(Key::BackTab), (USED, "file vuln.c".into()));
        assert_eq!(press(Key::Enter), (DONE, "file vuln.c ".into()));
        // 폴더 뒤에는 그 안의 이름이 온다
        press(Key::Tab);
        assert_eq!(shown(&menu, ROOM), "[src/]  vuln  vuln.c");
    }

    #[test]
    fn folders_are_entered() {
        for key in [Key::Enter, Key::Char('/')] {
            let (mut menu, mut editor) = open("file ", 0, &["src/", "vuln"]);
            menu.press(Key::Tab, ROOM, &mut editor);
            assert_eq!(menu.press(key, ROOM, &mut editor), DONE);
            assert_eq!(editor.text(), "file src/");
        }
    }

    #[test]
    fn arrows_move_over_the_grid() {
        let (mut menu, mut editor) = open("", 0, &["a", "b", "c", "d", "e"]);
        let room = Room { cols: 8, rows: 5 };
        assert_eq!(shown(&menu, room), "a  c  e\nb  d");
        // 고르기 전의 화살표는 줄을 위한 것이다
        assert_eq!(menu.press(Key::Up, room, &mut editor), LEFT);
        menu.press(Key::Tab, room, &mut editor);
        for (key, text) in [
            (Key::Right, "c"),
            (Key::Down, "d"),
            (Key::Right, "d"),
            (Key::Left, "b"),
            (Key::Left, "b"),
            (Key::Up, "a"),
            (Key::Up, "e"),
        ] {
            assert_eq!(menu.press(key, room, &mut editor), USED);
            assert_eq!(editor.text(), text, "{key:?}");
        }
        assert_eq!(shown(&menu, room), "a  c  [e]\nb  d");
    }

    #[test]
    fn escape_brings_the_typed_word_back() {
        let (mut menu, mut editor) = open("s $p", 2, &["$pay", "$payload"]);
        menu.press(Key::Tab, ROOM, &mut editor);
        menu.press(Key::Tab, ROOM, &mut editor);
        assert_eq!(editor.text(), "s $payload");
        assert_eq!(menu.press(Key::Escape, ROOM, &mut editor), DONE);
        assert_eq!(editor.text(), "s $p");
    }

    #[test]
    fn typing_keeps_the_list_until_the_next_tab() {
        let (mut menu, mut editor) = open("se", 2, &["send", "set"]);
        let kept = Reaction {
            used: false,
            open: true,
        };
        assert_eq!(menu.press(Key::Char('t'), ROOM, &mut editor), kept);
        assert_eq!(menu.press(Key::Tab, ROOM, &mut editor), LEFT);
        // 고르는 중에 치면 고른 것 뒤에 이어진다
        let (mut menu, mut editor) = open("se", 2, &["send", "set"]);
        menu.press(Key::Tab, ROOM, &mut editor);
        assert_eq!(menu.press(Key::Char(' '), ROOM, &mut editor), LEFT);
        assert_eq!(editor.text(), "send");
    }

    #[test]
    fn long_lists_are_shown_in_pages() {
        let names: Vec<_> = (1..=9).map(|n| format!("n{n}")).collect();
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        let (mut menu, mut editor) = open("", 0, &names);
        let room = Room { cols: 7, rows: 3 };
        assert_eq!(shown(&menu, room), "n1  n3\nn2  n4\n1-4 of");
        let room = Room { cols: 12, rows: 2 };
        assert_eq!(shown(&menu, room), "n1  n2  n3\n1-3 of 9");
        for _ in 0..4 {
            menu.press(Key::Tab, room, &mut editor);
        }
        assert_eq!(shown(&menu, room), "[n4]  n5  n6\n4-6 of 9");
        menu.press(Key::Left, room, &mut editor);
        assert_eq!(shown(&menu, room), "n1  n2  [n3]\n1-3 of 9");
        menu.press(Key::Right, room, &mut editor);
        menu.press(Key::BackTab, room, &mut editor);
        assert_eq!(editor.text(), "n3");
        assert_eq!(shown(&menu, Room { cols: 12, rows: 1 }), "n1  n2  [n3]");
        assert_eq!(shown(&menu, Room { cols: 12, rows: 0 }), "");
    }

    #[test]
    fn a_long_name_widens_only_its_own_column() {
        let names = ["a", "b", "c", "a long name", "d", "e", "f"];
        let (mut menu, mut editor) = open("", 0, &names);
        let room = Room { cols: 21, rows: 5 };
        assert_eq!(
            shown(&menu, room),
            "a  c            d  f\nb  a long name  e"
        );
        let room = Room { cols: 15, rows: 3 };
        assert_eq!(shown(&menu, room), "a  c\nb  a long name\n1-4 of 7");
        for _ in 0..5 {
            menu.press(Key::Tab, room, &mut editor);
        }
        assert_eq!(shown(&menu, room), "[d]  f\ne\n5-7 of 7");
    }

    #[test]
    fn names_wider_than_the_screen_are_cut() {
        let (menu, _) = open("", 0, &["abcdefghij", "한글한글한글"]);
        let room = Room { cols: 8, rows: 4 };
        assert_eq!(shown(&menu, room), "abcdefg\n한글한");
    }
}
