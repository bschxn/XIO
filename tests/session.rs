//! 실제 실행 파일을 pty 안에서 띄우고, 사람이 보는 화면을 확인한다.

#[path = "../src/sys.rs"]
#[allow(dead_code)]
mod sys;

use std::fs::File;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const XIO: &str = env!("CARGO_BIN_EXE_xio");
const PATIENCE: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// 작은 터미널
// ---------------------------------------------------------------------------

/// XIO가 쓰는 제어 시퀀스만 아는 터미널. 두 칸짜리 글자의 둘째 칸은 `\0`으로 채운다.
struct Terminal {
    cols: usize,
    lines: Vec<Vec<char>>,
    row: usize,
    col: usize,
}

impl Terminal {
    fn new(cols: usize) -> Self {
        Self {
            cols,
            lines: vec![Vec::new()],
            row: 0,
            col: 0,
        }
    }

    fn feed(&mut self, text: &str) {
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            match c {
                '\r' => self.col = 0,
                '\n' => self.go_down(),
                '\x08' => self.col = self.col.saturating_sub(1),
                '\x1b' => {
                    assert_eq!(chars.next(), Some('['), "unknown sequence");
                    let mut count = String::new();
                    let end = loop {
                        match chars.next().expect("unfinished sequence") {
                            c @ ('0'..='9' | ';') => count.push(c),
                            c => break c,
                        }
                    };
                    self.control(end, &count);
                }
                c => {
                    assert!(!c.is_control(), "{c:?} would garble a real terminal");
                    self.put(c);
                }
            }
        }
    }

    fn control(&mut self, end: char, params: &str) {
        let count = params.parse().unwrap_or(1);
        match end {
            'm' => {}
            'A' => self.row = self.row.checked_sub(count).expect("above the screen"),
            'B' => self.row += count,
            'C' => self.col = (self.col + count).min(self.cols - 1),
            'J' => {
                self.lines.truncate(self.row + 1);
                self.lines[self.row].truncate(self.col);
            }
            _ => panic!("unknown sequence {params}{end}"),
        }
    }

    fn go_down(&mut self) {
        self.row += 1;
        if self.row == self.lines.len() {
            self.lines.push(Vec::new());
        }
    }

    fn put(&mut self, c: char) {
        let width = if c >= '\u{1100}' && !matches!(c, '│' | '▀'..='█') {
            2
        } else {
            1
        };
        if self.col + width > self.cols {
            self.col = 0;
            self.go_down();
        }
        let line = &mut self.lines[self.row];
        line.resize(line.len().max(self.col + width), ' ');
        line[self.col] = c;
        if width == 2 {
            line[self.col + 1] = '\0';
        }
        self.col += width;
    }

    /// 첫 `xio>`부터의 화면. 배너는 뺀다.
    fn text(&self) -> String {
        let lines = self.lines.iter().map(|line| {
            let line: String = line.iter().filter(|&&c| c != '\0').collect();
            line.trim_end().to_string()
        });
        let lines: Vec<_> = lines.skip_while(|line| !line.starts_with("xio>")).collect();
        lines.join("\n").trim_end().to_string()
    }
}

// ---------------------------------------------------------------------------
// XIO와의 대화
// ---------------------------------------------------------------------------

/// 진짜 터미널처럼 줄바꿈이 줄 맨 앞으로 가는 pty. XIO가 띄우는 다른 프로그램이 이 설정을 쓴다.
fn open_terminal(cols: u16) -> (File, File) {
    let (pty, tty) = sys::open_pty(sys::Size { cols, rows: 50 }).unwrap();
    unsafe {
        let mut termios = std::mem::zeroed();
        sys::check(libc::tcgetattr(tty.as_raw_fd(), &mut termios)).unwrap();
        termios.c_oflag |= libc::OPOST | libc::ONLCR;
        sys::check(libc::tcsetattr(tty.as_raw_fd(), libc::TCSANOW, &termios)).unwrap();
    }
    (pty, tty)
}

struct Session {
    xio: Child,
    pty: File,
    tty: File,
    terminal: Terminal,
    /// 색까지 담긴 출력 전체
    output: String,
    partial: Vec<u8>,
}

impl Session {
    fn new(args: &[&str]) -> Self {
        Self::start(100, args, &[])
    }

    /// `sh -c`로 돌릴 스크립트를 대상으로 삼는다.
    fn script(script: &str) -> Self {
        Self::new(&["sh", "-c", script])
    }

    fn start(cols: u16, args: &[&str], env: &[(&str, &str)]) -> Self {
        let (pty, tty) = open_terminal(cols);
        let mut command = Command::new(XIO);
        command
            .args(args)
            .env_remove("NO_COLOR")
            .envs(env.iter().copied())
            .stdin(tty.try_clone().unwrap())
            .stdout(tty.try_clone().unwrap())
            .stderr(tty.try_clone().unwrap());
        unsafe {
            command.pre_exec(|| {
                sys::check(libc::setsid())?;
                sys::check(libc::ioctl(0, libc::TIOCSCTTY as _, 0))?;
                // XIO가 바이너리에게 최대치까지 올려 준다. 그것이 1이면 커널이 우분투의 크래시 수집기까지
                // 건너뛴다. 0이거나 더 크면 시험할 때마다 수집기가 돌고, 사용자가 모아 둔 코어를 밀어낸다
                let limit = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 1,
                };
                sys::check(libc::setrlimit(libc::RLIMIT_CORE, &limit))?;
                Ok(())
            });
        }
        let mut session = Self {
            xio: command.spawn().unwrap(),
            pty,
            tty,
            terminal: Terminal::new(cols.into()),
            output: String::new(),
            partial: Vec::new(),
        };
        session.until("\nxio>", |s| s.terminal.text().starts_with("xio>"));
        session
    }

    fn resize(&mut self, cols: u16) {
        sys::resize_pty(self.pty.as_raw_fd(), sys::Size { cols, rows: 50 }).unwrap();
        self.terminal.cols = cols.into();
    }

    fn keys(&mut self, keys: &str) {
        self.pty.write_all(keys.as_bytes()).unwrap();
    }

    /// 명령을 치고, 화면에 `expected`가 나타날 때까지 기다린다.
    fn command(&mut self, command: &str, expected: &str) {
        self.keys(command);
        self.keys("\r");
        self.expect(expected);
    }

    fn expect(&mut self, expected: &str) {
        self.until(expected, |s| s.terminal.text().contains(expected));
    }

    /// 화면이 `expected`로 끝날 때까지 기다린다.
    fn expect_end(&mut self, expected: &str) {
        self.until(expected, |s| s.terminal.text().ends_with(expected));
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                panic!("never saw {what:?} on:\n{}", self.terminal.text());
            }
            self.read(left);
        }
    }

    fn read(&mut self, timeout: Duration) {
        let mut fds = [sys::watch(self.pty.as_raw_fd(), libc::POLLIN)];
        sys::poll(&mut fds, Some(timeout)).unwrap();
        if fds[0].revents == 0 {
            return;
        }
        let mut buf = [0; 4096];
        let n = sys::read(self.pty.as_raw_fd(), &mut buf).unwrap();
        self.partial.extend(&buf[..n]);
        // 글자와 시퀀스가 잘리지 않은 데까지만 넘긴다
        let valid = match std::str::from_utf8(&self.partial) {
            Ok(text) => text,
            Err(e) => std::str::from_utf8(&self.partial[..e.valid_up_to()]).unwrap(),
        };
        let whole = match valid.rfind('\x1b') {
            Some(at) if !valid[at + 1..].contains(|c: char| c.is_ascii_alphabetic()) => at,
            _ => valid.len(),
        };
        let text = valid[..whole].to_string();
        self.partial.drain(..whole);
        self.terminal.feed(&text);
        self.output.push_str(&text);
    }

    /// 더 나올 것이 없을 만큼 잠깐 기다린 뒤의 화면.
    fn settled(&mut self) -> String {
        let deadline = Instant::now() + Duration::from_millis(150);
        while let left = deadline.saturating_duration_since(Instant::now())
            && !left.is_zero()
        {
            self.read(left);
        }
        self.terminal.text()
    }

    fn quit(mut self) -> i32 {
        self.keys("quit\r");
        self.wait()
    }

    fn wait(&mut self) -> i32 {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(status) = self.xio.try_wait().unwrap() {
                return status.code().expect("xio was killed");
            }
            assert!(Instant::now() < deadline, "xio does not end");
            self.read(Duration::from_millis(10));
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.xio.kill();
        let _ = self.xio.wait();
    }
}

