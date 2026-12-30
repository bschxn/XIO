//! XIO가 스스로 하는 말: 배너, 도움말, 설정 목록, 종료 보고.

use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;

use crate::command::ALARM;
use crate::expr::Value;
use crate::guest::Origin;
use crate::process::Binary;
use crate::screen::Screen;
use crate::style::{self, Note, Style};
use crate::target::{End, Target};
use crate::text;
use crate::variables::{self, Variables};
use crate::view::{self, Settings};

pub const USAGE: &str = "\
Usage: xio                      choose a target later with file or remote
       xio <binary> [args...]
       xio -r <host> <port>";

/// 질문과 의견을 받는 곳
const DISCUSSIONS: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/discussions");

/// 로고. 반 칸 블록으로 그린 18×16.
const LOGO: [&str; 8] = [
    " ▀▄               ",
    "  ▀█     ▄███████ ",
    "   ▀█▄ ▀▀▀▀  ██▀  ",
    "    ▀█▄    ▄█▀    ",
    "    ▄█▀    ▀█▄    ",
    "  ▄██  ▄▄▄▄ ▀█▄   ",
    " ███████▀     █▄  ",
    "               ▀▄ ",
];

type Line = Vec<(Style, String)>;

pub fn banner(target: Option<&Target>, screen: &mut Screen) {
    let title = vec![
        (style::BOLD, "XIO ".into()),
        (style::DIM, env!("CARGO_PKG_VERSION").into()),
    ];
    let subtitle = vec![(style::PLAIN, "Extended Input & Output for Pwnable".into())];
    let details = match target {
        Some(target) => describe(target),
        None => vec![vec![
            (style::COMMAND, "target  ".into()),
            (style::DIM, "none".into()),
        ]],
    };
    let words: &[(&str, &str)] = match target {
        Some(_) => &[
            ("run", " or "),
            ("interactive", " to start, "),
            ("help", " for everything else"),
        ],
        None => &[
            ("file", " PATH or "),
            ("remote", " HOST PORT to choose one, "),
            ("help", ""),
        ],
    };
    let hint = words.iter().flat_map(|&(word, text)| {
        [
            (style::COMMAND, word.to_string()),
            (style::DIM, text.to_string()),
        ]
    });
    let hint: Line = hint.collect();
    let feedback = vec![
        (style::DIM, "feedback  ".into()),
        (style::OPTION, DISCUSSIONS.into()),
    ];

    let put = |line: &Line, screen: &mut Screen| {
        for (style, text) in line {
            screen.put(*style, text);
        }
    };
    let widths = details.iter().map(|line| {
        let widths = line.iter().map(|(_, text)| text::text_width(text));
        widths.sum::<usize>()
    });
    let widest = widths.max().unwrap_or(0);
    // 로고 옆에 다 들어가면 나란히, 아니면 로고 아래에 둔다
    let beside = LOGO[0].chars().count() + 3 + widest.max(48) <= screen.cols();
    let below = " ".repeat(LOGO[0].chars().count());
    let below = beside.then_some(&below[..]);

    screen.newline();
    for (row, line) in LOGO.into_iter().chain(below).enumerate() {
        screen.put(style::LOGO, line);
        if beside {
            // 제목 두 줄, 빈 줄, 정보 세 줄, 빈 줄, 안내 두 줄. 마지막은 로고보다 아래다
            let item = match row {
                0 => Some(&title),
                1 => Some(&subtitle),
                3..=5 => details.get(row - 3),
                7 => Some(&hint),
                8 => Some(&feedback),
                _ => None,
            };
            if let Some(item) = item {
                screen.put(style::PLAIN, "   ");
                put(item, screen);
            }
        }
        screen.newline();
    }
    if !beside {
        for line in [&title, &subtitle]
            .into_iter()
            .chain(&details)
            .chain([&hint, &feedback])
        {
            screen.newline();
            put(line, screen);
        }
        screen.newline();
    }
    screen.newline();
}

/// 배너에 보일 대상.
fn describe(target: &Target) -> Vec<Line> {
    let binary = match target {
        Target::Server(server) => {
            return vec![vec![
                (style::COMMAND, "server  ".into()),
                (style::PLAIN, server.name()),
            ]];
        }
        Target::Binary(binary) => binary,
    };
    let mut path = vec![(style::COMMAND, "binary  ".into())];
    path.extend(view::text_pieces(binary.full_path().as_os_str().as_bytes()));
    let mut args = vec![(style::COMMAND, "args    ".into())];
    if binary.args.is_empty() {
        args.push((style::DIM, "none".into()));
    }
    for (i, arg) in binary.args.iter().enumerate() {
        if i > 0 {
            args.push((style::PLAIN, " ".into()));
        }
        args.extend(view::text_pieces(&quote(arg.as_bytes())));
    }
    let env = std::env::vars_os().count();
    let env = vec![
        (style::COMMAND, "env     ".into()),
        (style::NUMBER, env.to_string()),
        (style::DIM, " variables (show env)".into()),
    ];
    vec![path, args, env]
}

