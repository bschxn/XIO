//! Tab 자동완성. 커서 앞의 글만 보고 정한다.

use crate::chain;
use crate::command::{
    ALARM, CORE, HISTSIZE, IGNORE, SETTINGS, SHOW_NAMES, VERBS, Verb, split_word,
};
use crate::expr;
use crate::files::{self, Quoting};
use crate::style::{self, Style};
use crate::variables;

/// 고를 수 있는 것 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub style: Style,
    /// 목록에 보이는 이름
    pub name: String,
    /// 고르면 줄에 적을 글
    pub text: String,
    /// 뒤에 무언가 더 치는 것이라, 고르고 나면 띄어 쓴다
    pub spaced: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Completion {
    None,
    /// 커서 앞의 몇 글자를 무엇으로 바꾼다
    Replace(usize, String),
    /// 더 정할 수 없어 보여 줄 후보. 고르면 커서 앞의 몇 글자를 바꾼다
    Choices(usize, Vec<Choice>),
}

pub fn complete<'a>(before: &str, variables: impl Iterator<Item = &'a String>) -> Completion {
    let (parts, in_string) = chain::split(before);
    let text = parts.last().map_or("", |(_, text)| text.trim_start());
    if let Some(command) = text.strip_prefix('!') {
        return files::complete(command, Quoting::Shell);
    }
    let (first, _) = split_word(text);
    let args = &text[first.len()..];
    if Verb::find(first) == Some(Verb::File) && !args.is_empty() {
        return files::complete(args, Quoting::Xio);
    }
    if in_string {
        return Completion::None;
    }
    // 지금 치는 낱말과 그 앞. 카운터의 방향은 이름에 든다
    let mut word = text.trim_end_matches(expr::is_name_char).len();
    if text[..word].ends_with("$+") || text[..word].ends_with("$-") {
        word -= 1;
    }
    let (head, word) = text.split_at(word);

    let place = head.trim();
    let variables = variables.map(|name| format!("${name}"));
    let (typed, mut names): (String, Vec<String>) = if head.ends_with('$') {
        (format!("${word}"), variables.collect())
    } else {
        let names = match place {
            "" => VERBS.iter().map(|(name, _)| name.to_string()).collect(),
            "show" => SHOW_NAMES.map(String::from).into(),
            "gdb" => vec![CORE.into()],
            "set ignore" | "unset ignore" => vec![ALARM.into()],
            "set" | "unset" => {
                let settings = SETTINGS.map(String::from);
                settings.into_iter().chain(variables).collect()
            }
            _ => return Completion::None,
        };
        (word.into(), names)
    };
    names.retain(|name| name.starts_with(&typed));
    // 변수는 설정 뒤에 둔다
    names.sort_by(|a, b| (a.starts_with('$'), a).cmp(&(b.starts_with('$'), b)));

    let spaced =
        |name: &str| place.is_empty() || (place == "set" && [HISTSIZE, IGNORE].contains(&name));
    let shared = shared_start(&names);
    let done = if names.len() == 1 && spaced(shared) {
        " "
    } else {
        ""
    };
    let count = typed.chars().count();
    if shared.len() + done.len() > typed.len() {
        Completion::Replace(count, format!("{shared}{done}"))
    } else if names.len() > 1 {
        let choices = names.into_iter().map(|name| Choice {
            style: name
                .strip_prefix('$')
                .map_or(style::COMMAND, variables::color),
            spaced: spaced(&name),
            text: name.clone(),
            name,
        });
        Completion::Choices(count, choices.collect())
    } else {
        Completion::None
    }
}