/// `pid`처럼 실행마다 다른 숫자를 지운다.
fn without_pids(screen: &str) -> String {
    let mut parts = screen.split("(pid ");
    let mut text = parts.next().unwrap_or_default().to_string();
    for part in parts {
        text.push_str("(pid N");
        text.push_str(part.trim_start_matches(|c: char| c.is_ascii_digit()));
    }
    text
}

// ---------------------------------------------------------------------------
// 화면
// ---------------------------------------------------------------------------

#[test]
fn output_goes_above_the_line_being_typed() {
    let mut xio = Session::script(
        "printf loading; sleep .2; printf ' 1'; sleep .2; echo ' done'; printf 'name? '; read x; echo hi $x",
    );
    xio.command("run", "loading");
    xio.keys("sendline 'par");
    xio.expect_end("loading 1 done\nname?\nxio> sendline 'par");
    xio.keys("k'\r");
    xio.expect("Exited");
    assert_eq!(
        without_pids(&xio.settled()),
        "xio> run\n\
         [+] Running sh (pid N)\n\
         loading 1 done\n\
         name?\n\
         xio> sendline 'park'\n\
         hi park\n\
         [*] Exited with code 0\n\
         xio>"
    );
}

#[test]
fn long_lines_fold_and_unfold() {
    let script = "sleep .2; printf 12345678901234567890; sleep .2; echo '<'; printf end; read x";
    let mut xio = Session::start(20, &["sh", "-c", script], &[]);
    xio.command("run", "Running");
    xio.keys("print '한글abcdefghij' + 'klm'");
    // 화면 폭을 딱 채운 줄에 이어 쓴 글자는 다음 줄로 간다
    xio.expect_end("12345678901234567890\n<\nend\nxio> print '한글abcd\nefghij' + 'klm'");
    xio.keys(&"\x7f".repeat(16));
    xio.expect_end("end\nxio> print '한글abc");
    // 한 칸 남은 줄에 두 칸짜리 글자는 들어가지 못한다
    xio.keys("한");
    xio.expect_end("end\nxio> print '한글abc\n한");
    xio.keys("\x7f\x1b[H\x1b[3~\x1b[3~");
    xio.expect_end("end\nxio> int '한글abc");
}

#[test]
fn unreadable_bytes_are_spelled_out() {
    let mut xio = Session::script(
        r#"printf 'leak: \200\351\210\255m\177\n\001\t\000한글 \033[31mred\033[0m\r\n\355\225'; read x"#,
    );
    xio.command("run", "\\xed\\x95");
    let screen = xio.settled();
    assert!(
        screen.contains("leak: \\x80\\xe9\\x88\\xadm\\x7f\n"),
        "{screen}"
    );
    assert!(
        screen.contains("\\x01    \\x00한글 red\n\\xed\\x95\n"),
        "{screen}"
    );
    // de ad는 올바른 UTF-8이지만 앞 글자에 겹쳐 찍히는 기호라서, 글자로 내보내면 보이지 않는다
    xio.command("print {41 de ad 42}", "\nA\\xde\\xadB\nxio>");
    // 바이너리가 정한 색은 살아 있다
    assert!(xio.output.contains("\x1b[31mred"), "{:?}", xio.output);
}

#[test]
fn xio_speaks_in_color_unless_told_not_to() {
    let mut xio = Session::new(&["true"]);
    xio.command("run", "Exited");
    assert!(xio.output.contains("\x1b[0;1;36mr"), "{:?}", xio.output);
    assert!(xio.output.contains("\x1b[0;1;32m[+] "), "{:?}", xio.output);

    let mut plain = Session::start(100, &["true"], &[("NO_COLOR", "1")]);
    plain.command("run", "Exited");
    let is_param = |c: char| c.is_ascii_digit() || c == ';';
    let mut sequences = plain.output.split("\x1b[").skip(1);
    let color = sequences.find(|rest| rest.trim_start_matches(is_param).starts_with('m'));
    assert_eq!(color, None);
}

#[test]
fn hex_and_line_numbers() {
    let mut xio =
        Session::script(r"printf 'one\n\nABCDEFGHIJKLMNOPQ\nask? '; read x; printf 'ok\n'; read y");
    xio.command("set lineno", "xio> set lineno\nxio>");
    xio.command("run", "ask?");
    assert!(
        xio.settled()
            .contains("\n  1 │ one\n  2 │\n  3 │ ABCDEFGHIJKLMNOPQ\n  4 │ ask?\nxio>")
    );
    // `raw`로 본 출력은 `set raw`와 똑같이 줄마다, 줄바꿈까지 뒤집는다
    xio.command(
        "raw -ep @1",
        "\n  1 │ 0a656e6f\n  2 │ 0a\n  3 │ 0a51504f4e4d4c4b4a494847464544434241\n  4 │ 203f6b7361\nxio>",
    );
    xio.command(
        "raw -e @1[3:4]",
        "\n  3 │ 0a 51 50 4f 4e 4d 4c 4b  4a 49 48 47 46 45 44 43\n    │ 42 41\n  4 │ 20 3f 6b 73 61\nxio>",
    );
    // 출력의 줄이 아닌 값에서는 0a도 값의 일부이고 줄 번호가 없다
    xio.command("raw -e {41 0a 42 43}", "\n43 42 0a 41\nxio>");
    xio.command("raw -e @1[3][14:]", "\n51 50 4f\nxio>");
    xio.command("print 'a\\nb'", "\na\nb\nxio>");
    // 다음 입력 뒤의 출력은 새 칸이라 다시 1부터 센다
    xio.command("sendline 1", "\n  1 │ ok\nxio>");
    xio.command(
        "print @2[3:]",
        "\n  3 │ ABCDEFGHIJKLMNOPQ\n  4 │ ask?\nxio>",
    );
    xio.command("set raw", "set raw\nxio>");
    xio.command("run", "\n  4 │ 61 73 6b 3f 20\nxio>");
    assert!(xio.settled().contains(
        "\n  1 │ 6f 6e 65 0a\n  2 │ 0a\n  3 │ \
         41 42 43 44 45 46 47 48  49 4a 4b 4c 4d 4e 4f 50\n    │ 51 0a\n"
    ));
    xio.command("unset lineno", "unset lineno\nxio>");
    xio.command("set raw -e -p", "-p\nxio>");
    xio.command("run", "\n203f6b7361\nxio>");
    let lines = "\n0a656e6f\n0a\n0a51504f4e4d4c4b4a494847464544434241\n203f6b7361\nxio>";
    assert!(xio.settled().contains(lines));
    xio.command("raw -ep @1", lines);
    // `set raw`는 오는 출력에만 걸린다
    xio.command("print @1[1]", "\none\nxio>");
}