/// 셸에 친 것처럼 인자를 나눠 볼 수 있게 따옴표로 감싼다.
fn quote(arg: &[u8]) -> Vec<u8> {
    [b"'", arg, b"'"].concat()
}

pub fn exit_report(end: End) -> (Note, String) {
    let End::Exited(status) = end else {
        return (Note::Warn, "The server closed the connection".into());
    };
    if let Some(signal) = status.signal() {
        let name = signal_name(signal);
        let core = if status.core_dumped() {
            " (core dumped)"
        } else {
            ""
        };
        let text = format!("Killed by signal {signal} ({name}){core}");
        return (Note::Bad, text);
    }
    let code = status.code().unwrap_or_default();
    let note = if code == 0 { Note::Info } else { Note::Warn };
    (note, format!("Exited with code {code}"))
}

fn signal_name(signal: i32) -> &'static str {
    match signal {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGUSR2 => "SIGUSR2",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        libc::SIGXCPU => "SIGXCPU",
        libc::SIGXFSZ => "SIGXFSZ",
        libc::SIGSYS => "SIGSYS",
        _ => "unknown",
    }
}

/// XIO 안에서 또 띄운 XIO가 하는 말. 겹쳐 뜨면 어느 쪽에 있는지 알 수 없어 뜨지 않는다.
pub fn already_inside(origin: Origin, target: Option<&Target>) -> String {
    let back = match origin {
        Origin::OpenShell => Some("type exit to go back".to_string()),
        Origin::Command => None,
    };
    let choose = target.map(|target| format!("choose it there with: {}", target.command()));
    let hints: Vec<_> = back.into_iter().chain(choose).collect();
    match hints.is_empty() {
        true => "Already inside xio".into(),
        false => format!("Already inside xio, {}", hints.join(" and ")),
    }
}

pub fn spawn_error(target: &Binary, error: &io::Error) -> String {
    let name = target.name();
    match error.raw_os_error() {
        // 파일은 있는데 ENOENT면 없는 것은 그 파일이 지정한 로더다
        Some(libc::ENOENT) if target.full_path().exists() => {
            format!("cannot run {name}: its loader is missing (32-bit binary or patched ld path?)")
        }
        Some(libc::ENOENT) => format!("cannot run {name}: not found"),
        Some(libc::EACCES) => format!("cannot run {name}: permission denied (try chmod +x)"),
        Some(libc::ENOEXEC) => format!("cannot run {name}: this machine cannot execute it"),
        _ => format!("cannot run {name}: {error}"),
    }
}

pub fn settings(settings: Settings, histsize: usize, ignore_alarm: bool, screen: &mut Screen) {
    let raw = match settings.raw {
        None => "off".to_string(),
        Some(hex) => {
            let reverse = if hex.reverse { " -e" } else { "" };
            let plain = if hex.plain { " -p" } else { "" };
            format!("on{reverse}{plain}")
        }
    };
    let lineno = if settings.lineno { "on" } else { "off" };
    let ignore = if ignore_alarm { ALARM } else { "off" };
    for (name, value) in [
        ("raw", raw),
        ("lineno", lineno.into()),
        ("histsize", histsize.to_string()),
        ("ignore", ignore.into()),
    ] {
        screen.put(style::COMMAND, &format!("{name:<10}"));
        let style = if value == "off" {
            style::DIM
        } else {
            style::NUMBER
        };
        screen.put(style, &value);
        screen.newline();
    }
}

pub fn variables(variables: &Variables, screen: &mut Screen) {
    if variables.is_empty() {
        screen.put(style::DIM, "no variables, add one with set $name VALUE");
        screen.newline();
        return;
    }
    let widest = variables.names().map(|name| text::text_width(name)).max();
    for (name, value, step) in variables.iter() {
        screen.put(variables::color(name), &format!("${name}"));
        let gap = widest.unwrap_or(0) - text::text_width(name) + 2;
        screen.put(style::PLAIN, &" ".repeat(gap));
        match value {
            Value::Int { value, .. } => {
                view::print_integer(*value, screen);
                if let Some(step) = step {
                    screen.put(style::DIM, &format!(" step {step}"));
                }
                screen.newline();
            }
            // 변수마다 한 줄이 되게 줄바꿈도 \x0a로 보인다
            Value::Bytes { data, .. } if !data.is_empty() => {
                view::print_text(data, screen);
                screen.newline();
            }
            _ => view::print_value(value, Settings::default(), screen),
        }
    }
}

