//! 터미널을 잠시 빌려 쓰는 프로그램: 바이너리에 붙이거나 코어를 연 gdb, `!`로 연 셸과 셸 명령.
//!
//! XIO와 같은 프로세스 그룹에서 띄운다. 그래야 바로 터미널을 쓸 수 있고, Ctrl+Z로 멈추면
//! 둘이 함께 멈춰 원래 셸로 돌아간다. `!`로 연 셸은 스스로 그룹을 만들어 터미널을 가져가고, 끝날 때
//! 돌려준다.

#[cfg(target_os = "linux")]
use std::fs::File;
use std::io;
#[cfg(target_os = "linux")]
use std::io::Write;
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::PathBuf;
use std::process::{Child, Command};

use crate::coredump::{Core, Crash};
#[cfg(target_os = "linux")]
use crate::sys::check;

/// 멈춰 있던 바이너리에 붙은 gdb는 `continue`할 때마다 그 SIGSTOP을 다시 전해 몇 번이고 또 멈춘다
#[cfg(target_os = "linux")]
const FORGET_STOP: &[u8] = b"handle SIGSTOP nostop noprint nopass\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 돌고 있는 바이너리에 붙은 gdb
    Debugger,
    /// 코어를 연 gdb. 돌고 있는 바이너리와는 상관없다
    Core,
    Shell,
}

fn shell_path() -> PathBuf {
    let shell = std::env::var_os("SHELL").filter(|shell| !shell.is_empty());
    shell.map_or_else(|| "/bin/sh".into(), PathBuf::from)
}

pub fn shell_name() -> String {
    let shell = shell_path();
    let name = shell.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// 이 XIO가 다른 XIO 안에서 떴다면, 그 XIO의 무엇이 띄웠는가.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// `!`로 연 셸. 닫아야 원래 XIO로 돌아간다
    OpenShell,
    /// `!명령`. 끝나면 저절로 돌아간다
    Command,
}

struct Relative {
    name: String,
    parent: u32,
    group: libc::pid_t,
    session: libc::pid_t,
}

impl Relative {
    fn read(pid: u32) -> Option<Self> {
        let (name, parent) = name_and_parent(pid)?;
        let pid = pid as libc::pid_t;
        Some(Self {
            name,
            parent,
            group: unsafe { libc::getpgid(pid) },
            session: unsafe { libc::getsid(pid) },
        })
    }
}

#[cfg(target_os = "linux")]
fn name_and_parent(pid: u32) -> Option<(String, u32)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // 이름에는 공백과 괄호도 들어갈 수 있다
    let (head, tail) = stat.rsplit_once(')')?;
    let (_, name) = head.split_once('(')?;
    let parent = tail.split_whitespace().nth(1)?;
    Some((name.into(), parent.parse().ok()?))
}

/// 다른 프로세스의 부모를 알아내는 방법은 유닉스마다 다르지만 `ps`는 어디에나 있다.
#[cfg(not(target_os = "linux"))]
fn name_and_parent(pid: u32) -> Option<(String, u32)> {
    let mut ps = Command::new("ps");
    ps.args(["-o", "ppid=", "-o", "comm=", "-p", &pid.to_string()]);
    let output = ps.stderr(std::process::Stdio::null()).output().ok()?;
    let line = String::from_utf8_lossy(&output.stdout);
    let (parent, path) = line.trim().split_once(char::is_whitespace)?;
    let name = path.trim().rsplit('/').next()?;
    Some((name.into(), parent.parse().ok()?))
}

/// 부모를 거슬러 올라가며 다른 XIO를 찾는다.
///
/// 환경 변수로 알리면 그 셸에서 새로 연 터미널이나 tmux에까지 퍼지고, 거기서 돌려 보는 바이너리의
/// 스택 주소도 달라진다. 새 터미널은 세션이 다르므로 같은 세션만 본다.
pub fn origin() -> Option<Origin> {
    let me = Relative::read(std::process::id())?;
    let mut child = Relative::read(me.parent)?;
    if child.session != me.session {
        return None;
    }
    if child.name == me.name {
        return Some(Origin::Command);
    }
    loop {
        let parent = Relative::read(child.parent)?;
        if parent.session != me.session {
            return None;
        }
        if parent.name == me.name {
            // 연 셸은 스스로 그룹을 만들고, 명령 하나는 XIO의 그룹에서 돈다
            return Some(if child.group == parent.group {
                Origin::Command
            } else {
                Origin::OpenShell
            });
        }
        child = parent;
    }
}