// ---------------------------------------------------------------------------
// 보내기와 직접 모드
// ---------------------------------------------------------------------------

#[test]
fn every_byte_arrives_as_sent() {
    let mut xio = Session::script("head -c 256 | od -An -v -tx1 | tr -d ' \\n'; read x");
    xio.command("run", "Running");
    let all: Vec<String> = (0..=255).map(|b: u8| format!("{b:02x}")).collect();
    xio.keys(&format!("send {{{}}}\r", all.join(" ")));
    let expected = all.concat();
    xio.until("all bytes", |s| {
        s.terminal.text().replace('\n', "").contains(&expected)
    });
}

#[test]
fn a_binary_that_does_not_read_does_not_block_xio() {
    let mut xio = Session::script("sleep .3; wc -c; echo finished");
    xio.command("run", "Running");
    xio.command("send 'A' * 3000000", "xio> send 'A' * 3000000\nxio>");
    xio.command("print 6*7", "42 (0x2a)");
    xio.command("interactive", "Interactive");
    xio.keys("\x04");
    xio.expect("3000000\nfinished\n[*] Exited with code 0\nxio>");
}

#[test]
fn typing_to_the_binary_directly() {
    let mut xio = Session::script(
        r"trap 'echo caught; exit 0' INT; while printf '> '; read -r x; do echo [$x]; done",
    );
    xio.command("interactive", "returns to xio>\n> $");
    xio.keys("hallo\x7f\x7f\x7f\x7fello 한글\x7f\r");
    xio.expect("> $ hello 한\n[hello 한]\n> $");
    xio.keys("unsent\x03");
    xio.expect_end("> $ unsent\nxio>");
    // 나와 있는 동안에도 살아 있고, 다시 들어가면 기다리던 질문이 보인다
    xio.command("sendline 'from xio'", "\n[from xio]\n>");
    xio.command(
        "ia",
        "xio> ia\n[*] Interactive, Ctrl+C returns to xio>\n> $",
    );
    xio.keys("\x16\x03");
    xio.expect_end("caught\n[*] Exited with code 0\nxio>");
}

#[test]
fn direct_input_is_marked_and_stays_below_the_output() {
    let mut xio =
        Session::script("read x; printf 'a\\n'; sleep .3; printf 'b\\nask? '; read y; echo [$y]");
    xio.command("ia", "returns to xio>\n$");
    xio.keys("one\r");
    xio.expect_end("\n$ one\na\n$");
    // 치는 도중에 나온 출력은 위로 가고, 끝나지 않은 줄에는 이어서 친다
    xio.keys("two");
    xio.expect_end("\n$ one\na\nb\nask? $ two");
    assert!(xio.output.contains("\x1b[0;1;31m$ "), "{:?}", xio.output);
    // 빈 줄에서 나오면 `$ `는 남지 않는다
    xio.keys("\x15\x03");
    xio.expect_end("\nask?\nxio>");
    xio.command("sl 'z'", "\n[z]\n[*] Exited with code 0");
}

#[test]
fn variables_are_listed_by_name() {
    let mut xio = Session::new(&["true"]);
    xio.command("show vars", "no variables, add one with set $name VALUE");
    xio.command("set $libc 0x10 + 8", "+ 8\nxio>");
    xio.command("set $b 'x\\ny'", "y'\nxio>");
    xio.command("show vars", "\n$b     x\\x0ay\n$libc  24 (0x18)\nxio>");
}

#[test]
fn a_counter_moves_after_each_line_that_sends_it() {
    let mut xio = Session::script("read x; echo ${#x}");
    xio.command("set $+n 3 step 2", "step 2\nxio>");
    let ran = |n| format!("\n[*] $+n = {n}\n{n}\n[*] Exited with code 0\nxio>");
    xio.command("r && sl 'A'*$+n", &ran(3));
    // 같은 줄을 다시 부르기만 하면 된다
    xio.keys("\x1b[A\r");
    xio.expect(&ran(5));
    // 보기만 하거나 보내지 못하면 그대로다
    xio.command("p $+n", "\n7 (0x7)\nxio>");
    xio.command(
        "sl $+n",
        "[-] not running, start it with run or interactive\nxio>",
    );
    xio.command("show vars", "\n$+n  7 (0x7) step 2\nxio>");
    xio.command("p $n", "[-] $n is not set, but $+n is\nxio>");
    xio.command("set $+n 'A'", "[-] $+n is a whole number\nxio>");
    xio.command(
        "set $+n 1 step 0",
        "[-] step is 1 or more, use $-n to go down\nxio>",
    );
    xio.command("p $+n", "\n7 (0x7)\nxio>");
}

#[test]
fn a_counter_keeps_its_value_within_a_line() {
    let mut xio = Session::script("while read x; do echo [$x]; done");
    xio.command("set $+i 0; set $-k -1; r", "Running sh");
    xio.command(
        "sl $+i && sl 'chunk' + $+i + $-k",
        "\n[*] $+i = 0\n[0]\n[*] $-k = -1\n[chunk-1]\nxio>",
    );
    xio.command("p $+i; p $-k", "\n1 (0x1)\n-2 (-0x2)\nxio>");
    // 직접 모드에서 돌아와 줄이 끝날 때까지는 같은 값이다
    xio.command("sl $+i && ia && p $+i", "\n[*] $+i = 1\n[1]\n");
    xio.expect("returns to xio>\n$");
    xio.keys("\x03");
    xio.expect_end("\n1 (0x1)\nxio>");
    // 기다리는 명령을 취소해도 보낸 것은 보낸 것이다
    xio.command("p $+i", "\n2 (0x2)\nxio>");
    xio.keys("sl $+i && p 'never'\r");
    xio.expect("\n[*] $+i = 2\n");
    xio.keys("\x03");
    xio.expect("quit or exit to leave\n");
    // 바이너리의 답은 취소한 뒤에 올 수도 있다
    xio.expect("\n[2]\n");
    xio.command("p $+i", "\n3 (0x3)\nxio>");
    assert!(!xio.settled().contains("\nnever"));
}