type Row = (&'static str, &'static str);

const COMMANDS: &[Row] = &[
    ("file PATH [ARGS]", "choose a binary to run"),
    ("remote HOST PORT", "choose a server to connect to"),
    ("run, r", "start the binary or connect, or start over"),
    (
        "interactive, ia",
        "type to the binary directly, Ctrl+C comes back",
    ),
    ("gdb", "attach gdb to the binary, quit gdb to come back"),
    (
        "gdb core",
        "open the last crash in gdb, where the binary died",
    ),
    ("send, s VALUE", "send bytes to the binary"),
    ("sendline, sl VALUE", "send bytes and a newline"),
    ("print, p VALUE", "show a value"),
    (
        "raw [-e] [-p] VALUE",
        "show its bytes in hex (-e reversed, -p no spaces)",
    ),
    (
        "set, unset",
        "raw [-e] [-p], lineno, histsize N, $name VALUE",
    ),
    (
        "set ignore alarm",
        "keep the binary running past its alarm, from the next run",
    ),
    (
        "set $+n N [step M]",
        "start at N and go up by M, or by 1, $-n goes down",
    ),
    (
        "show [vars|env]",
        "settings, $variables or environment variables",
    ),
    (
        "!COMMAND",
        "run it in your shell, with the whole rest of the line",
    ),
    ("!", "open your shell, exit it to come back"),
    ("quit, exit", "kill the binary and leave"),
];

const VALUES: &[Row] = &[
    ("'text' \"text\"", r"with \n \t \r \0 \\ \xNN"),
    (
        "{de ad be ef}",
        "bytes in hex, spaces and commas are optional",
    ),
    (
        "10 0x1f 0o17 0b11",
        "numbers, the 0 in the prefix is optional",
    ),
    ("$name", "variable"),
    (
        "$+n $-n",
        "counter, moves up or down after each line that sends it",
    ),
    ("@1", "most recent output, @2 is the one before"),
    ("@1[3] @1[2:4]", "its lines, from 1, end included"),
    ("@1[3][6:12]", "then bytes, from 0, end excluded"),
    ("@1[3][6:+8]", "or 8 bytes from there, ['<':+8] works too"),
    ("@1[3]['<':'>']", "or the bytes between two strings"),
];

const OPERATIONS: &[Row] = &[
    ("+ *", "join and repeat strings, add and multiply numbers"),
    (
        "- / // %",
        "numbers only, / may give a fraction and // rounds down",
    ),
    (
        "pack unpack",
        "8 bytes little-endian, also pack32 pack16 unpack32 unpack16",
    ),
    ("hex dec oct bin", "number to text, like 0x1f or 31"),
];

const CHAINS: &[Row] = &[
    ("A ; B", "A, then B"),
    (
        "A && B",
        "B only if A worked, a send fails if the binary ends",
    ),
    ("A || B", "B only if A failed"),
    (
        "Tab",
        "complete a command, a setting, a $name or a file, again to pick one",
    ),
];

const KEYS: &[Row] = &[
    ("Ctrl+C", "back to xio>"),
    ("Ctrl+V Ctrl+C", "send Ctrl+C to the binary"),
    ("Ctrl+V key", "type a control key as a byte"),
    (
        "Ctrl+D",
        "send without a newline, or end the input on an empty line",
    ),
];

pub fn commands(screen: &mut Screen) {
    section("Commands", COMMANDS, style::COMMAND, screen);
    section("Values", VALUES, style::TEXT, screen);
    section(
        "Operators and functions",
        OPERATIONS,
        style::FUNCTION,
        screen,
    );
    section("On one line", CHAINS, style::BOLD, screen);
    section("Keys while interactive", KEYS, style::REFERENCE, screen);
    screen.put(style::BOLD, "Questions and ideas");
    screen.newline();
    screen.put(style::OPTION, &format!("  {DISCUSSIONS}"));
    screen.newline();
}

fn section(title: &str, rows: &[Row], style: Style, screen: &mut Screen) {
    screen.put(style::BOLD, title);
    screen.newline();
    for (name, text) in rows {
        screen.put(style, &format!("  {name:<21}"));
        screen.put(style::PLAIN, text);
        screen.newline();
    }
}
