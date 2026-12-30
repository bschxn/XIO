//! 바이너리 실행. 표준 입력은 소켓, 표준 출력과 오류는 pty로 잇는다.
//!
//! - 입력이 pty면 커널이 0x03, 0x04, 0x7f 같은 바이트를 키로 해석해 버린다. 소켓은 그대로 전달한다.
//! - 파이프와 달리 소켓에는 바이너리도 쓸 수 있다. 터미널이나 원격 서버에서 되던 `exec 1>&0`이나
//!   `write(0, …)`가 여기서도 된다.
//! - 출력이 pty가 아니면 libc가 출력을 모아 두었다가 늦게 내보낸다.

use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::ptr;
use std::thread;
use std::time::{Duration, SystemTime};

use crate::coredump::Crash;
use crate::files;
use crate::socket::{Output, Socket, read_from};
use crate::sys::{self, Size, check};

/// 실행할 바이너리와 인자.
pub struct Binary {
    path: PathBuf,
    /// 바이너리가 argv[0]으로 받는 이름
    name: OsString,
    pub args: Vec<OsString>,
}

impl Binary {
    /// `/`가 있으면 그 경로, 없으면 현재 폴더, 그다음 PATH에서 찾는다.
    pub fn resolve(program: OsString, args: Vec<OsString>) -> Result<Self, String> {
        let shown = program.to_string_lossy().into_owned();
        let (path, name) = if program.as_bytes().contains(&b'/') {
            (PathBuf::from(&program), program)
        } else if Path::new(&program).is_file() {
            let path = Path::new(".").join(&program);
            (path.clone(), path.into_os_string())
        } else {
            match find_in_path(&program) {
                Some(path) => (path, program),
                None => return Err(format!("{shown}: not found")),
            }
        };

        match fs::metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(format!("{shown}: not found")),
            Err(e) => Err(format!("{shown}: {e}")),
            Ok(meta) if meta.is_dir() => Err(format!("{shown}: is a directory")),
            Ok(_) if !is_executable(&path) => {
                Err(format!("{shown}: permission denied (try chmod +x {shown})"))
            }
            Ok(_) => Ok(Self { path, name, args }),
        }
    }

    /// PATH에 있는 명령인가.
    pub fn exists(program: &str) -> bool {
        find_in_path(program.as_ref()).is_some()
    }

    pub fn name(&self) -> String {
        self.name.to_string_lossy().into_owned()
    }

    /// 같은 것을 고르려면 `xio>`에 칠 명령. 폴더가 달라도 되게 경로는 처음부터 적는다.
    pub fn command(&self) -> String {
        let path = if self.name.as_bytes().contains(&b'/') {
            self.full_path().into_os_string()
        } else {
            self.name.clone()
        };
        let words = std::iter::once(&path).chain(&self.args);
        let words = words.map(|word| files::quoted(&word.to_string_lossy()));
        format!("file {}", words.collect::<Vec<_>>().join(" "))
    }

    pub fn full_path(&self) -> PathBuf {
        std::path::absolute(&self.path).unwrap_or_else(|_| self.path.clone())
    }
}