#[test]
fn typing_after_hex_output_leaves_a_gap() {
    let mut xio = Session::script("printf 'ask? '; read x; echo $x");
    xio.command("set raw", "set raw\nxio>");
    xio.command("ia", "\n61 73 6b 3f 20");
    // 지울 것이 없을 때 누른 Backspace나 화살표로 커서가 밀리면 안 된다
    xio.keys("\x7f\x7f\x1b[Ax\x7fhey");
    xio.expect_end("\n61 73 6b 3f 20 $ hey");
    xio.keys("\r");
    xio.expect("\n68 65 79 0a\n");
}

#[test]
fn a_closed_stdout_can_be_replaced_with_stdin() {
    let mut xio = Session::script("exec 1>&- 2>&-; read x; exec 1>&0; echo back $x; read y");
    xio.command("run", "Running");
    xio.command("sendline 'again'", "\nback again\nxio>");
}

#[test]
fn values_from_output_go_back_in() {
    let mut xio = Session::script(
        r#"printf 'hi\nleak: \300\170\126\064\022\177\n> '; head -c 8 | od -An -tx1; read x"#,
    );
    xio.command("run", "leak: \\xc0xV4\\x12\\x7f\n>");
    xio.command(
        "unpack @1[2]['leak: ':]",
        "\n139716164221120 (0x7f12345678c0)\nxio>",
    );
    xio.command("unpack @1[2]['leak: ':+2]", "\n30912 (0x78c0)\nxio>");
    xio.command(
        "p @1[2][:+4]",
        "[-] + needs a start to count from, like [8:+6]\nxio>",
    );
    xio.command("set $base unpack @1[2][6:] - 0x8c0", "0x8c0\nxio>");
    xio.command("send pack $base + 0x10", "\n 10 70 56 34 12 7f 00 00\nxio>");
}

// ---------------------------------------------------------------------------
// 실행과 종료
// ---------------------------------------------------------------------------

#[test]
fn control_c_at_the_prompt_tells_how_to_leave() {
    let mut xio = Session::new(&["true"]);
    xio.keys("\x03");
    xio.expect_end("xio>\n[*] Type quit or exit to leave\nxio>");
    xio.keys("print 1\x03");
    xio.expect_end("xio> print 1\n[*] Type quit or exit to leave\nxio>");
}

#[test]
fn chained_commands_follow_success_and_failure() {
    let mut xio = Session::new(&["true"]);
    for (line, output) in [
        ("p 1; p 2", "1 (0x1)\n2 (0x2)"),
        ("p 1 && p 2 || p 3", "1 (0x1)\n2 (0x2)"),
        (
            "nope && p 2 || p 3",
            "[-] unknown command nope (try help)\n3 (0x3)",
        ),
        (
            "p 1/0 || p 2 && p 3",
            "[-] division by zero\n2 (0x2)\n3 (0x3)",
        ),
        (
            "send 1 && p 2; p 3",
            "[-] not running, start it with run or interactive\n3 (0x3)",
        ),
        ("p 'a;b' + \"&&||\"", "a;b&&||"),
        ("p 1 &&", "[-] && needs a command after it"),
        ("set $a 5 && p $a+1", "6 (0x6)"),
    ] {
        xio.command(line, &format!("xio> {line}\n{output}\nxio>"));
        xio.settled();
    }
}

#[test]
fn a_send_that_kills_the_binary_is_a_failure() {
    let script = "read x; case $x in crash) kill -SEGV $$;; quit) exit 0;; esac; echo [$x]; read y";
    for (word, report) in [
        ("crash", "Killed by signal 11 (SIGSEGV)"),
        ("quit", "Exited with code 0"),
    ] {
        let mut xio = Session::script(script);
        xio.keys(&format!("r && sl '{word}' && p 1 || p 2\r"));
        xio.expect(&format!("{report}\n2 (0x2)\nxio>"));
    }
    let mut xio = Session::script(script);
    // 살아 있으면 성공이고, 다음 명령은 그 답을 볼 수 있다
    xio.command("r && sl 'fine' && p @1", "\n[fine]\n[fine]\nxio>");
}

#[test]
fn a_chain_goes_on_after_interactive() {
    let mut xio = Session::script("printf 'q? '; read x; echo [$x]; read y");
    xio.command("r && ia && p 7", "returns to xio>\nq? $");
    xio.keys("hi\r");
    xio.expect_end("[hi]\n$");
    xio.keys("\x03");
    xio.expect_end("[hi]\n7 (0x7)\nxio>");
}

#[test]
fn lines_typed_ahead_wait_for_the_chain() {
    let mut xio = Session::script("read x; echo [$x]; read y; echo [$y]; read z");
    xio.keys("r; sl 1; p 2\rp 3\r");
    xio.expect("\n[1]\n2 (0x2)\nxio> p 3\n3 (0x3)\nxio>");
}

#[test]
fn tab_completes() {
    let mut xio = Session::new(&["true"]);
    xio.keys("inter\t");
    xio.expect_end("xio> interactive");
    xio.keys("\x15set $payload 1; show v\t\r");
    xio.expect("xio> set $payload 1; show vars\n$payload  1 (0x1)\nxio>");
    xio.keys("p 2*$pa\t+1\r");
    xio.expect("xio> p 2*$payload+1\n3 (0x3)\nxio>");
    // 후보가 여럿이면 치던 줄 아래에 보여 준다
    xio.keys("p 1 && se\t");
    xio.expect_end("\nxio> p 1 && se\nsend  sendline  set");
}

#[test]
fn tab_picks_from_one_list() {
    let mut xio = Session::script("sleep .5; echo woke; read x");
    xio.command("run", "Running");
    xio.keys("set \t");
    xio.expect_end("\nxio> set\nhistsize  ignore  lineno  raw");
    // 다시 눌러도 목록은 하나이고, 고르는 것이 줄에 적힌다
    xio.keys("\t\t\t");
    xio.expect_end("\nxio> set lineno\nhistsize  ignore  lineno  raw");
    assert!(xio.output.contains("\x1b[0;7mlineno"));
    // 바이너리 출력은 그 위에 끼어든다
    xio.expect_end("\nwoke\nxio> set lineno\nhistsize  ignore  lineno  raw");
    // Enter는 고르기를 끝낼 뿐이고 한 번 더 눌러야 실행한다
    xio.keys("\r");
    xio.expect_end("\nwoke\nxio> set lineno");
    xio.command("", "\nxio> set lineno\nxio>");
    // Shift+Tab은 거꾸로, 화살표는 옆 칸으로, Esc는 치던 대로
    xio.keys("unset \t\x1b[Z");
    xio.expect_end("\nxio> unset raw\nhistsize  ignore  lineno  raw");
    xio.keys("\x1b[D");
    xio.expect_end("\nxio> unset lineno\nhistsize  ignore  lineno  raw");
    xio.keys("\x1b");
    xio.expect_end("\nxio> unset");
    // 치는 동안은 목록을 보면서 칠 수 있고, 실행하면 사라진다
    xio.keys("\tlin");
    xio.expect_end("\nxio> unset lin\nhistsize  ignore  lineno  raw");
    xio.keys("\t");
    xio.expect_end("\nxio> unset lineno");
    xio.keys("\x15p 1; se\t\x7f\x7f\r");
    xio.expect_end("\nxio> p 1;\n1 (0x1)\nxio>");
    assert!(!xio.settled().contains("histsize"));
    // 목록이 열린 채로 끝나도 화면에 남지 않는다
    xio.keys("se\t");
    xio.expect_end("\nsend  sendline  set");
    unsafe { libc::kill(xio.xio.id() as i32, libc::SIGTERM) };
    xio.wait();
    assert!(xio.settled().ends_with("\nxio> se"));
}

