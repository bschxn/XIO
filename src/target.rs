//! XIO가 상대하는 것. 로컬 바이너리든 원격 서버든 나머지 코드는 같은 방법으로 주고받는다.

use std::io;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::time::Duration;

use crate::process::{Binary, Process};
use crate::remote::{Remote, Server};
use crate::socket::{Output, Socket};
use crate::sys::{self, Size};

/// `run`이 시작할 것.
pub enum Target {
    Binary(Binary),
    Server(Server),
}

impl Target {
    pub fn name(&self) -> String {
        match self {
            Self::Binary(binary) => binary.name(),
            Self::Server(server) => server.name(),
        }
    }

    /// 같은 것을 고르려면 `xio>`에 칠 명령.
    pub fn command(&self) -> String {
        match self {
            Self::Binary(binary) => binary.command(),
            Self::Server(server) => server.command(),
        }
    }
}

/// 실행 중인 바이너리, 또는 이어진 서버.
pub enum Peer {
    Process(Process),
    Remote(Remote),
}

/// 어떻게 끝났는가.
#[derive(Clone, Copy)]
pub enum End {
    Exited(ExitStatus),
    /// 서버가 연결을 끊었다
    Disconnected,
}

impl End {
    pub fn signal(self) -> Option<i32> {
        match self {
            Self::Exited(status) => status.signal(),
            Self::Disconnected => None,
        }
    }

    pub fn dumped_core(self) -> bool {
        matches!(self, Self::Exited(status) if status.core_dumped())
    }
}

impl Peer {
    fn socket(&mut self) -> &mut Socket {
        match self {
            Self::Process(process) => &mut process.input,
            Self::Remote(remote) => &mut remote.socket,
        }
    }

    pub fn process(&self) -> Option<&Process> {
        match self {
            Self::Process(process) => Some(process),
            Self::Remote(_) => None,
        }
    }

    /// `poll`로 기다릴 것들. 둘 중 하나라도 준비되면 `read`와 `push_input`을 부른다.
    pub fn watches(&self) -> [libc::pollfd; 2] {
        match self {
            Self::Process(process) => process.watches(),
            Self::Remote(remote) => [remote.socket.watch(), sys::watch(-1, 0)],
        }
    }

    pub fn read(&mut self, buf: &mut [u8]) -> io::Result<Output> {
        match self {
            Self::Process(process) => process.read(buf),
            Self::Remote(remote) => Ok(remote.socket.read(buf)),
        }
    }

    pub fn send(&mut self, data: &[u8]) -> Result<(), String> {
        let sent = self.socket().send(data);
        sent.map_err(|_| self.input_closed())
    }

    pub fn push_input(&mut self) -> Result<(), String> {
        let pushed = self.socket().push();
        pushed.map_err(|_| self.input_closed())
    }

    pub fn close_input(&mut self) -> Result<(), String> {
        let closed = self.socket().close_input();
        closed.map_err(|_| self.input_closed())
    }

    /// 터미널에서 Ctrl+C를 누른 것과 같다. 서버에는 터미널이 없으므로 그 바이트를 보낸다.
    pub fn interrupt(&mut self) -> Result<(), String> {
        match self {
            Self::Process(process) => process.interrupt().map_err(|e| e.to_string()),
            Self::Remote(_) => self.send(&[0x03]),
        }
    }

    pub fn resize(&self, size: Size) -> io::Result<()> {
        self.process()
            .map_or(Ok(()), |process| process.resize(size))
    }

    /// 보낸 것에 대한 반응이 오기까지 더 걸리는 시간.
    pub fn round_trip(&self) -> Duration {
        match self {
            Self::Process(_) => Duration::ZERO,
            Self::Remote(remote) => remote.round_trip,
        }
    }

    /// XIO가 끝냈을 때의 보고. `whose`는 `the previous run` 같은 말이고, 없으면 이름을 쓴다.
    pub fn stopped(&self, whose: Option<&str>) -> String {
        match self {
            Self::Process(process) => {
                let whose = whose.unwrap_or(&process.name);
                format!("Killed {whose} (pid {})", process.pid())
            }
            Self::Remote(remote) => format!("Disconnected from {}", remote.name),
        }
    }

    fn input_closed(&self) -> String {
        let who = match self {
            Self::Process(_) => "binary",
            Self::Remote(_) => "server",
        };
        format!("the {who} no longer takes input")
    }
}