/// 모든 이름의 같은 앞부분.
pub fn shared_start<S: AsRef<str>>(names: &[S]) -> &str {
    let first = names.first().map_or("", S::as_ref);
    names.iter().fold(first, |shared, name| {
        let same = shared.chars().zip(name.as_ref().chars());
        let same = same.take_while(|(a, b)| a == b);
        &shared[..same.map(|(c, _)| c.len_utf8()).sum()]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(before: &str) -> Completion {
        let names = ["1", "win", "pay", "payload", "한글", "+num", "+nth", "-i"];
        let names = names.map(String::from);
        complete(before, names.iter())
    }

    /// Tab을 누른 뒤의 줄.
    fn after(before: &str) -> String {
        match tab(before) {
            Completion::Replace(count, text) => {
                let kept = before.chars().count() - count;
                before.chars().take(kept).chain(text.chars()).collect()
            }
            other => panic!("{before}: {other:?}"),
        }
    }

    fn choices(before: &str) -> String {
        match tab(before) {
            Completion::Choices(_, choices) => {
                let names: Vec<_> = choices.into_iter().map(|choice| choice.name).collect();
                names.join(" ")
            }
            other => panic!("{before}: {other:?}"),
        }
    }

    #[test]
    fn commands() {
        assert_eq!(after("inter"), "interactive ");
        assert_eq!(after("  he"), "  help ");
        assert_eq!(choices("se"), "send sendline set");
        assert_eq!(after("sen"), "send");
        assert_eq!(choices("r"), "r raw remote run");
        assert_eq!(tab("zzz"), Completion::None);
        assert!(matches!(tab(""), Completion::Choices(0, all) if all.len() == VERBS.len()));
    }

    #[test]
    fn the_last_command_of_a_chain_decides() {
        assert_eq!(after("r && inter"), "r && interactive ");
        assert_eq!(after("r;qu"), "r;quit ");
        assert_eq!(after("show env || show v"), "show env || show vars");
        // 따옴표 안에서는 구분자도 `$`도 글자다
        assert_eq!(tab("s 'a; inter"), Completion::None);
        assert_eq!(tab("s '$w"), Completion::None);
    }

    #[test]
    fn names_after_a_command() {
        assert_eq!(choices("show "), "env vars");
        assert_eq!(after("show e"), "show env");
        assert_eq!(tab("show env "), Completion::None);
        assert_eq!(tab("p sho"), Completion::None);
        assert_eq!(after("gdb "), "gdb core");
        assert_eq!(tab("gdb core "), Completion::None);
    }

    #[test]
    fn settings_and_variables_after_set() {
        let variables = "$+nth $+num $-i $1 $pay $payload $win $한글";
        for verb in ["set", "unset", "r; set"] {
            assert_eq!(
                choices(&format!("{verb} ")),
                format!("histsize ignore lineno raw {variables}")
            );
            assert_eq!(after(&format!("{verb} li")), format!("{verb} lineno"));
        }
        // 값이 뒤따르는 것만 띄어 쓴다
        assert_eq!(after("set h"), "set histsize ");
        assert_eq!(after("unset h"), "unset histsize");
        assert_eq!(after("set i"), "set ignore ");
        assert_eq!(after("set ignore "), "set ignore alarm");
        assert_eq!(after("unset i"), "unset ignore");
        assert_eq!(after("unset $w"), "unset $win");
        assert_eq!(tab("set raw"), Completion::None);
        assert_eq!(tab("set raw "), Completion::None);
        let Completion::Choices(0, all) = tab("set ") else {
            panic!("no choices");
        };
        let spaced: Vec<_> = all.iter().filter(|choice| choice.spaced).collect();
        let spaced: Vec<_> = spaced.iter().map(|choice| &choice.text[..]).collect();
        assert_eq!(spaced, [HISTSIZE, IGNORE]);
    }

    #[test]
    fn variables() {
        assert_eq!(after("s $w"), "s $win");
        assert_eq!(after("s 'a'*$w"), "s 'a'*$win");
        assert_eq!(after("$p"), "$pay");
        assert_eq!(choices("s $pay"), "$pay $payload");
        assert_eq!(tab("s $1"), Completion::None);
        assert_eq!(after("s $한"), "s $한글");
        assert_eq!(after("r && s pack $wi"), "r && s pack $win");
        assert_eq!(complete("s $", [].into_iter()), Completion::None);
    }

    #[test]
    fn counters() {
        assert_eq!(after("s $-"), "s $-i");
        assert_eq!(after("s 'A'*$+nu"), "s 'A'*$+num");
        assert_eq!(after("s $+"), "s $+n");
        assert_eq!(choices("s $+n"), "$+nth $+num");
        assert_eq!(after("set $+nt"), "set $+nth");
        // 빼기는 방향이 아니다
        assert_eq!(after("p $win-$w"), "p $win-$win");
        assert_eq!(tab("p $win-i"), Completion::None);
        let Completion::Choices(1, all) = tab("s $") else {
            panic!("no choices");
        };
        assert_eq!(all.len(), 8);
        let color = |name| all.iter().find(|choice| choice.name == name).unwrap().style;
        assert_eq!(color("$+num"), style::COUNTER);
        assert_eq!(color("$win"), style::REFERENCE);
    }

    #[test]
    fn files_after_file_and_shell_commands() {
        // cargo는 프로젝트 폴더에서 시험을 돌린다
        assert_eq!(after("file src/comp"), "file src/complete.rs ");
        assert_eq!(after("r; file ./src/comp"), "r; file ./src/complete.rs ");
        assert_eq!(after("file 'src/comp"), "file src/complete.rs ");
        assert_eq!(after("!cat src/comp"), "!cat src/complete.rs ");
        assert_eq!(
            after("p 1 && ! ls|cat src/comp"),
            "p 1 && ! ls|cat src/complete.rs "
        );
        assert_eq!(choices("file src/h"), "help.rs highlight.rs history.rs");
        assert_eq!(after("file"), "file ");
        assert_eq!(tab("p src/comp"), Completion::None);
        assert_eq!(tab("s 'src/comp"), Completion::None);
    }
}