#[test]
fn a_list_follows_a_folded_line() {
    let mut xio = Session::start(20, &["true"], &[]);
    xio.keys("p 1234567890+1234; se\t");
    let line = "xio> p 1234567890+12\n34; se";
    xio.expect_end(&format!("{line}\nsend  sendline  set"));
    xio.keys("\t\t\t\t\t");
    xio.expect_end(&format!("{line}ndline\nsend  sendline  set"));
    xio.keys("\x1b");
    xio.expect_end(line);
    // 줄이 꽉 차면 커서가 아랫줄에 있으므로 목록은 그다음 줄에 온다
    xio.keys("\x15p 12345678901; se\t");
    xio.expect_end("xio> p 12345678901;\nse\nsend  sendline  set");
    xio.keys("\x15p 123456789; se\t");
    xio.expect_end("xio> p 123456789; se\n\nsend  sendline  set");
    xio.keys("\x03");
    xio.expect_end("xio> p 123456789; se\n[*] Type quit or exi\nt to leave\nxio>");
}

#[test]
fn the_banner_and_help_tell_where_to_talk() {
    let address = "https://github.com/bschxn/XIO/discussions";
    for cols in [100, 80, 60] {
        let mut xio = Session::start(cols, &["true"], &[]);
        xio.settled();
        let all: Vec<String> = xio
            .terminal
            .lines
            .iter()
            .map(|l| l.iter().collect())
            .collect();
        assert!(
            all.iter().any(|line| line.contains(address)),
            "{cols}: {all:#?}"
        );
        xio.command("help", &format!("\n  {address}\nxio>"));
    }
}

#[test]
fn says_goodbye() {
    for keys in ["quit\r", "exit\r", "\x04"] {
        let mut xio = Session::new(&["true"]);
        xio.keys(keys);
        xio.expect_end("\n[*] Bye!");
        assert_eq!(xio.wait(), 0);
    }
}

#[test]
fn nothing_runs_until_asked() {
    let mut xio = Session::script("echo started; read x");
    assert_eq!(xio.settled(), "xio>");
    xio.command(
        "send 1",
        "[-] not running, start it with run or interactive",
    );
    xio.command("run", "started");
    xio.command("run", "[*] Killed the previous run");
}

#[test]
fn exit_codes_follow_the_last_run() {
    for (script, report, code) in [
        ("exit 0", "[*] Exited with code 0", 0),
        ("exit 7", "[!] Exited with code 7", 7),
        ("kill -SEGV $$", "[-] Killed by signal 11 (SIGSEGV)", 139),
        ("echo waiting; sleep 100", "waiting", 0),
    ] {
        let mut xio = Session::script(script);
        xio.command("run", report);
        assert_eq!(xio.quit(), code, "{script}");
    }
    assert_eq!(Session::new(&["true"]).quit(), 0);
}

#[test]
fn quitting_kills_what_the_binary_started() {
    let mut xio = Session::script("sleep 100 & echo child $! ; read x");
    xio.command("run", "child");
    let screen = xio.settled();
    let after = screen.split("child ").nth(1).unwrap();
    let pid: i32 = after.split_whitespace().next().unwrap().parse().unwrap();
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        0,
        "the child should be alive"
    );
    assert_eq!(xio.quit(), 0);
    let deadline = Instant::now() + PATIENCE;
    // 고아가 된 자식은 init이 거둘 때까지 잠깐 좀비로 남는다
    while unsafe { libc::kill(pid, 0) } == 0 {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        if stat.contains(") Z ") {
            break;
        }
        assert!(Instant::now() < deadline, "the child is still alive");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_binary_may_leave_a_core_file() {
    let mut xio = Session::script("grep 'core file' /proc/self/limits; read x; kill -SEGV $$");
    xio.command("run", "Max core file size        1                    1");
    xio.command("gdb core", "[-] no crash to open yet");
    // 시험 환경에서는 코어가 남지 않으므로 열 수 있다고도 하지 않는다
    xio.command(
        "sl && p 1 || gdb core",
        "(SIGSEGV)\n[-] no crash to open yet",
    );
}

#[test]
fn an_alarm_can_be_ignored() {
    let hint = "[*] set ignore alarm keeps it running past its alarm";
    let mut xio = Session::script("read x; kill -ALRM $$; echo still here; read y");
    xio.command("run", "Running");
    xio.command(
        "sl",
        &format!("[-] Killed by signal 14 (SIGALRM)\n{hint}\nxio>"),
    );
    xio.command("set ignore alarm", "xio> set ignore alarm\nxio>");
    xio.command("show", "\nignore    alarm\nxio>");
    xio.command("run", "Running");
    xio.command("sl", "\nstill here\nxio>");
    // 돌고 있는 것에는 걸 수 없다
    xio.command(
        "unset ignore",
        "\n[*] ignore takes effect from the next run\nxio>",
    );
    xio.command("show", "\nignore    off\nxio>");
    xio.command("run", "Running");
    xio.command("sl", &format!("(SIGALRM)\n{hint}\nxio>"));
}

/// 바이너리가 핸들러를 달아도 막힌 채로 있다.
#[test]
fn an_ignored_alarm_does_not_reach_a_handler() {
    let script =
        "trap 'echo TIME OUT; exit 1' ALRM; read x; kill -ALRM $$; echo still here; read y";
    let mut xio = Session::script(script);
    xio.command("run", "Running");
    xio.command("sl", "\nTIME OUT\n[!] Exited with code 1\nxio>");
    xio.command("set ignore alarm", "xio> set ignore alarm\nxio>");
    xio.command("run", "Running");
    xio.command("sl", "\nstill here\nxio>");
}

/// 디버거가 붙은 바이너리는 죽여도 디버거가 놓아줄 때까지 사라지지 않는다.
#[cfg(target_os = "linux")]
#[test]
fn an_attached_debugger_does_not_block_xio() {
    let mut xio = Session::script("echo started; read x");
    xio.command("run", "started");
    let screen = xio.settled();
    let pid = screen
        .split("(pid ")
        .nth(1)
        .and_then(|s| s.split(')').next());
    let pid: libc::pid_t = pid.unwrap().parse().unwrap();
    unsafe {
        let attached = libc::ptrace(libc::PTRACE_ATTACH, pid, 0usize, 0usize);
        sys::check(attached as i32).unwrap();
        sys::check(libc::waitpid(pid, std::ptr::null_mut(), 0)).unwrap();
    }
    xio.command(
        "run",
        &format!("Killed the previous run (pid {pid})\n[+] Running sh"),
    );
    assert_eq!(xio.quit(), 0);
    unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) };
}

#[test]
fn a_flood_of_output_leaves_room_for_commands() {
    let mut xio = Session::script("yes flood");
    xio.command("run", "flood\nflood");
    xio.keys("quit\r");
    assert_eq!(xio.wait(), 0);
}

