//! `xio>`에 친 줄을 명령으로 읽는다.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

use crate::expr;
use crate::remote::Server;
use crate::variables;
use crate::view::HexStyle;

#[derive(Debug, PartialEq)]
pub enum Command<'a> {
    Nothing,
    /// 바이너리와 인자
    File(OsString, Vec<OsString>),
    Remote(Server),
    Run,
    Interactive,
    Gdb,
    /// 마지막으로 죽은 자리를 gdb로 연다
    GdbCore,
    /// 식이 없는 `sendline`은 줄바꿈만 보낸다
    Send {
        expr: Option<&'a str>,
        newline: bool,
    },
    Print(&'a str),
    Raw(HexStyle, &'a str),
    SetRaw(HexStyle),
    SetLineno,
    SetHistsize(&'a str),
    SetIgnoreAlarm,
    SetVariable(&'a str, &'a str),
    /// 간격을 적지 않으면 1이다
    SetCounter {
        name: &'a str,
        start: &'a str,
        step: Option<&'a str>,
    },
    UnsetRaw,
    UnsetLineno,
    UnsetHistsize,
    UnsetIgnore,
    UnsetVariable(&'a str),
    Show,
    ShowVars,
    ShowEnv,
    Help,
    Quit,
    /// `!` 뒤에 친 그대로. 비어 있으면 셸을 연다
    Shell(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    File,
    Remote,
    Run,
    Interactive,
    Gdb,
    Send,
    SendLine,
    Print,
    Raw,
    Set,
    Unset,
    Show,
    Help,
    Quit,
}

/// 명령의 이름과 단축어 전부.
pub const VERBS: &[(&str, Verb)] = &[
    ("file", Verb::File),
    ("remote", Verb::Remote),
    ("run", Verb::Run),
    ("r", Verb::Run),
    ("interactive", Verb::Interactive),
    ("ia", Verb::Interactive),
    ("gdb", Verb::Gdb),
    ("send", Verb::Send),
    ("s", Verb::Send),
    ("sendline", Verb::SendLine),
    ("sl", Verb::SendLine),
    ("print", Verb::Print),
    ("p", Verb::Print),
    ("raw", Verb::Raw),
    ("set", Verb::Set),
    ("unset", Verb::Unset),
    ("show", Verb::Show),
    ("help", Verb::Help),
    ("h", Verb::Help),
    ("quit", Verb::Quit),
    ("exit", Verb::Quit),
];

/// `set $+n 64 step 8`에서 간격 앞에 쓰는 말.
pub const STEP: &str = "step";

/// `gdb` 뒤에 올 수 있는 것.
pub const CORE: &str = "core";

/// `set`과 `unset` 뒤에 올 수 있는 설정.
pub const SETTINGS: [&str; 4] = ["raw", "lineno", HISTSIZE, IGNORE];
pub const HISTSIZE: &str = "histsize";
pub const IGNORE: &str = "ignore";
/// `set ignore` 뒤에 올 수 있는 것.
pub const ALARM: &str = "alarm";

/// `show` 뒤에 올 수 있는 것.
pub const SHOW_NAMES: [&str; 2] = ["vars", "env"];

impl Verb {
    pub fn find(word: &str) -> Option<Self> {
        let found = VERBS.iter().find(|(name, _)| *name == word);
        found.map(|&(_, verb)| verb)
    }
}

pub fn parse(line: &str) -> Result<Command<'_>, String> {
    let line = line.trim();
    if line.is_empty() {
        return Ok(Command::Nothing);
    }
    if let Some(command) = line.strip_prefix('!') {
        return Ok(Command::Shell(command.trim_start()));
    }
    let (word, rest) = split_word(line);
    let Some(verb) = Verb::find(word) else {
        // 명령이 아니면 식으로 보고 결과를 보여 준다
        if is_command_like(word) {
            return Err(format!("unknown command {word} (try help)"));
        }
        return Ok(Command::Print(line));
    };
    let alone = |command| match rest {
        "" => Ok(command),
        _ => Err(format!("{word} takes nothing after it")),
    };
    let with_value = |command| match rest {
        "" => Err(format!("{word} needs a value, like {word} 'A'*8")),
        _ => Ok(command),
    };
    match verb {
        Verb::File => {
            let mut args = split_args(rest)?.into_iter();
            match args.next() {
                Some(path) => Ok(Command::File(path, args.collect())),
                None => Err("file needs a path, like file ./vuln".into()),
            }
        }
        Verb::Remote => match rest.split_whitespace().collect::<Vec<_>>()[..] {
            [host, port] => Server::parse(host, port).map(Command::Remote),
            _ => Err("remote needs a host and a port, like remote example.com 1337".into()),
        },
        Verb::Run => alone(Command::Run),
        Verb::Interactive => alone(Command::Interactive),
        Verb::Gdb => match rest {
            "" => Ok(Command::Gdb),
            CORE => Ok(Command::GdbCore),
            _ => Err("gdb takes nothing or core".into()),
        },
        Verb::Help => alone(Command::Help),
        Verb::Quit => alone(Command::Quit),
        Verb::Send => with_value(Command::Send {
            expr: Some(rest),
            newline: false,
        }),
        Verb::SendLine => Ok(Command::Send {
            expr: (!rest.is_empty()).then_some(rest),
            newline: true,
        }),
        Verb::Print => with_value(Command::Print(rest)),
        Verb::Raw => match split_hex_options(rest) {
            (_, "") => Err("raw needs a value, like raw 'A'*8".into()),
            (hex, value) => Ok(Command::Raw(hex, value)),
        },
        Verb::Set => parse_set(rest),
        Verb::Unset => parse_unset(rest),
        Verb::Show => match rest {
            "" => Ok(Command::Show),
            "vars" => Ok(Command::ShowVars),
            "env" => Ok(Command::ShowEnv),
            _ => Err("show takes nothing, vars or env".into()),
        },
    }
}

fn parse_set(rest: &str) -> Result<Command<'_>, String> {
    if let Some(after) = rest.strip_prefix('$') {
        let name = expr::read_name(after)?;
        let (value, step) = split_step(after[name.len()..].trim_start());
        return match (value, step) {
            ("", _) => Err(format!("${name} needs a value")),
            (_, Some("")) => Err("step needs a number, like step 8".into()),
            (start, step) if variables::is_counter(name) => {
                Ok(Command::SetCounter { name, start, step })
            }
            (_, Some(_)) => Err(format!("only $+{name} and $-{name} take a step")),
            (value, None) => Ok(Command::SetVariable(name, value)),
        };
    }
    let (name, value) = split_word(rest);
    match name {
        "raw" => match split_hex_options(value) {
            (hex, "") => Ok(Command::SetRaw(hex)),
            (_, extra) => Err(format!("set raw takes -e and -p, not {extra}")),
        },
        "lineno" if value.is_empty() => Ok(Command::SetLineno),
        "lineno" => Err("set lineno takes nothing after it".into()),
        HISTSIZE if value.is_empty() => Err("set histsize needs a number".into()),
        HISTSIZE => Ok(Command::SetHistsize(value)),
        IGNORE => match value {
            ALARM => Ok(Command::SetIgnoreAlarm),
            "" => Err("set ignore what? alarm".into()),
            _ => Err(format!("set ignore takes alarm, not {value}")),
        },
        "" if rest.is_empty() => Err("set what? raw, lineno, histsize, ignore or $name".into()),
        _ => Err(format!(
            "cannot set {rest} (raw, lineno, histsize, ignore or $name)"
        )),
    }
}

fn parse_unset(rest: &str) -> Result<Command<'_>, String> {
    match rest {
        "raw" => Ok(Command::UnsetRaw),
        "lineno" => Ok(Command::UnsetLineno),
        HISTSIZE => Ok(Command::UnsetHistsize),
        IGNORE => Ok(Command::UnsetIgnore),
        _ if split_word(rest) == (IGNORE, ALARM) => Ok(Command::UnsetIgnore),
        "" => Err("unset what? raw, lineno, histsize, ignore or $name".into()),
        _ => match rest.strip_prefix('$') {
            Some(name) if expr::read_name(name) == Ok(name) => Ok(Command::UnsetVariable(name)),
            _ => Err(format!(
                "cannot unset {rest} (raw, lineno, histsize, ignore or $name)"
            )),
        },
    }
}

/// `64 step 8`을 식과 간격으로 나눈다. 따옴표 안의 step과 `$step`은 아니다.
fn split_step(text: &str) -> (&str, Option<&str>) {
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let len = match c {
            '\'' | '"' => match expr::read_quoted(rest, c) {
                Ok((_, len)) => len,
                // 식을 계산할 때 오류가 난다
                Err(_) => break,
            },
            '$' => 1 + expr::read_name(&rest[1..]).map_or(0, str::len),
            c if expr::is_name_char(c) => {
                let (word, after) = split_word(rest);
                if word == STEP {
                    let value = &text[..text.len() - rest.len()];
                    return (value.trim_end(), Some(after));
                }
                word.len()
            }
            c => c.len_utf8(),
        };
        rest = &rest[len..];
    }
    (text, None)
}

