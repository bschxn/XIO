//! 한 줄에 `;`, `&&`, `||`로 이어 쓴 명령을 나눈다. 셸처럼 왼쪽부터 차례로 따진다.
//!
//! `!`로 시작하는 명령은 줄 끝까지가 한 덩어리다. 그 안의 구분자는 셸이 처리한다.

use std::collections::VecDeque;

/// 앞 명령과의 관계.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// `;` 또는 줄의 첫 명령
    Always,
    /// `&&`
    IfOk,
    /// `||`
    IfFailed,
}

impl Link {
    const ALL: [Self; 3] = [Self::Always, Self::IfOk, Self::IfFailed];

    pub fn mark(self) -> &'static str {
        match self {
            Self::Always => ";",
            Self::IfOk => "&&",
            Self::IfFailed => "||",
        }
    }

    /// 앞 명령의 결과가 `ok`일 때 이 명령을 실행하는가.
    pub fn follows(self, ok: bool) -> bool {
        match self {
            Self::Always => true,
            Self::IfOk => ok,
            Self::IfFailed => !ok,
        }
    }
}

/// 나눈 조각과, 줄이 닫히지 않은 따옴표 안에서 끝나는지. 따옴표 안의 구분자는 글자로 본다.
pub fn split(line: &str) -> (Vec<(Link, &str)>, bool) {
    let mut parts = Vec::new();
    let mut link = Link::Always;
    let mut start = 0;
    let mut quote = None;
    let mut chars = line.char_indices();
    while let Some((at, c)) = chars.next() {
        match quote {
            Some(_) if c == '\\' => {
                chars.next();
            }
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None if matches!(c, '\'' | '"') => quote = Some(c),
            None if c == '!' && line[start..at].trim().is_empty() => break,
            None => {
                let found = Link::ALL.into_iter();
                let mut found = found.filter(|link| line[at..].starts_with(link.mark()));
                if let Some(next) = found.next() {
                    parts.push((link, &line[start..at]));
                    link = next;
                    start = at + next.mark().len();
                    if next != Link::Always {
                        chars.next();
                    }
                }
            }
        }
    }
    parts.push((link, &line[start..]));
    (parts, quote.is_some())
}

/// 실행할 명령들. `&&`와 `||`는 양쪽에 명령이 있어야 하고, 아니면 아무것도 실행하지 않게 오류를 낸다.
pub fn parse(line: &str) -> Result<VecDeque<(Link, String)>, String> {
    let (parts, _) = split(line);
    let mut commands = VecDeque::new();
    for (i, &(link, text)) in parts.iter().enumerate() {
        let text = text.trim();
        if !text.is_empty() {
            commands.push_back((link, text.to_string()));
            continue;
        }
        let next = parts.get(i + 1).map_or(Link::Always, |&(link, _)| link);
        for (link, side) in [(link, "after"), (next, "before")] {
            if link != Link::Always {
                return Err(format!("{} needs a command {side} it", link.mark()));
            }
        }
    }
    Ok(commands)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Link::{Always, IfFailed, IfOk};

    fn commands(line: &str) -> Vec<(Link, String)> {
        parse(line).unwrap().into()
    }

    #[test]
    fn splits_like_a_shell() {
        assert_eq!(
            commands("r && s $payload&&ia || show vars; p 1"),
            [
                (Always, "r".into()),
                (IfOk, "s $payload".into()),
                (IfOk, "ia".into()),
                (IfFailed, "show vars".into()),
                (Always, "p 1".into()),
            ]
        );
        assert_eq!(commands("r;"), [(Always, "r".into())]);
        assert_eq!(commands("; ;r ;;"), [(Always, "r".into())]);
        assert_eq!(commands("  "), []);
    }

    #[test]
    fn quoted_marks_are_text() {
        for line in [
            "s 'a;b&&c||d'",
            r#"s "a;b" + '&&'"#,
            r"s 'it\'s; ok'",
            r#"s "'; " + 'x'"#,
            r"s '\\한;글'",
            "s 'open; r",
        ] {
            assert_eq!(commands(line), [(Always, line.into())]);
        }
        assert_eq!(commands(r"s '\\'; r").len(), 2);
        assert!(split("s 'open").1);
        assert!(!split("s 'closed'").1);
    }

    #[test]
    fn a_shell_command_takes_the_rest_of_the_line() {
        for line in ["!ls | wc -l; id && a || b", "!echo it's; ls", "! a ;"] {
            assert_eq!(commands(line), [(Always, line.into())]);
            assert!(!split(line).1);
        }
        assert_eq!(
            commands("r && s 'A;' ;  !make && ./a; ls"),
            [
                (Always, "r".into()),
                (IfOk, "s 'A;'".into()),
                (Always, "!make && ./a; ls".into()),
            ]
        );
        // 명령의 맨 앞이 아니면 셸로 가지 않는다
        assert_eq!(commands("p 1 !ls; r").len(), 2);
    }

    #[test]
    fn both_sides_are_needed() {
        assert_eq!(parse("r &&").unwrap_err(), "&& needs a command after it");
        assert_eq!(parse("|| r").unwrap_err(), "|| needs a command before it");
        assert_eq!(
            parse("r && ; s").unwrap_err(),
            "&& needs a command after it"
        );
        assert!(parse("r && || s").is_err());
        // 하나짜리는 구분자가 아니다. 식 계산기가 오류로 알린다
        assert_eq!(commands("p 1 & 2").len(), 1);
    }
}