#[test]
fn the_terminal_is_given_back() {
    let settings = |file: &File| {
        let mut termios: libc::termios = unsafe { std::mem::zeroed() };
        sys::check(unsafe { libc::tcgetattr(file.as_raw_fd(), &mut termios) }).unwrap();
        (
            termios.c_iflag,
            termios.c_oflag,
            termios.c_lflag,
            termios.c_cc,
        )
    };
    for signal in [None, Some(libc::SIGTERM), Some(libc::SIGHUP)] {
        let (_pty, fresh) = open_terminal(80);
        let mut xio = Session::new(&["cat"]);
        xio.command("run", "Running");
        assert_ne!(settings(&xio.tty), settings(&fresh));
        match signal {
            None => xio.keys("\x04"),
            Some(signal) => {
                unsafe { libc::kill(xio.xio.id() as i32, signal) };
            }
        }
        assert_eq!(xio.wait(), signal.map_or(0, |signal| 128 + signal));
        assert_eq!(settings(&xio.tty), settings(&fresh), "{signal:?}");
    }
}

#[test]
fn problems_before_running() {
    let run = |args: &[&str]| {
        let output = Command::new(XIO).args(args).output().unwrap();
        let text = String::from_utf8(output.stderr).unwrap();
        (output.status.code(), text)
    };
    for args in [&["-r"][..], &["-r", "a"], &["-r", "a", "1", "2"], &["-x"]] {
        let (code, text) = run(args);
        assert_eq!(code, Some(2));
        assert!(text.contains("Usage: xio "), "{text}");
    }
    assert_eq!(
        run(&["-r", "localhost", "0"]),
        (
            Some(2),
            "Error: 0 is not a port, it goes from 1 to 65535\n".into()
        )
    );
    assert_eq!(
        run(&["./no-such-file"]),
        (Some(2), "Error: ./no-such-file: not found\n".into())
    );
    assert_eq!(
        run(&["/tmp"]),
        (Some(2), "Error: /tmp: is a directory\n".into())
    );
    assert_eq!(
        run(&["true"]),
        (
            Some(2),
            "Error: xio needs a terminal for input and output\n".into()
        )
    );
}

#[test]
fn a_binary_for_another_machine_is_refused() {
    let path = std::env::temp_dir().join(format!("xio-test-{}", std::process::id()));
    std::fs::write(&path, b"\x7fELF not really").unwrap();
    let shown = path.to_str().unwrap().to_string();
    Command::new("chmod").args(["+x", &shown]).status().unwrap();
    let mut xio = Session::new(&[&shown]);
    xio.command("run", "this machine cannot execute it");
    std::fs::remove_file(path).unwrap();
}

// ---------------------------------------------------------------------------
// 대상 고르기
// ---------------------------------------------------------------------------

#[test]
fn a_target_can_be_chosen_later() {
    let mut xio = Session::new(&[]);
    for command in ["run", "ia", "gdb"] {
        xio.command(
            command,
            &format!("xio> {command}\n[-] no target, choose one with file or remote\nxio>"),
        );
    }
    xio.command("file ./nope", "[-] ./nope: not found");
    xio.command(
        "file sh -c 'echo \"one $0\"; read x' two",
        "[*] Target is sh, start it with run or interactive",
    );
    xio.command("run", "\none two\n");
    xio.command(
        "file sh -c 'echo three; read x'",
        "[*] Target is sh from the next run",
    );
    xio.command("run", "[*] Killed the previous run (pid ");
    xio.expect("\nthree\n");
    assert_eq!(xio.quit(), 0);
}

/// 한 번 이어질 때마다 `serve`를 부르는 서버의 포트.
fn server(times: usize, serve: fn(std::net::TcpStream)) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming().take(times) {
            serve(stream.unwrap());
        }
    });
    port
}

#[test]
fn a_server_is_talked_to_like_a_binary() {
    let port = server(2, |mut stream| {
        stream.write_all(b"name? ").unwrap();
        let mut buf = [0; 64];
        let n = stream.read(&mut buf).unwrap();
        stream.write_all(b"hi ").unwrap();
        stream.write_all(&buf[..n]).unwrap();
        // 끊길 때까지 기다린다
        let _ = stream.read(&mut buf);
    });
    let mut xio = Session::new(&["-r", "localhost", &port]);
    assert_eq!(xio.settled(), "xio>", "nothing connects until asked");
    xio.command("gdb", "[-] gdb needs a local binary");
    xio.command("run", &format!("[+] Connected to localhost:{port}\nname?"));
    xio.command("sl 'bob' && p @1", "hi bob\nhi bob\nxio>");
    xio.command("ia", "returns to xio>");
    xio.keys("\x03");
    // 다시 연결하면 새 연결이다
    xio.command("run", &format!("Disconnected from localhost:{port}"));
    xio.command("sl 'ann'", "hi ann");
    xio.keys("quit\r");
    assert_eq!(xio.wait(), 0);
}

#[test]
fn a_closed_connection_is_a_failure() {
    let port = server(2, |mut stream| {
        stream.write_all(b"last words").unwrap();
        let _ = stream.read(&mut [0; 64]);
    });
    let mut xio = Session::new(&[]);
    xio.command(&format!("remote 127.0.0.1 {port}"), "Target is 127.0.0.1:");
    xio.command(
        "r && s 'x' && p 1 || p 2",
        "last words\n[!] The server closed the connection\n2 (0x2)\nxio>",
    );
    xio.command("s 'x'", "[-] not running");
    // 직접 모드에서 끊기면 xio>로 돌아온다
    xio.command("ia", "words$");
    xio.keys("x\r");
    xio.expect_end("[!] The server closed the connection\nxio>");
}

#[test]
fn servers_that_cannot_be_reached() {
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let mut xio = Session::new(&[]);
    xio.keys(&format!("remote 127.0.0.1 {port}; r && p 1 || p 2\r"));
    xio.expect(&format!(
        "[-] cannot connect to 127.0.0.1:{port}: connection refused\n2 (0x2)\nxio>"
    ));

    // 받아 주지 않는 서버: 대기열을 채우면 다음 연결은 답을 못 받는다
    let full = TcpListener::bind("127.0.0.1:0").unwrap();
    sys::check(unsafe { libc::listen(full.as_raw_fd(), 0) }).unwrap();
    let address = full.local_addr().unwrap();
    let _waiting = std::net::TcpStream::connect(address).unwrap();
    xio.command(
        &format!("remote 127.0.0.1 {}", address.port()),
        &format!("Target is {address}, start it"),
    );
    xio.keys("r && p 3\r");
    xio.expect(&format!("[*] Connecting to {address}"));
    assert!(!xio.settled().contains("gave up"));
    xio.keys("\x03");
    xio.expect_end("[-] gave up connecting\nxio>");
}

// ---------------------------------------------------------------------------
// gdb
// ---------------------------------------------------------------------------

