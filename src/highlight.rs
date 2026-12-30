//! 치는 중인 줄에 색을 입힌다. 다 치지 않은 줄도 들어오므로, 모르는 것은 틀렸다고 하지 않고 기본색으로 둔다.

use crate::chain;
use crate::command::{self, ALARM, CORE, IGNORE, SETTINGS, SHOW_NAMES, STEP, Verb};
use crate::expr;
use crate::style::{self, Style};
use crate::variables;

/// 글자마다 하나씩.
pub fn highlight(line: &str) -> Vec<Style> {
    let mut painter = Painter {
        rest: "",
        styles: Vec::new(),
    };
    for (i, (link, part)) in chain::split(line).0.into_iter().enumerate() {
        if i > 0 {
            painter.rest = link.mark();
            painter.take(link.mark().len(), style::BOLD);
        }
        painter.rest = part;
        painter.command();
    }
    painter.styles
}

struct Painter<'a> {
    rest: &'a str,
    styles: Vec<Style>,
}

impl Painter<'_> {
    fn command(&mut self) {
        self.space();
        if self.rest.starts_with('!') {
            // 셸의 문법은 XIO와 다르므로 색을 입히지 않는다
            self.take(1, style::COMMAND);
            return self.take(self.rest.len(), style::PLAIN);
        }
        let (word, _) = command::split_word(self.rest);
        let verb = Verb::find(word);
        if let Some(verb) = verb {
            self.take(word.len(), style::COMMAND);
            self.space();
            if matches!(verb, Verb::File | Verb::Remote) {
                return self.words();
            }
            self.object(verb);
        }
        self.expression(verb == Some(Verb::Set));
    }

    /// 앞에서 `len`바이트를 칠하고 넘어간다.
    fn take(&mut self, len: usize, style: Style) {
        let (head, tail) = self.rest.split_at(len);
        self.styles.extend(head.chars().map(|_| style));
        self.rest = tail;
    }

    fn space(&mut self) {
        let len = self.rest.len() - self.rest.trim_start().len();
        self.take(len, style::PLAIN);
    }

    /// 명령 바로 뒤에 오는 설정 이름과 옵션.
    fn object(&mut self, verb: Verb) {
        let (word, _) = command::split_word(self.rest);
        let known = match verb {
            Verb::Set | Verb::Unset => SETTINGS.contains(&word),
            Verb::Gdb => word == CORE,
            Verb::Show => SHOW_NAMES.contains(&word),
            _ => false,
        };
        if known {
            self.take(word.len(), style::COMMAND);
            self.space();
        }
        if word == IGNORE && known && command::split_word(self.rest).0 == ALARM {
            self.take(ALARM.len(), style::OPTION);
        }
        if verb == Verb::Raw || (verb == Verb::Set && word == "raw") {
            let (_, after) = command::split_hex_options(self.rest);
            self.take(self.rest.len() - after.len(), style::OPTION);
        }
    }

    /// 식이 아닌 경로, 인자, 주소.
    fn words(&mut self) {
        while let Some(c) = self.rest.chars().next() {
            match c {
                '\'' | '"' => self.string(c),
                _ => self.take(c.len_utf8(), style::PLAIN),
            }
        }
    }

    /// `set`에서는 `step`도 문법이다.
    fn expression(&mut self, in_set: bool) {
        while let Some(c) = self.rest.chars().next() {
            match c {
                '\'' | '"' => self.string(c),
                '{' => {
                    let len = self.rest.find('}').map_or(self.rest.len(), |end| end + 1);
                    self.take(len, style::TEXT);
                }
                '$' => {
                    let name = expr::read_name(&self.rest[1..]).unwrap_or_default();
                    self.take(1 + name.len(), variables::color(name));
                }
                '@' => {
                    let (word, _) = command::split_word(&self.rest[1..]);
                    self.take(1 + word.len(), style::REFERENCE);
                }
                c if expr::is_name_char(c) => {
                    let (word, _) = command::split_word(self.rest);
                    let style = if expr::is_function(word) {
                        style::FUNCTION
                    } else if in_set && word == STEP {
                        style::COMMAND
                    } else if c.is_ascii_digit() || expr::split_radix(word).is_some() {
                        style::NUMBER
                    } else {
                        style::PLAIN
                    };
                    self.take(word.len(), style);
                }
                _ => self.take(c.len_utf8(), style::PLAIN),
            }
        }
    }

    fn string(&mut self, quote: char) {
        self.take(1, style::TEXT);
        while let Some(c) = self.rest.chars().next() {
            if c == '\\' {
                let len = if self.rest[1..].starts_with('x') {
                    4
                } else {
                    2
                };
                let end = self.rest.char_indices().nth(len);
                self.take(end.map_or(self.rest.len(), |(at, _)| at), style::ESCAPE);
                continue;
            }
            self.take(c.len_utf8(), style::TEXT);
            if c == quote {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 글자마다 색을 한 글자로 적는다.
    fn map(line: &str) -> String {
        let styles = highlight(line);
        assert_eq!(styles.len(), line.chars().count(), "{line}");
        let letter = |style| match style {
            style::PLAIN => '.',
            style::COMMAND => 'c',
            style::OPTION => 'o',
            style::FUNCTION => 'f',
            style::TEXT => 't',
            style::NUMBER => 'n',
            style::REFERENCE => 'r',
            style::COUNTER => 'u',
            style::ESCAPE => 'e',
            style::BOLD => 'b',
            _ => '?',
        };
        styles.into_iter().map(letter).collect()
    }

    #[test]
    fn a_full_command() {
        assert_eq!(map("sl 'A'*72 + pack 0x10"), "cc.ttt.nn...ffff.nnnn");
        assert_eq!(map("raw -e -p @1[3]"), "ccc.oooooorr.n.");
        assert_eq!(map("set raw -e"), "ccc.ccc.oo");
        assert_eq!(map("set ignore alarm"), "ccc.cccccc.ooooo");
        assert_eq!(map("set $a {41 42}"), "ccc.rr.ttttttt");
        assert_eq!(map(r"p 'a\n\x41b'"), "c.tteeeeeett");
        assert_eq!(map("show env"), "cccc.ccc");
        assert_eq!(map("show vars"), "cccc.cccc");
        assert_eq!(map("gdb core"), "ccc.cccc");
        assert_eq!(map("s '한글'"), "c.tttt");
        assert_eq!(map("s 'A'*$+n+$n-1"), "c.ttt.uuu.rr.n");
        assert_eq!(map("set $-i 1 step 8"), "ccc.uuu.n.cccc.n");
        assert_eq!(map("p step"), "c.....");
        assert_eq!(map("file ./a1 'x' $y; r"), "cccc......ttt...b.c");
        assert_eq!(map("remote a.b 80"), "cccccc.......");
        assert_eq!(map("r; !ls 'a' && r"), "cb.c...........");
        assert_eq!(map("r && s ';' || ia"), "c.bb.c.ttt.bb.cc");
    }

    #[test]
    fn unfinished_lines_do_not_panic() {
        let line = r#"set raw -e @1[3]['\x4한' : "\"#;
        for (end, _) in line.char_indices() {
            map(&line[..end]);
        }
        for line in [
            "{41",
            "$",
            "$+",
            "$-",
            "set $+n 1 st",
            "@",
            "!",
            "'\\",
            "'\\x",
            "\"한\\",
            "raw -",
            "  ",
            "한",
        ] {
            map(line);
        }
    }
}
