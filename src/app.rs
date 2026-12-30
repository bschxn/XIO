//! 이벤트 루프와 명령 실행. 모드와 설정을 들고 나머지 모듈을 잇는다.

use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::time::{Duration, Instant};

use crate::chain::{self, Link};
use crate::command::{self, Command, STEP};
use crate::complete::{Completion, complete};
use crate::coredump::{self, Crash};
use crate::direct::{self, DirectLine};
use crate::editor::{self, Editor};
use crate::expr::{self, Scope, Value};
use crate::guest::{self, Guest, Kind};
use crate::help;
use crate::highlight::highlight;
use crate::history::{self, History};
use crate::keys::{Key, KeyReader};
use crate::menu::{Menu, Room};
use crate::process::{self, Binary, Launch, Process};
use crate::remote::{Connecting, Server};
use crate::screen::{Cell, Screen};
use crate::socket::Output;
use crate::style::{self, Note};
use crate::sys::{self, RawTerminal};
use crate::target::{End, Peer, Target};
use crate::text;
use crate::variables::Variables;
use crate::view::{self, Settings, View};

const PROMPT: &str = "xio> ";
/// 글자가 잘려서 온 것 같을 때 나머지를 기다리는 시간
const HOLD: Duration = Duration::from_millis(50);
/// 바이너리가 끝난 뒤, 자식 프로세스가 출력을 쥐고 있을 때 더 기다리는 시간
const DRAIN: Duration = Duration::from_millis(100);
/// 이어 쓴 명령에서 `run`이나 `send` 다음 명령까지 바이너리의 반응을 기다리는 시간
const SETTLE: Duration = Duration::from_millis(100);
/// 한 번에 이만큼 보이고 나면 키 입력을 확인한다. 출력을 쏟는 바이너리도 멈출 수 있어야 한다
const BURST: usize = 64 << 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// `xio>`에서 명령을 받는다
    Prompt,
    /// 바이너리와 직접 주고받는다
    Direct,
    /// gdb나 셸 명령이 터미널을 쓴다
    Lent,
}

/// 이어 쓴 명령 중 아직 실행하지 않은 것.
struct Chain {
    rest: VecDeque<(Link, String)>,
    /// 앞 명령이 성공했는가
    ok: bool,
    /// 앞 명령에 바이너리가 반응하기를 이때까지 기다린다
    wait: Option<Instant>,
    /// 기다리는 동안 바이너리가 끝나면 앞 명령은 실패다
    must_survive: bool,
    /// 이 줄에서 보낸 카운터. 줄이 끝나면 다음 값으로 간다
    counters: Vec<String>,
}

/// 필드는 위에서부터 사라진다. 터미널을 빌려 쓰던 것이 먼저 끝나고, 터미널은 그 뒤에 되돌려야 한다.
struct App {
    guest: Option<Guest>,
    terminal: RawTerminal,
    signals: File,
    /// 다음 `run`이 시작할 것
    target: Option<Target>,
    peer: Option<Peer>,
    /// 상대가 끝났고, 이때까지 남은 출력을 읽는다
    ending: Option<(End, Instant)>,
    last_end: Option<End>,
    /// 마지막으로 코어를 남기고 죽은 것
    crash: Option<Crash>,
    mode: Mode,
    settings: Settings,
    /// 다음에 띄우는 바이너리는 `alarm`에 끝나지 않는다
    ignore_alarm: bool,
    variables: Variables,
    history: History,
    screen: Screen,
    view: View,
    /// 이때까지 출력이 더 오지 않으면 `view`가 들고 있는 바이트를 보인다
    view_deadline: Option<Instant>,
    keys: KeyReader,
    /// 읽었지만 아직 처리하지 않은 키
    typed: VecDeque<Key>,
    editor: Editor,
    /// Tab으로 연 후보 목록
    menu: Option<Menu>,
    chain: Option<Chain>,
    line: DirectLine,
    /// XIO를 끝낼 종료 코드
    finished: Option<u8>,
}

/// XIO를 돌리고 종료 코드를 돌려준다.
pub fn run(target: Option<Target>) -> io::Result<u8> {
    let signals = sys::catch_signals(&[
        libc::SIGCHLD,
        libc::SIGWINCH,
        libc::SIGTERM,
        libc::SIGHUP,
        libc::SIGINT,
        libc::SIGQUIT,
    ])?;
    let mut app = App::new(target, RawTerminal::enable()?, signals);
    help::banner(app.target.as_ref(), &mut app.screen);
    let result = app.run();
    // 셸 프롬프트가 xio> 뒤에 붙지 않게 줄을 바꿔 둔다
    app.screen.accept_prompt();
    app.screen.fresh_line();
    let _ = app.screen.flush();
    result
}