/// 셸처럼 공백으로 나눈다. 따옴표 안은 식의 문자열과 같고, 맨 앞의 `~/`는 홈 폴더다.
fn split_args(mut text: &str) -> Result<Vec<OsString>, String> {
    let mut args = Vec::new();
    loop {
        text = text.trim_start();
        if text.is_empty() {
            return Ok(args);
        }
        let mut arg = Vec::new();
        if text.starts_with("~/")
            && let Some(home) = std::env::var_os("HOME")
        {
            arg = home.into_vec();
            text = &text[1..];
        }
        while let Some(c) = text.chars().next().filter(|c| !c.is_whitespace()) {
            let len = if matches!(c, '\'' | '"') {
                let (data, len) = expr::read_quoted(text, c)?;
                arg.extend(data);
                len
            } else {
                arg.extend(&text.as_bytes()[..c.len_utf8()]);
                c.len_utf8()
            };
            text = &text[len..];
        }
        args.push(OsString::from_vec(arg));
    }
}

/// 맨 앞의 낱말과, 공백을 건너뛴 나머지.
pub fn split_word(text: &str) -> (&str, &str) {
    let end = text.find(|c| !expr::is_name_char(c)).unwrap_or(text.len());
    (&text[..end], text[end..].trim_start())
}

/// 식이 될 수 없는 낱말. 숫자, 함수, `x41` 같은 것은 식의 시작이다.
fn is_command_like(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with(|c: char| c.is_ascii_digit())
        && !expr::is_function(word)
        && expr::split_radix(word).is_none()
}