/// 받은 인자와 바이너리의 상태를 말하고, 한 줄을 받으면 끝나는 가짜 gdb로 XIO 쪽만 확인한다.
#[cfg(target_os = "linux")]
#[test]
fn gdb_borrows_the_terminal() {
    let dir = std::env::temp_dir().join(format!("xio-gdb-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let gdb = dir.join("gdb");
    let script = "#!/bin/sh\n\
        trap 'echo interrupted' INT\n\
        echo \"gdb $1 $2 $(cut -d' ' -f3 /proc/$3/stat)$(test -f \"$5\" && echo \" $(cat $5)\")\"\n\
        while :; do read word || continue; case $word in quit) exit;; kill) kill -KILL $3;; *) echo \"<$word>\";; esac; done\n";
    std::fs::write(&gdb, script).unwrap();
    Command::new("chmod").arg("+x").arg(&gdb).status().unwrap();
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
    let binary = "while read x; do echo [$x]; done";
    let mut xio = Session::start(100, &["sh", "-c", binary], &[("PATH", &path)]);

    // 돌고 있지 않으면 멈춘 채로 띄우고, 닫으면 움직인다
    let paused = "gdb -q -p T handle SIGSTOP nostop noprint nopass";
    xio.command("gdb && sl 1 && p @1", paused);
    xio.keys("hello\r");
    xio.expect("<hello>");
    xio.keys("\x03");
    xio.expect("interrupted");
    xio.keys("quit\r");
    xio.expect("\n[1]\n[1]\nxio>");
    // 돌고 있으면 그대로 붙는다
    xio.command("gdb", "gdb -q -p S");
    xio.keys("quit\r");
    xio.expect_end("gdb -q -p S\nxio>");
    xio.command("sl 2", "\n[2]\n");
    // gdb 안에서 끝난 것은 닫은 뒤에 알린다
    xio.command("gdb", "[2]\nxio> gdb\n");
    xio.expect_end("gdb -q -p S");
    xio.keys("kill\r");
    assert!(!xio.settled().contains("Killed by"));
    xio.keys("quit\r");
    xio.expect_end("[-] Killed by signal 9 (SIGKILL)\nxio>");
    // gdb가 열려 있어도 XIO를 끝낼 수 있다
    xio.keys("gdb\r");
    xio.expect_end(paused);
    unsafe { libc::kill(xio.xio.id() as i32, libc::SIGTERM) };
    assert_eq!(xio.wait(), 128 + libc::SIGTERM);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shell_commands_borrow_the_terminal() {
    let binary = "while read x; do echo [$x]; done";
    let mut xio = Session::start(100, &["sh", "-c", binary], &[("SHELL", "/bin/sh")]);
    // 기호는 모두 셸이 처리한다
    xio.command(
        "!echo a b | tr a-z A-Z; false || echo 'x;  y' && echo z",
        "\nA B\nx;  y\nz\nxio>",
    );
    // 줄 중간에서 끝난 출력도 프롬프트에 가리지 않는다
    xio.command("!printf half", "!printf half\nhalf\nxio>");
    xio.command(
        &format!("!printf %0100d 0; echo; echo {}", "."),
        "0\n.\nxio>",
    );
    xio.command("p !ls", "[-] ! runs a shell command, but only at the start");

    // 이어 쓴 명령 뒤에도 쓸 수 있고, 바이너리는 그대로다
    xio.command(
        "r && sl 1 && !echo shell && echo more",
        "\nshell\nmore\nxio>",
    );
    xio.command("sl 2 && p @1", "[2]\n[2]\nxio>");

    // 터미널로 입력을 받고, Ctrl+C는 셸 명령만 끝낸다
    xio.keys("!echo ready; read word; echo \"<$word>\"; sleep 100\r");
    xio.expect("\nready");
    xio.keys("hello\r");
    xio.expect_end("<hello>");
    // dash는 `read`를 막 끝낸 순간의 Ctrl+C를 놓치곤 한다. `sleep`이 뜰 때까지 기다린다
    xio.settled();
    xio.keys("\x03");
    xio.expect_end("\nxio>");
    xio.command("sl 3", "\n[3]\n");
    assert_eq!(xio.quit(), 0);
}

#[test]
fn a_shell_opens_until_it_is_closed() {
    let binary = "while read x; do echo [$x]; stty size </dev/tty; done";
    let env = [("SHELL", "/bin/sh"), ("PS1", "sh: "), ("ENV", "")];
    let mut xio = Session::start(100, &["sh", "-c", binary], &env);
    xio.command("r && sl 1", "\n[1]\n50 100\n");
    xio.command(
        "!",
        "xio> !\n[*] Opening sh, exit it to come back to xio>\nsh:",
    );
    // 한 셸이 이어지고, Ctrl+C는 셸이 받는다
    xio.keys("word=kept; cd /usr\r");
    xio.expect_end("\nsh: sh:");
    xio.keys("\x03");
    // `^C`를 그리는 셸도 있다
    xio.expect_end("\nsh:");
    xio.keys("echo $word $PWD\r");
    xio.expect_end("\nsh: kept /usr\nsh:");
    // 그동안 창 크기가 바뀌어도 바이너리가 안다
    xio.resize(90);
    xio.keys("exit 3\r");
    xio.expect_end("\nsh:\nxio>");
    xio.command("sl 2 && p @1", "\n[2]\n50 90\n[2]\n50 90\nxio>");
    // Ctrl+D로도 닫는다
    xio.keys("p 1; !\r");
    xio.expect_end("come back to xio>\nsh:");
    xio.keys("\x04");
    xio.command("p 7", "xio> p 7\n7 (0x7)\nxio>");
    // 셸이 열려 있어도 XIO를 끝낼 수 있다
    xio.keys("!\r");
    xio.expect_end("come back to xio>\nsh:");
    unsafe { libc::kill(xio.xio.id() as i32, libc::SIGTERM) };
    assert_eq!(xio.wait(), 128 + libc::SIGTERM);
}

#[test]
fn output_waits_for_the_shell() {
    let env = [("SHELL", "/bin/sh"), ("PS1", "sh: "), ("ENV", "")];
    let script = "read x; sleep 0.3; echo early; exit 3";
    let mut xio = Session::start(100, &["sh", "-c", script], &env);
    xio.keys("r; sl 1; !\r");
    xio.expect_end("\nsh:");
    std::thread::sleep(Duration::from_millis(500));
    let screen = xio.settled();
    assert!(!screen.contains("early"), "{screen}");
    xio.keys("exit\r");
    xio.expect_end("\nsh:\nearly\n[!] Exited with code 3\nxio>");
}

#[test]
fn xio_does_not_open_inside_itself() {
    let dir = std::env::temp_dir().join(format!("xio inside {}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let binary = dir.join("vuln");
    std::fs::write(&binary, "#!/bin/sh\necho ran $1\n").unwrap();
    Command::new("chmod")
        .arg("+x")
        .arg(&binary)
        .status()
        .unwrap();
    let env = [("SHELL", "/bin/sh"), ("PS1", "sh: "), ("ENV", "")];
    let mut xio = Session::start(200, &["true"], &env);

    // `!명령`은 끝나면 저절로 돌아오므로 나가라고 하지 않는다
    xio.command(&format!("!{XIO}"), "\nAlready inside xio\nxio>");
    xio.command(
        &format!("!{XIO} -r localhost 80; echo $?"),
        "\nAlready inside xio, choose it there with: remote localhost 80\n2\nxio>",
    );
    xio.command(&format!("!{XIO} --version"), "\nxio 0.1.0\nxio>");

    xio.keys("!\r");
    xio.expect_end("come back to xio>\nsh:");
    xio.keys(&format!("{XIO}\r"));
    xio.expect_end("\nsh: Already inside xio, type exit to go back\nsh:");
    // 셸이 여러 겹이어도, 다른 폴더에 있어도 된다
    xio.keys(&format!(
        "sh\rcd '{}'\r{XIO} ./vuln 'a b' ''\r",
        dir.display()
    ));
    let choose = format!("file '{}/vuln' 'a b' ''", dir.display());
    xio.expect(&format!("go back and choose it there with: {choose}\nsh:"));
    xio.keys("exit\r");
    xio.settled();
    xio.keys("exit\r");
    xio.expect_end("\nxio>");
    // 알려 준 명령은 그대로 칠 수 있다
    xio.command(&format!("{choose}; r"), "\nran a b\n");
    assert_eq!(xio.quit(), 0);
    std::fs::remove_dir_all(dir).unwrap();
}

fn find_zsh() -> Option<&'static str> {
    let paths = ["/usr/bin/zsh", "/bin/zsh"];
    let mut paths = paths.into_iter();
    paths.find(|path| std::path::Path::new(path).exists())
}

#[test]
fn zsh_opens_with_the_zshrc() {
    let Some(zsh) = find_zsh() else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("xio-open-zsh-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    // 줄 편집기는 시험용 터미널이 모르는 시퀀스를 쓴다
    let settings = "unsetopt zle prompt_sp prompt_cr\nPS1='zsh: '\nalias hi='echo hello'\n";
    std::fs::write(dir.join(".zshrc"), settings).unwrap();
    let home = dir.to_str().unwrap();
    let env = [("SHELL", zsh), ("HOME", home), ("ZDOTDIR", home)];
    let mut xio = Session::start(100, &[], &env);
    xio.command("!", "Opening zsh, exit it to come back to xio>\nzsh:");
    xio.keys("hi\r");
    xio.expect_end("\nzsh: hello\nzsh:");
    xio.keys("exit\r");
    xio.expect_end("\nzsh:\nxio>");
    // 새로 바꾼 셸은 터미널을 돌려주지 않고 끝난다
    xio.keys("p 1; !\r");
    xio.expect_end("come back to xio>\nzsh:");
    xio.keys("exec zsh\r");
    xio.expect_end("\nzsh: zsh:");
    xio.keys("exit\r");
    xio.expect_end("\nzsh: zsh:\nxio>");
    xio.command("p 7", "\n7 (0x7)\nxio>");
    assert_eq!(xio.quit(), 0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn zsh_commands_know_the_zshrc() {
    let Some(zsh) = find_zsh() else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("xio-zsh-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let settings =
        "alias hi='echo hello'\nshout() { echo \"$1!!\" }\nHISTFILE=~/past\nSAVEHIST=9\n";
    std::fs::write(dir.join(".zshrc"), settings).unwrap();
    std::fs::write(dir.join("past"), "old\n").unwrap();
    let home = dir.to_str().unwrap();
    let env = [("SHELL", zsh), ("HOME", home), ("ZDOTDIR", home)];
    let mut xio = Session::start(100, &[], &env);
    xio.command("!hi | tr a-z A-Z && shout 'a!!'", "\nHELLO\na!!!!\nxio>");
    // Ctrl+C는 도는 명령을 끝내고 xio>로 돌아온다
    xio.keys("!hi you; sleep 100; hi again\r");
    xio.expect("\nhello you");
    xio.settled();
    xio.keys("\x03");
    xio.expect_end("\nxio>");
    assert!(!xio.settled().contains("hello again"));
    xio.command("p 1", "1 (0x1)\nxio>");
    // 터미널에서 쓰던 명령 히스토리는 건드리지 않는다
    assert_eq!(std::fs::read_to_string(dir.join("past")).unwrap(), "old\n");
    // 셸 명령이 돌고 있어도 XIO를 끝낼 수 있다
    xio.keys("!hi there; sleep 100\r");
    xio.expect("\nhello there");
    unsafe { libc::kill(xio.xio.id() as i32, libc::SIGTERM) };
    assert_eq!(xio.wait(), 128 + libc::SIGTERM);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn output_waits_for_the_shell_command() {
    let binary = "read x; sleep 0.3; echo early; exit 3";
    let mut xio = Session::start(100, &["sh", "-c", binary], &[("SHELL", "/bin/sh")]);
    xio.command("r", "Running");
    // 바이너리는 셸 명령이 도는 동안 답하고 끝난다
    xio.keys("sl 1; !echo first; read x; echo last\r");
    xio.expect("first");
    std::thread::sleep(Duration::from_millis(500));
    let screen = xio.settled();
    let shown = screen.rsplit("first").next().unwrap();
    assert!(
        !shown.contains("early") && !shown.contains("Exited"),
        "{screen}"
    );
    xio.keys("\r");
    xio.expect_end("[!] Exited with code 3\nxio>");
    // 셸 명령이 돌고 있어도 XIO를 끝낼 수 있다
    xio.keys("!echo waiting; sleep 100\r");
    xio.expect("\nwaiting");
    unsafe { libc::kill(xio.xio.id() as i32, libc::SIGTERM) };
    assert_eq!(xio.wait(), 128 + libc::SIGTERM);
}

#[test]
fn tab_finds_files() {
    let dir = std::env::temp_dir().join(format!("xio-files-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub dir")).unwrap();
    for name in ["vuln", "vuln.c", "sub dir/target"] {
        std::fs::write(dir.join(name), "#!/bin/sh\necho ran $1\n").unwrap();
    }
    for name in ["vuln", "sub dir/target"] {
        Command::new("chmod")
            .arg("+x")
            .arg(dir.join(name))
            .status()
            .unwrap();
    }
    let mut xio = Session::start(100, &[], &[("HOME", dir.to_str().unwrap())]);
    xio.command("p 1", "1 (0x1)\nxio>");
    xio.keys("file ~/\t");
    xio.expect_end("\nxio> file ~/\nsub dir/  vuln  vuln.c");
    // 실행 파일과 폴더는 색이 다르다
    assert!(xio.output.contains("\x1b[0;1;34msub dir/"));
    assert!(xio.output.contains("\x1b[0;1;32mvuln"));
    xio.keys("s\t\t");
    xio.expect_end("xio> file ~/'sub dir/target'");
    xio.keys("one\r");
    xio.expect("Target is ");
    xio.command("run", "ran one");
    // 고른 것도 필요하면 따옴표로 감싸고, 이어서 인자를 칠 수 있게 띄어 쓴다
    xio.keys("file ~/\t\t\r\t");
    xio.expect_end("xio> file ~/'sub dir/target'");
    xio.keys("\x15file ~/\t\t\t\rtwo\r");
    xio.expect("xio> file ~/vuln two\n[*] Target is ");
    xio.command("run", "ran two");
    std::fs::remove_dir_all(dir).unwrap();
}