fn find_in_path(program: &OsStr) -> Option<PathBuf> {
    let dirs = std::env::var_os("PATH")?;
    std::env::split_paths(&dirs)
        .map(|dir| dir.join(program))
        .find(|path| is_executable(path))
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// 첫 명령어에서 멈춘 채로 띄울 수 있는가.
pub const CAN_PAUSE: bool = cfg!(target_os = "linux");

/// 실행 중인 바이너리.
pub struct Process {
    child: Child,
    pub name: String,
    path: PathBuf,
    started: SystemTime,
    pty: File,
    /// 바이너리가 출력을 닫았다가 `/dev/tty`를 다시 열어도 pty가 끊기지 않게 XIO도 한쪽을 쥐고 있는다
    tty: Option<File>,
    /// 바이너리의 표준 입력
    pub input: Socket,
}

/// 바이너리를 띄우는 방법.
#[derive(Clone, Copy)]
pub struct Launch {
    /// 첫 명령어를 실행하기 직전에 멈춰 둔다. `resume`을 부르면 움직인다
    pub paused: bool,
    /// `alarm`이 다 되어도 아무 일이 없게 한다
    pub ignore_alarm: bool,
}

impl Process {
    pub fn spawn(target: &Binary, size: Size, launch: Launch) -> io::Result<Self> {
        let Launch {
            paused,
            ignore_alarm,
        } = launch;
        let (pty, tty) = sys::open_pty(size)?;
        let (input, stdin) = UnixStream::pair()?;
        #[cfg(target_os = "linux")]
        let xio = std::process::id();
        #[cfg(not(target_os = "linux"))]
        debug_assert!(!paused, "nothing can start paused here");
        let path = CString::new(target.path.as_os_str().as_bytes())?;
        let args = std::iter::once(&target.name).chain(&target.args);
        #[cfg(target_os = "linux")]
        let most_core = sys::core_limit().rlim_max;
        let args: Vec<CString> = args
            .map(|arg| CString::new(arg.as_bytes()))
            .collect::<Result<_, _>>()?;
        let mut command = Command::new(&target.path);
        command
            .stdin(Stdio::from(OwnedFd::from(stdin)))
            .stdout(tty.try_clone()?)
            .stderr(tty.try_clone()?);
        unsafe {
            command.pre_exec(move || {
                // 새 세션을 만들고 pty를 제어 터미널로 삼는다. XIO가 죽으면 바이너리도 SIGHUP을 받는다
                check(libc::setsid())?;
                check(libc::ioctl(sys::STDOUT, libc::TIOCSCTTY as _, 0))?;
                // 우분투 등은 부모만 자식을 디버깅하게 막는다(Yama). gdb는 바이너리의 부모가 아니라 형제이므로
                // XIO와 그 자손에게 허락해 둔다. 그런 제한이 없는 커널에서는 실패하고, 그래도 된다
                #[cfg(target_os = "linux")]
                libc::prctl(libc::PR_SET_PTRACER, xio as libc::c_ulong, 0, 0, 0);
                // 우분투 등은 기본으로 코어를 남기지 않는다. `gdb core`로 열 수 있게 되는 데까지 올린다
                #[cfg(target_os = "linux")]
                libc::setrlimit(
                    libc::RLIMIT_CORE,
                    &libc::rlimit {
                        rlim_cur: most_core,
                        rlim_max: most_core,
                    },
                );
                if ignore_alarm {
                    // 무시(SIG_IGN)하게 두면 바이너리가 핸들러를 다는 순간 풀린다. 막아 두면 그대로다
                    let mut alarm: libc::sigset_t = std::mem::zeroed();
                    libc::sigemptyset(&mut alarm);
                    libc::sigaddset(&mut alarm, libc::SIGALRM);
                    check(libc::sigprocmask(libc::SIG_BLOCK, &alarm, ptr::null_mut()))?;
                }
                #[cfg(target_os = "linux")]
                if paused {
                    // execv가 끝나는 순간 커널이 멈춘다
                    check(libc::ptrace(libc::PTRACE_TRACEME, 0, 0, 0) as libc::c_int)?;
                }
                // Command에 맡기면 execvp를 써서, 다른 CPU용 바이너리를 셸 스크립트로 여기고 sh로 실행한다
                let mut argv: Vec<_> = args.iter().map(|arg| arg.as_ptr()).collect();
                argv.push(ptr::null());
                libc::execv(path.as_ptr(), argv.as_ptr());
                Err(io::Error::last_os_error())
            });
        }
        let process = Self {
            started: SystemTime::now(),
            child: command.spawn()?,
            name: target.name(),
            path: target.full_path(),
            pty,
            tty: Some(tty),
            input: Socket::new(input.into())?,
        };
        #[cfg(target_os = "linux")]
        if paused {
            process.hand_over()?;
        }
        Ok(process)
    }

    #[cfg(target_os = "linux")]
    /// execv에서 멈춘 바이너리를, 다른 디버거가 붙을 수 있게 멈춘 채로 놓아준다.
    fn hand_over(&self) -> io::Result<()> {
        let pid = self.pid() as libc::pid_t;
        let wait = || check(unsafe { libc::waitpid(pid, ptr::null_mut(), libc::WUNTRACED) });
        wait()?;
        let stop = libc::SIGSTOP as usize;
        check(unsafe { libc::ptrace(libc::PTRACE_DETACH, pid, 0usize, stop) } as libc::c_int)?;
        wait()?;
        Ok(())
    }

    /// 멈춰 있는가. 리눅스가 아니면 알 방법이 없어 아니라고 본다.
    pub fn is_stopped(&self) -> bool {
        let status = fs::read_to_string(format!("/proc/{}/status", self.pid()));
        status.is_ok_and(|status| status.contains("State:\tT"))
    }

    /// 이 바이너리가 코어를 남기고 죽었을 때, 그 코어를 찾는 데 필요한 것.
    pub fn crash(&self) -> Crash {
        Crash {
            name: self.name.clone(),
            pid: self.pid(),
            path: self.path.clone(),
            started: self.started,
        }
    }

    /// 멈춰 있으면 움직이게 한다.
    pub fn resume(&self) {
        unsafe { libc::kill(self.pid() as libc::pid_t, libc::SIGCONT) };
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn watches(&self) -> [libc::pollfd; 2] {
        [
            sys::watch(self.pty.as_raw_fd(), libc::POLLIN),
            self.input.watch(),
        ]
    }

    pub fn read(&mut self, buf: &mut [u8]) -> io::Result<Output> {
        let pty = read_from(self.pty.as_raw_fd(), buf)?;
        if !matches!(pty, Output::Data(_))
            && let Output::Data(n) = self.input.read(buf)
        {
            return Ok(Output::Data(n));
        }
        Ok(pty)
    }

    /// 터미널에서 Ctrl+C를 누른 것과 같다.
    pub fn interrupt(&self) -> io::Result<()> {
        let pty = self.pty.as_raw_fd();
        // setuid 바이너리에는 kill로 보낼 수 없지만 터미널은 보낼 수 있다
        #[cfg(target_os = "linux")]
        check(unsafe { libc::ioctl(pty, libc::TIOCSIG, libc::SIGINT) })?;
        #[cfg(not(target_os = "linux"))]
        unsafe {
            let group = check(libc::tcgetpgrp(pty))?;
            // 0이면 XIO 자신의 그룹에 가므로 보내지 않는다
            if group > 0 {
                check(libc::kill(-group, libc::SIGINT))?;
            }
        }
        Ok(())
    }

    pub fn resize(&self, size: Size) -> io::Result<()> {
        sys::resize_pty(self.pty.as_raw_fd(), size)
    }

    /// 리눅스가 아니면 알 방법이 없어, 0.1초 안에 끝나지 않은 것은 살아 있다고 본다.
    #[cfg(not(target_os = "linux"))]
    pub fn is_dying(&self) -> bool {
        false
    }

    /// 죽는 중인가. 코어 덤프를 쓰거나 큰 메모리를 정리하는 동안은 아직 끝난 것으로 보이지 않는다.
    #[cfg(target_os = "linux")]
    pub fn is_dying(&self) -> bool {
        const PF_EXITING: u32 = 0x4;
        let read = |name| fs::read_to_string(format!("/proc/{}/{name}", self.pid()));
        // 덤프가 끝난 뒤 정리가 시작되므로 이 순서로 봐야 사이에서 놓치지 않는다
        if read("status").is_ok_and(|status| status.contains("CoreDumping:\t1")) {
            return true;
        }
        let stat = read("stat").unwrap_or_default();
        // 괄호 속 이름에는 공백이 있을 수 있어 그 뒤부터 센다: 상태, …, 일곱 번째가 플래그
        let mut fields = stat
            .rsplit(')')
            .next()
            .unwrap_or_default()
            .split(' ')
            .skip(1);
        // 좀비면 다 끝났다. 회수는 `try_wait`가 한다
        let ended = fields.next() == Some("Z");
        let flags = fields.nth(5).and_then(|flags| flags.parse::<u32>().ok());
        !ended && flags.is_some_and(|flags| flags & PF_EXITING != 0)
    }

    /// 끝났으면 종료 상태를 돌려준다. 그 뒤 `read`는 남은 출력을 다 읽으면 `Closed`가 된다.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let status = self.child.try_wait()?;
        if status.is_some() {
            self.tty = None;
        }
        Ok(status)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // 이미 끝나 회수된 뒤에는 같은 번호를 다른 프로세스가 쓸 수 있으므로 건드리지 않는다
        if matches!(self.child.try_wait(), Ok(None)) {
            // 바이너리가 띄운 셸까지 함께 끝낸다
            unsafe { libc::kill(-(self.pid() as libc::pid_t), libc::SIGKILL) };
            // 보통은 바로 회수된다. gdb가 붙어 있으면 gdb가 놓아줄 때까지 안 되므로 끝까지 기다리지 않는다
            for _ in 0..100 {
                if !matches!(self.child.try_wait(), Ok(None)) {
                    break;
                }
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}