impl App {
    fn new(target: Option<Target>, terminal: RawTerminal, signals: File) -> Self {
        let color = std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
        Self {
            guest: None,
            terminal,
            signals,
            target,
            peer: None,
            ending: None,
            last_end: None,
            crash: None,
            mode: Mode::Prompt,
            settings: Settings::default(),
            ignore_alarm: false,
            variables: Variables::default(),
            history: History::new(),
            screen: Screen::new(sys::terminal_size().cols.into(), color),
            view: View::new(),
            view_deadline: None,
            keys: KeyReader::default(),
            typed: VecDeque::new(),
            editor: Editor::default(),
            menu: None,
            chain: None,
            line: DirectLine::default(),
            finished: None,
        }
    }

    // ----- 이벤트 ------------------------------------------------------------

    fn run(&mut self) -> io::Result<u8> {
        loop {
            if let Some(code) = self.finished {
                return Ok(code);
            }
            self.draw()?;
            self.wait()?;
        }
    }

    fn draw(&mut self) -> io::Result<()> {
        let mut menu = Vec::new();
        let (cells, cursor) = match self.mode {
            Mode::Prompt => {
                if let Some(open) = &self.menu {
                    menu = open.lines(self.menu_room());
                }
                let cells = self.prompt(&self.editor.text());
                (cells, PROMPT.len() + self.editor.cursor())
            }
            Mode::Direct => {
                let cells = self.direct_prompt(&self.line.text());
                let end = cells.len();
                (cells, end)
            }
            Mode::Lent => {
                self.screen.lend();
                return self.screen.flush();
            }
        };
        let inline = self.mode == Mode::Direct;
        self.screen.show_prompt(cells, cursor, inline, menu);
        self.screen.flush()
    }

    fn wait(&mut self) -> io::Result<()> {
        let nothing = sys::watch(-1, 0);
        let lent = self.mode == Mode::Lent;
        let [output, input] = match &self.peer {
            // 끝난 바이너리의 정리는 터미널을 돌려받은 뒤에 한다
            Some(peer) if !(self.holds_output() || lent && self.ending.is_some()) => peer.watches(),
            _ => [nothing; 2],
        };
        let stdin = if lent { -1 } else { sys::STDIN };
        let mut fds = [
            sys::watch(stdin, libc::POLLIN),
            sys::watch(self.signals.as_raw_fd(), libc::POLLIN),
            output,
            input,
        ];
        sys::poll(&mut fds, self.timeout())?;
        let [keys, signal, output, input] = fds.map(|fd| fd.revents != 0);
        if signal {
            self.on_signals()?;
        }
        if output || input {
            self.read_output()?;
            self.push_input();
        }
        self.on_timeout();
        if keys {
            self.read_keys()?;
        }
        self.advance();
        Ok(())
    }

    fn timeout(&self) -> Option<Duration> {
        let ending = self.ending.map(|(_, deadline)| deadline);
        let ending = ending.filter(|_| self.mode != Mode::Lent);
        let chain = self.chain.as_ref().and_then(|chain| chain.wait);
        // 직접 모드이거나 종료를 정리하는 중이면 그쪽이 끝나야 다음 명령으로 간다
        let chain = chain.filter(|_| self.mode == Mode::Prompt && self.ending.is_none());
        let deadlines = [self.view_deadline, ending, chain];
        let deadline = deadlines.into_iter().flatten().min()?;
        Some(deadline.saturating_duration_since(Instant::now()))
    }

    fn on_timeout(&mut self) {
        let now = Instant::now();
        if self.view_deadline.is_some_and(|deadline| deadline <= now) {
            self.flush_view();
        }
        if self.mode != Mode::Lent && self.ending.is_some_and(|(_, deadline)| deadline <= now) {
            self.finish_run();
        }
    }

