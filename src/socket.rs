//! 상대(바이너리나 서버)와 잇는 소켓. 상대가 읽지 않아도 XIO가 멈추지 않게 보낼 것을 쌓아 둔다.

use std::collections::VecDeque;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};

use crate::sys::{self, check};

pub struct Socket {
    fd: OwnedFd,
    /// 상대가 아직 읽지 않아 소켓에 넣지 못한 데이터
    queue: VecDeque<u8>,
    writable: Input,
    /// 상대가 이 소켓으로 내보낸 출력을 아직 읽을 수 있는가
    readable: bool,
}

#[derive(PartialEq)]
enum Input {
    Open,
    /// 밀린 데이터까지 보내면 닫는다
    Closing,
    Closed,
}

/// 출력을 읽은 결과.
pub enum Output {
    Data(usize),
    /// 지금은 없음
    Empty,
    /// 더 나올 수 없음
    Closed,
}

impl Socket {
    pub fn new(fd: OwnedFd) -> io::Result<Self> {
        sys::set_nonblocking(fd.as_raw_fd())?;
        Ok(Self {
            fd,
            queue: VecDeque::new(),
            writable: Input::Open,
            readable: true,
        })
    }

    /// `poll`로 기다릴 것.
    pub fn watch(&self) -> libc::pollfd {
        let mut events = 0;
        if self.readable {
            events |= libc::POLLIN;
        }
        if !self.queue.is_empty() {
            events |= libc::POLLOUT;
        }
        // 기다릴 것이 없는데도 넣으면 끊긴 소켓이 계속 준비됐다고 나와 헛돈다
        let fd = if events == 0 { -1 } else { self.fd.as_raw_fd() };
        sys::watch(fd, events)
    }

    pub fn read(&mut self, buf: &mut [u8]) -> Output {
        if !self.readable {
            return Output::Closed;
        }
        // 네트워크가 끊긴 것도 상대가 닫은 것과 같다
        let output = read_from(self.fd.as_raw_fd(), buf).unwrap_or(Output::Closed);
        self.readable = !matches!(output, Output::Closed);
        output
    }

    /// 바이트를 그대로 보낸다. 상대가 읽지 않으면 밀어 두고 돌아온다.
    pub fn send(&mut self, data: &[u8]) -> io::Result<()> {
        if self.writable != Input::Open {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.queue.extend(data);
        self.push()
    }

    /// 밀린 데이터를 지금 들어가는 만큼 넣는다.
    pub fn push(&mut self) -> io::Result<()> {
        while !self.queue.is_empty() {
            match sys::write(self.fd.as_raw_fd(), self.queue.as_slices().0) {
                Ok(n) => drop(self.queue.drain(..n)),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => {
                    self.queue.clear();
                    self.writable = Input::Closed;
                    return Err(e);
                }
            }
        }
        if self.writable == Input::Closing {
            self.writable = Input::Closed;
            check(unsafe { libc::shutdown(self.fd.as_raw_fd(), libc::SHUT_WR) })?;
        }
        Ok(())
    }

    /// 밀린 데이터까지 보낸 뒤 닫는다. 상대는 입력의 끝(EOF)을 본다.
    pub fn close_input(&mut self) -> io::Result<()> {
        if self.writable == Input::Open {
            self.writable = Input::Closing;
        }
        self.push()
    }
}

pub fn read_from(fd: RawFd, buf: &mut [u8]) -> io::Result<Output> {
    match sys::read(fd, buf) {
        Ok(0) => Ok(Output::Closed),
        Ok(n) => Ok(Output::Data(n)),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(Output::Empty),
        // 상대 쪽이 닫혔다. pty는 EIO, 읽지 않은 입력이 남은 소켓은 ECONNRESET을 준다
        Err(e) if matches!(e.raw_os_error(), Some(libc::EIO | libc::ECONNRESET)) => {
            Ok(Output::Closed)
        }
        Err(e) => Err(e),
    }
}