/// 디스크에 쓰지 않고, 띄운 프로그램이 `/dev/fd/번호`로 읽을 수 있는 파일. gdb는 파이프를 받지 않는다.
#[cfg(target_os = "linux")]
fn in_memory(content: &[u8]) -> io::Result<File> {
    let mut file = unsafe { File::from_raw_fd(check(libc::memfd_create(c"xio".as_ptr(), 0))?) };
    file.write_all(content)?;
    Ok(file)
}

pub struct Guest {
    child: Child,
    pub kind: Kind,
}

impl Guest {
    /// `stopped`는 바이너리가 멈춰 있는가.
    pub fn debugger(pid: u32, stopped: bool) -> Result<Self, String> {
        let mut command = Command::new("gdb");
        command.args(["-q", "-p", &pid.to_string()]);
        #[cfg(target_os = "linux")]
        let script = if stopped {
            let script = in_memory(FORGET_STOP).map_err(|e| e.to_string())?;
            // `-ex`로 주면 결과를 표로 보여 준다. 파일에서 읽게 하면 조용하다
            command.args(["-ix", &format!("/dev/fd/{}", script.as_raw_fd())]);
            Some(script)
        } else {
            None
        };
        #[cfg(not(target_os = "linux"))]
        debug_assert!(!stopped, "nothing is known to be stopped here");
        let guest = Self::spawn(command, Kind::Debugger);
        #[cfg(target_os = "linux")]
        drop(script);
        guest
    }

    /// 죽은 바이너리를 그 순간의 모습으로 연다.
    pub fn core(crash: &Crash, core: &Core) -> Result<Self, String> {
        let command = match core {
            Core::File(path) => {
                let mut gdb = Command::new("gdb");
                gdb.arg("-q").args(crash.program()).arg("-c").arg(path);
                gdb
            }
            Core::Systemd => {
                let mut coredumpctl = Command::new("coredumpctl");
                coredumpctl.args(["debug", &crash.pid.to_string()]);
                coredumpctl
            }
        };
        Self::spawn(command, Kind::Core)
    }

    fn spawn(mut command: Command, kind: Kind) -> Result<Self, String> {
        let child = command.spawn().map_err(|e| {
            let name = command.get_program().to_string_lossy();
            match e.kind() {
                io::ErrorKind::NotFound => format!("{name} is not installed"),
                _ => format!("cannot run {name}: {e}"),
            }
        })?;
        Ok(Self { child, kind })
    }

    /// 사용자의 셸에 친 그대로 넘긴다. 친 것이 없으면 셸을 연다.
    ///
    /// zsh는 대화형(`-i`)일 때만 `.zshrc`를 읽으므로 그렇게 띄워, 터미널에서 쓰던 별칭과 함수가 되게 한다.
    /// 명령 하나일 때는 작업 제어를 끈다(`+m`). 켜 두면 명령마다 프로세스 그룹을 새로 만들어 터미널을 가져가므로,
    /// Ctrl+Z를 눌러도 XIO가 함께 멈추지 않는다.
    pub fn shell(command: &str) -> Result<Self, String> {
        let shell = shell_path();
        let options: &[&str] = match (command, shell_name() == "zsh") {
            ("", _) => &[],
            (_, true) => &["+m", "-ic", command],
            (_, false) => &["-c", command],
        };
        let child = Command::new(&shell).args(options).spawn();
        let child = child.map_err(|e| format!("cannot run {}: {e}", shell.display()))?;
        Ok(Self {
            child,
            kind: Kind::Shell,
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn is_closed(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Guest {
    /// XIO가 먼저 끝나게 됐을 때만 할 일이 있다.
    fn drop(&mut self) {
        if self.is_closed() {
            return;
        }
        let pid = self.pid() as libc::pid_t;
        match self.kind {
            // SIGTERM을 받으면 바이너리를 놓아주고 끝난다
            Kind::Debugger => {
                unsafe { libc::kill(pid, libc::SIGTERM) };
                let _ = self.child.wait();
            }
            // 대화형 셸은 SIGTERM을 무시한다. 무엇을 실행했는지 모르므로 끝나기를 기다리지는 않는다
            Kind::Shell | Kind::Core => {
                unsafe { libc::kill(pid, libc::SIGHUP) };
            }
        }
    }
}