/// 맨 앞의 `-e`, `-p`, `-ep`와 나머지. `-5` 같은 식은 옵션이 아니다.
pub fn split_hex_options(mut text: &str) -> (HexStyle, &str) {
    let mut hex = HexStyle::default();
    while let Some(after) = text.strip_prefix('-') {
        let (letters, rest) = split_word(after);
        if letters.is_empty() || !letters.bytes().all(|b| matches!(b, b'e' | b'p')) {
            break;
        }
        hex.reverse |= letters.contains('e');
        hex.plain |= letters.contains('p');
        text = rest;
    }
    (hex, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REVERSE: HexStyle = HexStyle {
        reverse: true,
        plain: false,
    };
    const PLAIN: HexStyle = HexStyle {
        reverse: false,
        plain: true,
    };
    const BOTH: HexStyle = HexStyle {
        reverse: true,
        plain: true,
    };

    fn error(line: &str) -> String {
        parse(line).expect_err(line)
    }

    #[test]
    fn names_and_shortcuts() {
        for (line, command) in [
            ("run", Command::Run),
            ("r", Command::Run),
            ("  interactive ", Command::Interactive),
            ("ia", Command::Interactive),
            ("h", Command::Help),
            ("quit", Command::Quit),
            ("exit", Command::Quit),
            ("show", Command::Show),
            ("show vars", Command::ShowVars),
            ("show env", Command::ShowEnv),
            ("", Command::Nothing),
            ("p 1+2", Command::Print("1+2")),
            ("p@1", Command::Print("@1")),
        ] {
            assert_eq!(parse(line), Ok(command), "{line}");
        }
        assert_eq!(error("run fast"), "run takes nothing after it");
        assert_eq!(error("nope"), "unknown command nope (try help)");
        assert_eq!(error("p"), "p needs a value, like p 'A'*8");
    }

    #[test]
    fn choosing_a_target() {
        let file = |path: &str, args: &[&str]| {
            Ok(Command::File(
                path.into(),
                args.iter().map(OsString::from).collect(),
            ))
        };
        assert_eq!(parse("file ./vuln"), file("./vuln", &[]));
        assert_eq!(
            parse(r#"file /bin/sh -c 'a b' x"\x41 "y ''"#),
            file("/bin/sh", &["-c", "a b", "xA y", ""])
        );
        let home = std::env::var("HOME").unwrap();
        assert_eq!(parse("file ~/a ~"), file(&format!("{home}/a"), &["~"]));
        assert!(parse("file").is_err());
        assert!(parse("file 'a").is_err());

        let server = Server::parse("example.com", "1337").unwrap();
        assert_eq!(
            parse("remote example.com  1337"),
            Ok(Command::Remote(server))
        );
        for line in ["remote", "remote a", "remote a 1 2", "remote a b"] {
            assert!(parse(line).is_err(), "{line}");
        }
        assert_eq!(parse("gdb"), Ok(Command::Gdb));
        assert_eq!(parse("gdb  core "), Ok(Command::GdbCore));
        assert_eq!(error("gdb x"), "gdb takes nothing or core");
        assert_eq!(error("gdb core x"), "gdb takes nothing or core");
    }

    #[test]
    fn shell_commands_are_kept_as_typed() {
        for (line, command) in [
            ("!ls", "ls"),
            (" ! ls -l | grep 'a  b' && id ", "ls -l | grep 'a  b' && id"),
            ("!!", "!"),
            ("!", ""),
            (" ! ", ""),
        ] {
            assert_eq!(parse(line), Ok(Command::Shell(command)));
        }
    }

    #[test]
    fn sending() {
        let send = |expr, newline| Ok(Command::Send { expr, newline });
        assert_eq!(parse("send 'A'"), send(Some("'A'"), false));
        assert_eq!(parse("s'A'"), send(Some("'A'"), false));
        assert_eq!(parse("sl 1"), send(Some("1"), true));
        assert_eq!(parse("sendline"), send(None, true));
        assert!(parse("send").is_err());
    }

    #[test]
    fn anything_that_looks_like_a_value_is_printed() {
        for line in [
            "pack 0x10",
            "@1[3]",
            "$base",
            "1 + 2",
            "x41",
            "'A'",
            "{41}",
            "(1)",
            "-1",
        ] {
            assert_eq!(parse(line), Ok(Command::Print(line)));
        }
    }

    #[test]
    fn hex_options() {
        assert_eq!(
            parse("raw 'A'"),
            Ok(Command::Raw(HexStyle::default(), "'A'"))
        );
        assert_eq!(parse("raw -e 'A'"), Ok(Command::Raw(REVERSE, "'A'")));
        assert_eq!(parse("raw -e -p'A'"), Ok(Command::Raw(BOTH, "'A'")));
        assert_eq!(parse("raw -pe @1"), Ok(Command::Raw(BOTH, "@1")));
        assert_eq!(parse("raw -5"), Ok(Command::Raw(HexStyle::default(), "-5")));
        assert_eq!(parse("set raw"), Ok(Command::SetRaw(HexStyle::default())));
        assert_eq!(parse("set raw -p"), Ok(Command::SetRaw(PLAIN)));
        assert_eq!(error("raw -e"), "raw needs a value, like raw 'A'*8");
        assert_eq!(error("set raw -x"), "set raw takes -e and -p, not -x");
    }

    #[test]
    fn counters() {
        let set = |name, start, step| Ok(Command::SetCounter { name, start, step });
        assert_eq!(parse("set $+n 64"), set("+n", "64", None));
        assert_eq!(parse("set $+n 64 step 8"), set("+n", "64", Some("8")));
        assert_eq!(parse("set $-i -1"), set("-i", "-1", None));
        assert_eq!(parse("set $-i-1"), set("-i", "-1", None));
        assert_eq!(
            parse("set $+a $step + 8 step $+step*2"),
            set("+a", "$step + 8", Some("$+step*2"))
        );
        assert_eq!(
            parse("set $a ' step ' + 'x'"),
            Ok(Command::SetVariable("a", "' step ' + 'x'"))
        );
        assert_eq!(parse("unset $+n"), Ok(Command::UnsetVariable("+n")));
        assert_eq!(error("set $+n"), "$+n needs a value");
        assert_eq!(error("set $+n step 8"), "$+n needs a value");
        assert_eq!(error("set $+n 1 step"), "step needs a number, like step 8");
        assert_eq!(error("set $+ 1"), "$+ needs a name, like $+n");
        assert_eq!(error("set $n 64 step 8"), "only $+n and $-n take a step");
    }

    #[test]
    fn settings_and_variables() {
        assert_eq!(parse("set lineno"), Ok(Command::SetLineno));
        assert_eq!(parse("set histsize 20"), Ok(Command::SetHistsize("20")));
        assert_eq!(parse("set ignore alarm"), Ok(Command::SetIgnoreAlarm));
        assert_eq!(parse("unset ignore"), Ok(Command::UnsetIgnore));
        assert_eq!(parse("unset ignore alarm"), Ok(Command::UnsetIgnore));
        assert_eq!(error("set ignore"), "set ignore what? alarm");
        assert_eq!(error("set ignore x"), "set ignore takes alarm, not x");
        assert_eq!(
            parse("set $base unpack @1 - 8"),
            Ok(Command::SetVariable("base", "unpack @1 - 8"))
        );
        assert_eq!(parse("unset raw"), Ok(Command::UnsetRaw));
        assert_eq!(parse("unset $base"), Ok(Command::UnsetVariable("base")));
        assert_eq!(error("set $base"), "$base needs a value");
        assert_eq!(
            error("set"),
            "set what? raw, lineno, histsize, ignore or $name"
        );
        assert_eq!(
            error("set color"),
            "cannot set color (raw, lineno, histsize, ignore or $name)"
        );
        assert!(parse("unset $").is_err());
        assert!(parse("unset $+").is_err());
        assert!(parse("unset $a b").is_err());
    }
}
