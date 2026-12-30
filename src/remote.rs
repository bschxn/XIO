//! 원격 서버와의 TCP 연결.

use std::io;
use std::net::{TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use crate::socket::Socket;

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq)]
pub struct Server {
    host: String,
    port: u16,
}

impl Server {
    pub fn parse(host: &str, port: &str) -> Result<Self, String> {
        match port.parse() {
            Ok(port @ 1..) => Ok(Self {
                host: host.into(),
                port,
            }),
            _ => Err(format!("{port} is not a port, it goes from 1 to 65535")),
        }
    }

    pub fn command(&self) -> String {
        format!("remote {} {}", self.host, self.port)
    }

    pub fn name(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// 연결을 시도하는 중. 이름 찾기와 연결은 오래 걸릴 수 있어 다른 스레드가 한다.
pub struct Connecting {
    name: String,
    result: Receiver<io::Result<(TcpStream, Duration)>>,
    /// 결과가 나오면 닫힌다
    done: io::PipeReader,
}

impl Connecting {
    pub fn start(server: &Server) -> io::Result<Self> {
        let (done, notify) = io::pipe()?;
        let (sender, result) = mpsc::channel();
        let Server { host, port } = server.clone();
        // 그만두면 스레드는 버린다. 결과를 받을 곳이 없으면 연결은 바로 닫힌다
        thread::spawn(move || {
            let _ = sender.send(connect(&host, port));
            drop(notify);
        });
        Ok(Self {
            name: server.name(),
            result,
            done,
        })
    }

    pub fn watch(&self) -> libc::pollfd {
        crate::sys::watch(self.done.as_raw_fd(), libc::POLLIN)
    }

    /// 아직이면 `None`.
    pub fn finish(&self) -> Option<Result<Remote, String>> {
        let result = match self.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(io::Error::other("the attempt was lost")),
        };
        let remote = result.and_then(|(stream, round_trip)| {
            stream.set_nodelay(true)?;
            Ok(Remote {
                name: self.name.clone(),
                socket: Socket::new(stream.into())?,
                round_trip,
            })
        });
        Some(remote.map_err(|e| format!("cannot connect to {}: {}", self.name, reason(&e))))
    }
}

/// 연결과, 서버까지 다녀오는 데 걸린 시간.
fn connect(host: &str, port: u16) -> io::Result<(TcpStream, Duration)> {
    let mut last = io::ErrorKind::HostUnreachable.into();
    for address in (host, port).to_socket_addrs()? {
        let start = Instant::now();
        match TcpStream::connect_timeout(&address, TIMEOUT) {
            Ok(stream) => return Ok((stream, start.elapsed())),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn reason(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::ConnectionRefused => "connection refused".into(),
        io::ErrorKind::TimedOut => "no answer".into(),
        io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => "unreachable".into(),
        // 이름을 못 찾은 오류에는 종류도 번호도 없다
        _ if error.to_string().contains("lookup") => "unknown host".into(),
        _ => error.to_string(),
    }
}

/// 이어진 서버.
pub struct Remote {
    pub name: String,
    pub socket: Socket,
    pub round_trip: Duration,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers() {
        let name = |host, port| Server::parse(host, port).map(|server| server.name());
        assert_eq!(name("example.com", "1337"), Ok("example.com:1337".into()));
        assert_eq!(name("::1", "80"), Ok("[::1]:80".into()));
        for port in ["0", "65536", "http", "-1", ""] {
            assert!(name("a", port).is_err(), "{port}");
        }
    }
}
