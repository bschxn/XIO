//! 파일 이름 자동완성. 마지막 낱말을 경로로 보고 그 폴더에서 찾는다.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::complete::{Choice, Completion, shared_start};
use crate::expr;
use crate::style::{self, Style};
use crate::text;

/// 공백이 든 이름을 적는 방법.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quoting {
    /// `file` 뒤. 따옴표 안이 식의 문자열과 같다
    Xio,
    /// `!` 뒤
    Shell,
}

pub fn complete(text: &str, quoting: Quoting) -> Completion {
    find(text, quoting).unwrap_or(Completion::None)
}

fn find(text: &str, quoting: Quoting) -> Option<Completion> {
    let (start, typed) = quoting.last_word(text)?;
    // 따옴표로 감싼 `~`는 홈 폴더가 아니다
    let home = text[start..].starts_with("~/");
    let (folder, prefix) = typed.split_at(typed.rfind('/').map_or(0, |slash| slash + 1));
    let choices = list(&locate(folder, home)?, prefix)?;
    if choices.is_empty() {
        return None;
    }

    let names: Vec<_> = choices.iter().map(|(_, name)| name).collect();
    let shared = shared_start(&names);
    let finished = names.len() == 1 && !shared.ends_with('/');
    let count = text[start..].chars().count();
    if !finished && shared == prefix {
        let choices = choices.into_iter().map(|(style, name)| {
            let spaced = !name.ends_with('/');
            let mut text = quoting.write(&format!("{folder}{name}"), home, spaced);
            if spaced {
                text.pop();
            }
            Choice {
                style,
                name,
                text,
                spaced,
            }
        });
        return Some(Completion::Choices(count, choices.collect()));
    }
    let path = quoting.write(&format!("{folder}{shared}"), home, finished);
    Some(Completion::Replace(count, path))
}

fn locate(folder: &str, home: bool) -> Option<PathBuf> {
    Some(match folder.strip_prefix("~/") {
        Some(rest) if home => Path::new(&std::env::var_os("HOME")?).join(rest),
        _ if folder.is_empty() => ".".into(),
        _ => folder.into(),
    })
}

/// `prefix`로 시작하는 파일들의 색과 이름. 폴더의 이름은 `/`로 끝난다.
fn list(folder: &Path, prefix: &str) -> Option<Vec<(Style, String)>> {
    let mut choices = Vec::new();
    for entry in fs::read_dir(folder).ok()?.flatten() {
        // 줄에 그대로 칠 수 없는 이름은 뺀다
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let hidden = name.starts_with('.') && !prefix.starts_with('.');
        if hidden || !name.starts_with(prefix) || !name.chars().all(text::is_visible) {
            continue;
        }
        choices.push(match look(&entry.path()) {
            style::FOLDER => (style::FOLDER, name + "/"),
            style => (style, name),
        });
    }
    choices.sort_by(|(_, a), (_, b)| a.cmp(b));
    Some(choices)
}

fn look(path: &Path) -> Style {
    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => style::FOLDER,
        Ok(meta) if meta.is_file() && meta.permissions().mode() & 0o111 != 0 => style::PROGRAM,
        _ => style::PLAIN,
    }
}

/// `xio>`에 그대로 칠 수 있는 모양.
pub fn quoted(name: &str) -> String {
    match name {
        "" => "''".into(),
        _ => Quoting::Xio.write(name, false, true).trim_end().into(),
    }
}

impl Quoting {
    /// 마지막 낱말이 시작하는 곳과, 따옴표를 푼 내용. 아직 닫지 않은 따옴표도 푼다.
    fn last_word(self, text: &str) -> Option<(usize, String)> {
        let mut start = 0;
        let mut word = Vec::new();
        let mut at = 0;
        while let Some(c) = text[at..].chars().next() {
            let rest = &text[at..];
            at += match c {
                '\'' | '"' => {
                    let (data, len) = self.read_quoted(rest, c)?;
                    word.extend(data);
                    len
                }
                '\\' if self == Self::Shell => {
                    let escaped = rest[1..].chars().next()?;
                    word.extend(&rest.as_bytes()[1..1 + escaped.len_utf8()]);
                    1 + escaped.len_utf8()
                }
                c => {
                    word.extend(&rest.as_bytes()[..c.len_utf8()]);
                    c.len_utf8()
                }
            };
            if c.is_whitespace() || (self == Self::Shell && "|&;<>()".contains(c)) {
                start = at;
                word.clear();
            }
        }
        Some((start, String::from_utf8(word).ok()?))
    }

    /// 여는 따옴표부터 읽는다. 닫지 않았으면 끝까지가 내용이다.
    fn read_quoted(self, text: &str, quote: char) -> Option<(Vec<u8>, usize)> {
        if self == Self::Xio {
            let read = expr::read_quoted(text, quote).ok();
            return read.or_else(|| {
                let (data, _) = expr::read_quoted(&format!("{text}{quote}"), quote).ok()?;
                Some((data, text.len()))
            });
        }
        let mut data = String::new();
        let mut chars = text.char_indices().skip(1).peekable();
        while let Some((at, c)) = chars.next() {
            if c == quote {
                return Some((data.into(), at + 1));
            }
            let escaped = chars.next_if(|&(_, next)| {
                c == '\\' && quote == '"' && matches!(next, '"' | '\\' | '$' | '`')
            });
            data.push(escaped.map_or(c, |(_, next)| next));
        }
        Some((data.into(), text.len()))
    }