    fn on_signals(&mut self) -> io::Result<()> {
        let mut buf = [0; 64];
        let n = match sys::read(self.signals.as_raw_fd(), &mut buf) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => 0,
            result => result?,
        };
        // 한꺼번에 받은 시그널은 보낸 순서대로 오지 않는다. gdb에서 누른 Ctrl+C가 gdb가 끝났다는
        // 소식보다 늦게 적혀 있을 수 있으므로, 처리하기 전의 모드로 판단한다
        let lent = self.mode == Mode::Lent;
        for &signal in &buf[..n] {
            match signal.into() {
                libc::SIGCHLD => {
                    self.check_exit()?;
                    self.check_guest()?;
                }
                // 같은 터미널에 있어 함께 받지만 터미널을 빌려 쓰는 쪽에 보낸 것이다
                libc::SIGINT | libc::SIGQUIT if lent => {}
                libc::SIGWINCH => {
                    let size = sys::terminal_size();
                    self.screen.resize(size.cols.into());
                    if let Some(peer) = &self.peer {
                        peer.resize(size)?;
                    }
                }
                _ => self.finished = Some(128 + signal),
            }
        }
        Ok(())
    }

    fn check_exit(&mut self) -> io::Result<()> {
        if self.ending.is_none()
            && let Some(Peer::Process(process)) = &mut self.peer
            && let Some(status) = process.try_wait()?
        {
            self.ending = Some((End::Exited(status), Instant::now() + DRAIN));
            self.read_output()?;
        }
        Ok(())
    }

    // ----- 상대 --------------------------------------------------------------

    fn is_running(&self) -> bool {
        self.peer.is_some() && self.ending.is_none()
    }

    fn need_target(&self) -> Result<(), String> {
        match self.target {
            Some(_) => Ok(()),
            None => Err("no target, choose one with file or remote".into()),
        }
    }

    /// 돌고 있던 것을 끝내고 새로 시작한다. `paused`는 바이너리에만 뜻이 있다.
    fn start(&mut self, paused: bool) -> Result<(), String> {
        self.need_target()?;
        self.finish_run();
        if let Some(peer) = self.peer.take() {
            let text = peer.stopped(Some("the previous run"));
            drop(peer);
            self.screen.note(Note::Info, &text);
        }
        self.flush_view();
        self.view.reset();
        self.history.close_entry();
        let (peer, text) = match &self.target {
            Some(Target::Binary(binary)) => {
                let launch = Launch {
                    paused,
                    ignore_alarm: self.ignore_alarm,
                };
                let process = Process::spawn(binary, sys::terminal_size(), launch)
                    .map_err(|e| help::spawn_error(binary, &e))?;
                let text = format!("Running {} (pid {})", process.name, process.pid());
                (Peer::Process(process), text)
            }
            Some(Target::Server(server)) => {
                let server = server.clone();
                let text = format!("Connected to {}", server.name());
                (self.connect(&server)?, text)
            }
            None => return Ok(()),
        };
        self.screen.note(Note::Good, &text);
        self.peer = Some(peer);
        Ok(())
    }

    /// 연결될 때까지 기다린다. Ctrl+C를 누르면 그만두고, 미리 친 다른 키는 나중에 처리한다.
    fn connect(&mut self, server: &Server) -> Result<Peer, String> {
        let text = format!("Connecting to {}", server.name());
        self.screen.note(Note::Info, &text);
        let connecting = Connecting::start(server).map_err(|e| e.to_string())?;
        loop {
            self.screen.flush().map_err(|e| e.to_string())?;
            let mut fds = [
                connecting.watch(),
                sys::watch(sys::STDIN, libc::POLLIN),
                sys::watch(self.signals.as_raw_fd(), libc::POLLIN),
            ];
            let waited = sys::poll(&mut fds, None);
            let [done, keys, signal] = fds.map(|fd| fd.revents != 0);
            let handled = waited
                .and_then(|_| if signal { self.on_signals() } else { Ok(()) })
                .and_then(|_| if keys { self.read_keys() } else { Ok(()) });
            handled.map_err(|e| e.to_string())?;
            // Ctrl+C는 하던 명령을 버린다
            if self.chain.is_none() || self.finished.is_some() {
                // 그 키는 여기서 쓰였다
                self.typed.pop_front();
                return Err("gave up connecting".into());
            }
            if done && let Some(result) = connecting.finish() {
                return result.map(Peer::Remote);
            }
        }
    }

    fn choose(&mut self, target: Target) {
        let text = if self.is_running() {
            format!("Target is {} from the next run", target.name())
        } else {
            format!(
                "Target is {}, start it with run or interactive",
                target.name()
            )
        };
        self.target = Some(target);
        self.screen.note(Note::Info, &text);
    }

    /// 끝난 상대를 정리하고 알린다.
    fn finish_run(&mut self) {
        let Some((end, _)) = self.ending.take() else {
            return;
        };
        self.flush_view();
        let peer = self.peer.take();
        self.last_end = Some(end);
        self.leave_direct();
        let (note, text) = help::exit_report(end);
        self.screen.note(note, &text);
        if end.signal() == Some(libc::SIGALRM) && !self.ignore_alarm {
            let text = "set ignore alarm keeps it running past its alarm";
            self.screen.note(Note::Info, text);
        }
        if end.dumped_core()
            && let Some(process) = peer.as_ref().and_then(Peer::process)
        {
            let crash = process.crash();
            if Binary::exists("gdb") && crash.core().is_ok() {
                self.screen.note(Note::Info, "gdb core shows where it died");
            }
            self.crash = Some(crash);
        }
    }

    // ----- 터미널 빌려주기 -----------------------------------------------------

    /// 돌고 있는 바이너리에 gdb를 붙인다. 돌고 있지 않으면 첫 명령어에서 멈춘 채로 띄워서 붙인다.
    fn open_debugger(&mut self) -> Result<(), String> {
        let is_server = if self.is_running() {
            matches!(self.peer, Some(Peer::Remote(_)))
        } else {
            matches!(self.target, Some(Target::Server(_)))
        };
        if is_server {
            return Err("gdb needs a local binary, a server runs somewhere else".into());
        }
        if !self.is_running() {
            self.need_target()?;
        }
        if !Binary::exists("gdb") {
            return Err("gdb is not installed".into());
        }
        if !self.is_running() {
            if !process::CAN_PAUSE {
                return Err("not running, start it with run first".into());
            }
            self.start(true)?;
        }
        let Some(process) = self.peer.as_ref().and_then(Peer::process) else {
            return Ok(());
        };
        let (pid, stopped) = (process.pid(), process.is_stopped());
        self.screen
            .note(Note::Info, "Opening gdb, quit it to come back to xio>");
        let opened = self.lend_terminal(|| Guest::debugger(pid, stopped));
        if opened.is_err() {
            self.resume_process();
        }
        opened
    }

    /// 마지막으로 죽은 바이너리를 gdb로 연다. 그 뒤에 다시 시작한 것은 그대로 돈다.
    fn open_crash(&mut self) -> Result<(), String> {
        let Some(crash) = self.crash.clone() else {
            coredump::check_allowed()?;
            return Err("no crash to open yet, the binary has to die with a core dump".into());
        };
        let core = crash.core()?;
        if !Binary::exists("gdb") {
            return Err("gdb is not installed".into());
        }
        let text = format!(
            "Opening the crash of {} (pid {}) in gdb, quit it to come back to xio>",
            crash.name, crash.pid
        );
        self.screen.note(Note::Info, &text);
        self.lend_terminal(|| Guest::core(&crash, &core))
    }

    /// 터미널을 넘기고 `start`로 띄운 것이 끝날 때까지 물러나 있는다.
    fn lend_terminal(
        &mut self,
        start: impl FnOnce() -> Result<Guest, String>,
    ) -> Result<(), String> {
        self.screen.lend();
        self.screen.flush().map_err(|e| e.to_string())?;
        self.terminal.suspend().map_err(|e| e.to_string())?;
        match start() {
            Ok(guest) => {
                self.guest = Some(guest);
                self.mode = Mode::Lent;
                Ok(())
            }
            Err(message) => {
                self.terminal.resume().map_err(|e| e.to_string())?;
                Err(message)
            }
        }
    }

    /// 바이너리의 출력을 읽지 않고 두는가. 붙인 gdb에서는 `continue`한 결과를 봐야 하지만, 셸 명령의 화면에
    /// 섞이면 둘 다 알아보기 어렵다. 셸 명령이 끝나면 이어서 읽는다.
    fn holds_output(&self) -> bool {
        self.guest
            .as_ref()
            .is_some_and(|guest| guest.kind != Kind::Debugger)
    }

    /// 빌려 쓰던 것이 끝났으면 터미널을 돌려받는다.
    fn check_guest(&mut self) -> io::Result<()> {
        let Some(guest) = &mut self.guest else {
            return Ok(());
        };
        if !guest.is_closed() {
            return sys::stop_along(guest.pid());
        }
        let kind = guest.kind;
        self.guest = None;
        self.terminal.resume()?;
        self.flush_view();
        let size = sys::terminal_size();
        self.screen.take_back(size.cols.into());
        // 터미널을 가져간 셸이 있는 동안에는 창 크기가 바뀌어도 SIGWINCH가 오지 않는다
        if let Some(peer) = &self.peer {
            peer.resize(size)?;
        }
        self.mode = Mode::Prompt;
        if kind == Kind::Debugger {
            // `continue`하지 않고 닫으면 멈춘 채로 남을 수 있다
            self.resume_process();
        }
        // 그사이 끝났으면 이제부터 남은 출력을 읽고 알린다
        if let Some((_, deadline)) = &mut self.ending {
            *deadline = Instant::now() + DRAIN;
        }
        Ok(())
    }

    fn resume_process(&self) {
        if self.is_running()
            && let Some(process) = self.peer.as_ref().and_then(Peer::process)
        {
            process.resume();
        }
    }

    // ----- 주고받기 ----------------------------------------------------------

    fn read_output(&mut self) -> io::Result<()> {
        if self.holds_output() {
            return Ok(());
        }
        let mut buf = [0; 16 << 10];
        let mut total = 0;
        while total < BURST {
            let Some(peer) = &mut self.peer else {
                break;
            };
            match peer.read(&mut buf)? {
                Output::Data(n) => {
                    self.show_output(&buf[..n]);
                    total += n;
                }
                Output::Empty => break,
                // gdb가 열려 있으면 닫힌 뒤에 알린다
                Output::Closed if self.mode == Mode::Lent => break,
                Output::Closed => {
                    if let Some(Peer::Remote(_)) = self.peer {
                        self.ending = Some((End::Disconnected, Instant::now()));
                    }
                    self.finish_run();
                    break;
                }
            }
        }
        Ok(())
    }

    fn show_output(&mut self, data: &[u8]) {
        if self.history.open_entry() {
            self.flush_view();
            self.view.start_entry();
        }
        let full = self.history.append(data);
        let direct = self.mode == Mode::Direct;
        self.view
            .feed(data, self.settings, direct, &mut self.screen);
        self.view_deadline = self.view.is_waiting().then(|| Instant::now() + HOLD);
        if full {
            let text = "This output is too long for history, the rest is only shown";
            self.screen.note(Note::Warn, text);
        }
    }

    fn flush_view(&mut self) {
        let direct = self.mode == Mode::Direct;
        self.view.flush(self.settings, direct, &mut self.screen);
        self.view_deadline = None;
    }

    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        if !self.is_running() {
            return Err("not running, start it with run or interactive".into());
        }
        // 여기서부터 나오는 출력은 이 입력에 대한 답이다
        self.history.close_entry();
        match &mut self.peer {
            Some(peer) => peer.send(data),
            None => Ok(()),
        }
    }

    fn push_input(&mut self) {
        if let Some(peer) = &mut self.peer
            && let Err(message) = peer.push_input()
        {
            self.screen.note(Note::Bad, &message);
        }
    }

    // ----- 키 입력 -----------------------------------------------------------

    fn read_keys(&mut self) -> io::Result<()> {
        let mut buf = [0; 4096];
        let n = match sys::read(sys::STDIN, &mut buf) {
            Ok(n) => n,
            Err(e) if e.raw_os_error() == Some(libc::EIO) => 0,
            Err(e) => return Err(e),
        };
        if n == 0 {
            // 터미널이 사라졌다
            self.quit();
        }
        for key in self.keys.read(&buf[..n]) {
            // 기다리는 중이던 명령은 물론 그 뒤에 미리 친 것도 취소한다
            if key == Key::Ctrl('C') && self.mode == Mode::Prompt && self.chain.is_some() {
                self.end_chain();
                self.typed.clear();
            }
            self.typed.push_back(key);
        }
        Ok(())
    }

    /// 이어 쓴 명령을 마저 실행하고, 남지 않았으면 친 키를 처리한다.
    fn advance(&mut self) {
        while self.finished.is_none() {
            if self.mode == Mode::Prompt && self.chain.is_some() {
                if self.is_settling() {
                    return;
                }
                self.next_command();
                continue;
            }
            let Some(key) = self.typed.pop_front() else {
                return;
            };
            match self.mode {
                Mode::Prompt => self.on_prompt_key(key),
                Mode::Direct => self.on_direct_key(key),
                Mode::Lent => {
                    // 터미널을 돌려받은 뒤에 처리한다
                    self.typed.push_front(key);
                    return;
                }
            }
        }
    }

    /// 앞 명령에 바이너리가 어떻게 반응했는지 아직 기다려야 하는가.
    fn is_settling(&mut self) -> bool {
        let Some(until) = self.chain.as_ref().and_then(|chain| chain.wait) else {
            return false;
        };
        if self.is_running() {
            let mut next = until;
            if next <= Instant::now() && self.is_dying() {
                // 곧 끝날 것을 살아 있다고 판단하면 안 된다
                next = Instant::now() + Duration::from_millis(20);
            }
            if Instant::now() < next {
                if let Some(chain) = &mut self.chain {
                    chain.wait = Some(next);
                }
                return true;
            }
            // 방금 끝나 SIGCHLD를 아직 처리하지 못했을 수 있다
            let _ = self.check_exit();
        }
        if self.ending.is_some() {
            return true;
        }
        let running = self.is_running();
        if let Some(chain) = &mut self.chain {
            chain.wait = None;
            chain.ok &= running || !chain.must_survive;
        }
        false
    }

    fn is_dying(&self) -> bool {
        let process = self.peer.as_ref().and_then(Peer::process);
        process.is_some_and(Process::is_dying)
    }

    fn next_command(&mut self) {
        let Some(chain) = &mut self.chain else {
            return;
        };
        let Some((link, text)) = chain.rest.pop_front() else {
            return self.end_chain();
        };
        if !link.follows(chain.ok) {
            return;
        }
        let command = command::parse(&text);
        let is_send = matches!(command, Ok(Command::Send { .. }));
        let reacts = is_send || matches!(command, Ok(Command::Run));
        let result = command.and_then(|command| self.execute(command));
        if let Err(message) = &result {
            self.screen.note(Note::Bad, message);
        }
        let settle = SETTLE + self.peer.as_ref().map_or(Duration::ZERO, Peer::round_trip);
        if let Some(chain) = &mut self.chain {
            chain.ok = result.is_ok();
            chain.must_survive = is_send;
            if reacts && chain.ok && !chain.rest.is_empty() {
                chain.wait = Some(Instant::now() + settle);
            }
        }
    }

    /// 줄을 끝낸다. 남은 명령은 실행하지 않는다.
    fn end_chain(&mut self) {
        for name in self
            .chain
            .take()
            .into_iter()
            .flat_map(|chain| chain.counters)
        {
            self.variables.advance(&name);
        }
    }

    /// 방금 보낸 카운터의 값을 알린다. 답을 볼 때쯤이면 이미 다음 값이라, 알려 주지 않으면 헷갈린다.
    fn note_counters(&mut self, expr: &str) {
        let Some(chain) = &mut self.chain else {
            return;
        };
        let mut sent = Vec::new();
        for name in expr::counters(expr) {
            if !chain.counters.contains(&name)
                && let Some(value) = self.variables.get(&name).ok().and_then(Value::as_integer)
            {
                sent.push(format!("${name} = {value}"));
                chain.counters.push(name);
            }
        }
        if !sent.is_empty() {
            self.screen.note(Note::Info, &sent.join(", "));
        }
    }

    /// 한 줄을 실행하기 시작한다.
    fn submit(&mut self, line: &str) {
        match chain::parse(line) {
            Ok(rest) => {
                self.chain = Some(Chain {
                    rest,
                    ok: true,
                    wait: None,
                    must_survive: false,
                    counters: Vec::new(),
                });
            }
            Err(message) => self.screen.note(Note::Bad, &message),
        }
    }

    fn complete(&mut self) {
        match complete(&self.editor.before(), self.variables.names()) {
            Completion::None => {}
            Completion::Replace(count, text) => self.editor.replace_before(count, &text),
            Completion::Choices(count, choices) => {
                self.menu = Some(Menu::new(choices, count, &self.editor));
            }
        }
    }

    /// 목록을 그려도 되는 크기. 화면의 절반까지만 쓰고, 치는 줄과 그 위의 출력이 밀려나지 않게 한다.
    fn menu_room(&self) -> Room {
        let cols = self.screen.cols();
        let rows = usize::from(sys::terminal_size().rows);
        let line = PROMPT.len() + text::text_width(&self.editor.text());
        Room {
            cols,
            rows: rows.saturating_sub(line / cols + 3).min(rows / 2),
        }
    }

    fn on_prompt_key(&mut self, key: Key) {
        if let Some(mut menu) = self.menu.take() {
            let reaction = menu.press(key, self.menu_room(), &mut self.editor);
            if reaction.open {
                self.menu = Some(menu);
            }
            if reaction.used {
                return;
            }
        }
        match self.editor.press(key) {
            editor::Action::None => {}
            editor::Action::Complete => self.complete(),
            editor::Action::ClearScreen => self.screen.clear(),
            editor::Action::Abandon(line) => {
                self.leave_line(&line, "");
                self.screen.note(Note::Info, "Type quit or exit to leave");
            }
            editor::Action::Quit => {
                self.leave_line("", "");
                self.quit();
            }
            editor::Action::Submit(line) => {
                self.leave_line(&line, "");
                self.submit(&line);
            }
        }
    }

    fn prompt(&self, line: &str) -> Vec<Cell> {
        let style = if self.is_running() {
            style::PROMPT_LIVE
        } else {
            style::PROMPT_IDLE
        };
        let prompt = PROMPT.chars().map(|ch| Cell { ch, style });
        let line = line.chars().zip(highlight(line));
        prompt
            .chain(line.map(|(ch, style)| Cell { ch, style }))
            .collect()
    }

    /// 직접 모드의 줄. 친 것과 바이너리 출력이 섞이지 않게 pwntools처럼 `$ ` 뒤에 친다.
    fn direct_prompt(&self, line: &str) -> Vec<Cell> {
        // hex 출력에 바로 붙으면 읽기 어렵다
        let gap = self.settings.raw.is_some() && !self.screen.at_line_start();
        let mark = if gap { " $ " } else { "$ " };
        let cell = |style| move |ch| Cell { ch, style };
        mark.chars()
            .map(cell(style::PROMPT_DIRECT))
            .chain(line.chars().map(cell(style::PLAIN)))
            .collect()
    }

    /// 다 친 줄을 화면에 남긴다.
    fn leave_line(&mut self, line: &str, mark: &str) {
        let inline = self.mode == Mode::Direct;
        let mut cells = if inline {
            self.direct_prompt(line)
        } else {
            self.prompt(line)
        };
        cells.extend(mark.chars().map(|ch| Cell {
            ch,
            style: style::DIM,
        }));
        let end = cells.len();
        self.screen.show_prompt(cells, end, inline, Vec::new());
        self.screen.accept_prompt();
    }

    fn on_direct_key(&mut self, key: Key) {
        let typed = self.line.text();
        let action = self.line.press(key);
        match &action {
            direct::Action::Send(_) => self.leave_line(&typed, ""),
            direct::Action::Interrupt => self.leave_line(&typed, "^C"),
            // 보내지 않은 글자는 남기고, 빈 `$ `는 xio>로 바뀌며 사라진다
            direct::Action::Leave if !typed.is_empty() => self.leave_line(&typed, ""),
            _ => {}
        }
        let result = match action {
            direct::Action::None => Ok(()),
            direct::Action::Send(data) => self.send(&data),
            direct::Action::Leave => {
                self.leave_direct();
                Ok(())
            }
            direct::Action::Interrupt => match &mut self.peer {
                Some(peer) => peer.interrupt(),
                None => Ok(()),
            },
            direct::Action::EndInput => match &mut self.peer {
                Some(peer) => peer.close_input(),
                None => Ok(()),
            },
        };
        if let Err(message) = result {
            self.screen.note(Note::Bad, &message);
        }
    }

    fn enter_direct(&mut self) -> Result<(), String> {
        let already = self.is_running();
        if !already {
            self.start(false)?;
        }
        self.flush_view();
        self.mode = Mode::Direct;
        let text = "Interactive, Ctrl+C returns to xio>";
        self.screen.note(Note::Info, text);
        // 바이너리가 `name? `처럼 묻고 기다리는 중이면 그 줄을 다시 보여 준다
        if already && self.history.is_open() {
            let last = self.history.get(1).unwrap_or_default();
            let question = last.rsplit(|&b| b == b'\n').next().unwrap_or_default();
            self.view.restart_line();
            self.view
                .feed(question, self.settings, true, &mut self.screen);
            self.flush_view();
        }
        Ok(())
    }

    fn leave_direct(&mut self) {
        if self.mode == Mode::Direct {
            self.flush_view();
            self.line.clear();
            self.mode = Mode::Prompt;
        }
    }

    // ----- 명령 -------------------------------------------------------------

    fn execute(&mut self, command: Command) -> Result<(), String> {
        // 이어 쓴 명령이면 앞 명령의 출력이 줄 중간에서 끝났을 수 있다
        self.flush_view();
        self.screen.end_line();
        match command {
            Command::Nothing => {}
            Command::File(path, args) => {
                self.choose(Target::Binary(Binary::resolve(path, args)?));
            }
            Command::Remote(server) => self.choose(Target::Server(server)),
            Command::Run => self.start(false)?,
            Command::Gdb => self.open_debugger()?,
            Command::GdbCore => self.open_crash()?,
            Command::Interactive => self.enter_direct()?,
            Command::Send { expr, newline } => {
                let mut data = match expr {
                    Some(expr) => self.eval(expr)?.into_bytes(),
                    None => Vec::new(),
                };
                if newline {
                    data.push(b'\n');
                }
                self.send(&data)?;
                self.note_counters(expr.unwrap_or_default());
            }
            Command::Print(expr) => {
                let value = self.eval(expr)?;
                view::print_value(&value, self.settings, &mut self.screen);
            }
            Command::Raw(hex, expr) => {
                let value = self.eval(expr)?;
                view::print_hex(value, hex, self.settings, &mut self.screen);
            }
            Command::SetRaw(hex) => {
                self.flush_view();
                self.settings.raw = Some(hex);
            }
            Command::UnsetRaw => {
                self.flush_view();
                self.settings.raw = None;
            }
            Command::SetLineno => self.settings.lineno = true,
            Command::UnsetLineno => self.settings.lineno = false,
            Command::SetHistsize(expr) => {
                let size = self.eval(expr)?.as_integer();
                let size = size.and_then(|size| usize::try_from(size).ok());
                match size {
                    Some(size @ 1..=history::MAX_LIMIT) => self.history.set_limit(size),
                    _ => return Err(format!("histsize goes from 1 to {}", history::MAX_LIMIT)),
                }
            }
            Command::SetIgnoreAlarm => self.set_ignore_alarm(true),
            Command::UnsetIgnore => self.set_ignore_alarm(false),
            Command::UnsetHistsize => self.history.set_limit(history::DEFAULT_LIMIT),
            Command::SetVariable(name, expr) => {
                let value = self.eval(expr)?;
                self.variables.set(name, value)?;
            }
            Command::SetCounter { name, start, step } => {
                let whole = |expr, what: &str| {
                    let value = self.eval(expr)?.as_integer();
                    value.ok_or_else(|| format!("{what} is a whole number"))
                };
                let start = whole(start, &format!("${name}"))?;
                let step = step.map_or(Ok(1), |step| whole(step, STEP))?;
                self.variables.set_counter(name, start, step)?;
            }
            Command::UnsetVariable(name) => self.variables.unset(name)?,
            Command::Show => {
                let (histsize, ignore) = (self.history.limit(), self.ignore_alarm);
                help::settings(self.settings, histsize, ignore, &mut self.screen);
            }
            Command::ShowVars => help::variables(&self.variables, &mut self.screen),
            Command::ShowEnv => {
                for (name, value) in std::env::vars_os() {
                    let name = name.to_string_lossy();
                    self.screen.put(style::REFERENCE, &name);
                    self.screen.put(style::DIM, "=");
                    view::print_text(value.as_bytes(), &mut self.screen);
                    self.screen.newline();
                }
            }
            Command::Help => help::commands(&mut self.screen),
            Command::Quit => self.quit(),
            Command::Shell(command) => {
                if command.is_empty() {
                    let shell = guest::shell_name();
                    let text = format!("Opening {shell}, exit it to come back to xio>");
                    self.screen.note(Note::Info, &text);
                }
                self.lend_terminal(|| Guest::shell(command))?;
            }
        }
        Ok(())
    }

    fn set_ignore_alarm(&mut self, ignore: bool) {
        // 이미 돌고 있는 것의 시그널은 밖에서 막을 수 없다
        let local = self.peer.as_ref().and_then(Peer::process).is_some();
        if self.ignore_alarm != ignore && local && self.is_running() {
            let text = "ignore takes effect from the next run";
            self.screen.note(Note::Info, text);
        }
        self.ignore_alarm = ignore;
    }

    fn eval(&self, expr: &str) -> Result<Value, String> {
        let scope = Scope {
            variables: &self.variables,
            history: &self.history,
        };
        expr::eval(expr, &scope)
    }

    /// 돌고 있던 바이너리는 `App`이 사라지면서 끝난다.
    fn quit(&mut self) {
        self.finish_run();
        let code = match (&self.peer, self.last_end) {
            (Some(peer), _) => {
                let text = peer.stopped(None);
                self.screen.note(Note::Info, &text);
                0
            }
            // 셸처럼 시그널로 끝났으면 128을 더한다
            (None, Some(End::Exited(status))) => {
                let signal = status.signal().map(|signal| 128 + signal);
                status.code().or(signal).unwrap_or(0) as u8
            }
            (None, Some(End::Disconnected) | None) => 0,
        };
        self.screen.note(Note::Info, "Bye!");
        self.finished = Some(code);
    }
}