    /// 경로를 줄에 적는다. 더 칠 것이 남았으면 따옴표를 닫지 않는다.
    fn write(self, path: &str, home: bool, finished: bool) -> String {
        let is_plain = |c: char| c.is_alphanumeric() || "_-./+,:@%".contains(c);
        let (home, path) = path.split_at(if home { 2 } else { 0 });
        if path.chars().all(is_plain) {
            let end = if finished { " " } else { "" };
            return format!("{home}{path}{end}");
        }
        let path = match self {
            Self::Xio => path.replace('\\', r"\\").replace('\'', r"\'"),
            Self::Shell => path.replace('\'', r"'\''"),
        };
        let end = if finished { "' " } else { "" };
        format!("{home}'{path}{end}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str, files: &[&str]) -> Self {
            let path = std::env::temp_dir().join(format!("xio-{name}-{}", std::process::id()));
            for file in files {
                let file = path.join(file);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, "").unwrap();
            }
            Self(path)
        }

        /// `typed` 속의 `@`를 이 폴더로 바꿔 Tab을 누른 뒤의 글.
        fn tab(&self, typed: &str, quoting: Quoting) -> String {
            let here = self.0.to_str().unwrap();
            let typed = typed.replace('@', here);
            let text = match complete(&typed, quoting) {
                Completion::None => "nothing".into(),
                Completion::Replace(count, text) => {
                    let kept = typed.chars().count() - count;
                    typed.chars().take(kept).chain(text.chars()).collect()
                }
                Completion::Choices(_, choices) => {
                    let names: Vec<_> = choices.into_iter().map(|choice| choice.name).collect();
                    names.join(" ")
                }
            };
            text.replace(here, "@")
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn names_and_folders() {
        let files = ["vuln", "vuln.c", "libs/ld.so", ".hidden", "한글"];
        let folder = Folder::new("names", &files);
        for quoting in [Quoting::Xio, Quoting::Shell] {
            let tab = |typed| folder.tab(typed, quoting);
            assert_eq!(tab(" @/"), "libs/ vuln vuln.c 한글");
            assert_eq!(tab(" @/v"), " @/vuln");
            assert_eq!(tab(" @/vuln"), "vuln vuln.c");
            assert_eq!(tab(" @/vuln."), " @/vuln.c ");
            assert_eq!(tab(" @/vuln.c"), " @/vuln.c ");
            assert_eq!(tab(" @/l"), " @/libs/");
            assert_eq!(tab(" @/libs/"), " @/libs/ld.so ");
            assert_eq!(tab(" @/vuln @/한"), " @/vuln @/한글 ");
            assert_eq!(tab(" @/."), " @/.hidden ");
            assert_eq!(tab(" @/zzz"), "nothing");
            assert_eq!(tab(" @/zzz/"), "nothing");
        }
        assert_eq!(
            folder.tab("cat<@/libs/l", Quoting::Shell),
            "cat<@/libs/ld.so "
        );
    }

    #[test]
    fn awkward_names_are_quoted() {
        let files = ["my dir/a b", "it's", "a;b", r"back\slash"];
        let folder = Folder::new("quotes", &files);
        let xio = |typed| folder.tab(typed, Quoting::Xio);
        let shell = |typed| folder.tab(typed, Quoting::Shell);
        assert_eq!(xio(" @/my"), " '@/my dir/");
        assert_eq!(xio(" '@/my dir/"), " '@/my dir/a b' ");
        assert_eq!(xio(" @/'my dir'/a"), " '@/my dir/a b' ");
        assert_eq!(xio(" @/i"), r" '@/it\'s' ");
        assert_eq!(xio(" @/a"), " '@/a;b' ");
        assert_eq!(xio(" @/b"), r" '@/back\\slash' ");
        assert_eq!(xio(r" '@/\"), "nothing");
        assert_eq!(shell(" @/my"), " '@/my dir/");
        assert_eq!(shell(r" @/my\ d"), " '@/my dir/");
        assert_eq!(shell(" \"@/my dir/"), " '@/my dir/a b' ");
        assert_eq!(shell(" @/i"), r" '@/it'\''s' ");
        assert_eq!(shell(r" '@/it'\''"), r" '@/it'\''s' ");
        assert_eq!(shell(" @/b"), r" '@/back\slash' ");
        assert_eq!(shell(r" @/my\"), "nothing");
    }

    #[test]
    fn choices_are_written_like_finished_names() {
        let folder = Folder::new("choices", &["my dir/a", "my file", "it's", "vuln"]);
        let here = folder.0.to_str().unwrap();
        let typed = format!("{here}/");
        let Completion::Choices(count, choices) = complete(&typed, Quoting::Xio) else {
            panic!("no choices");
        };
        assert_eq!(count, typed.chars().count());
        let written: Vec<_> = choices
            .iter()
            .map(|choice| (choice.text.replace(here, "@"), choice.spaced))
            .collect();
        let expected = [
            (r"'@/it\'s'", true),
            ("'@/my dir/", false),
            ("'@/my file'", true),
            ("@/vuln", true),
        ];
        assert_eq!(
            written,
            expected.map(|(text, spaced)| (text.into(), spaced))
        );
    }

    #[test]
    fn what_was_written_is_read_back() {
        for path in ["a", "a b", "it's", r#"\'"$`;"#, "~/a b", "한 글"] {
            for quoting in [Quoting::Xio, Quoting::Shell] {
                for finished in [true, false] {
                    let line = format!("x {}", quoting.write(path, false, finished));
                    let word = quoting.last_word(line.strip_suffix(' ').unwrap_or(&line));
                    assert_eq!(word, Some((2, path.into())), "{line}");
                }
            }
        }
        assert_eq!(Quoting::Shell.write("~/a b", true, true), "~/'a b' ");
        assert_eq!(Quoting::Xio.write("~/a", true, false), "~/a");
    }
}
