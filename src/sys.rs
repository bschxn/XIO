//! 시스템 호출을 감싼 얇은 계층. 유닉스마다 다른 이름과 타입은 되도록 여기서 맞춘다.

use std::fs::File;
use std::io;
use std::mem;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, RawFd};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

pub const STDIN: RawFd = 0;
pub const STDOUT: RawFd = 1;

pub fn check(ret: libc::c_int) -> io::Result<libc::c_int> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(ret)
    }
}

// ---------------------------------------------------------------------------
// 읽기, 쓰기, 기다리기
// ---------------------------------------------------------------------------

pub fn read(fd: RawFd, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

pub fn write(fd: RawFd, buf: &[u8]) -> io::Result<usize> {
    loop {
        let n = unsafe { libc::write(fd, buf.as_ptr().cast(), buf.len()) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

pub fn write_all(fd: RawFd, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        match write(fd, buf) {
            Ok(n) => buf = &buf[n..],
            // 셸이 터미널을 논블로킹으로 넘겨준 경우
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                poll(&mut [watch(fd, libc::POLLOUT)], None)?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    unsafe {
        let flags = check(libc::fcntl(fd, libc::F_GETFL))?;
        check(libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK))?;
    }
    Ok(())
}

/// `poll`에 넣을 항목. `fd`가 음수면 커널이 건너뛴다.
pub fn watch(fd: RawFd, events: libc::c_short) -> libc::pollfd {
    libc::pollfd {
        fd,
        events,
        revents: 0,
    }
}

/// 시그널에 끊기면 아무 일도 없었던 것으로 돌려준다.
pub fn poll(fds: &mut [libc::pollfd], timeout: Option<Duration>) -> io::Result<()> {
    // 0으로 내림하면 남은 시간이 1ms 미만일 때 헛돈다
    let millis = timeout.map_or(-1, |t| t.as_micros().div_ceil(1000) as libc::c_int);
    let ret = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, millis) };
    match check(ret) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::Interrupted => {
            fds.iter_mut().for_each(|fd| fd.revents = 0);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// 시그널
// ---------------------------------------------------------------------------

static SIGNAL_PIPE: AtomicI32 = AtomicI32::new(-1);

/// `errno`가 있는 자리.
fn errno() -> *mut libc::c_int {
    unsafe {
        #[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
        return libc::__error();
        #[cfg(any(target_os = "netbsd", target_os = "openbsd", target_os = "android"))]
        return libc::__errno();
        #[cfg(any(target_os = "linux", target_os = "dragonfly"))]
        return libc::__errno_location();
    }
}

extern "C" fn on_signal(signal: libc::c_int) {
    // 핸들러에서는 할 수 있는 일이 거의 없으므로 번호만 파이프에 적고, 처리는 이벤트 루프가 한다
    let byte = signal as u8;
    unsafe {
        let before = *errno();
        libc::write(
            SIGNAL_PIPE.load(Ordering::Relaxed),
            (&raw const byte).cast(),
            1,
        );
        *errno() = before;
    }
}

/// 시그널을 받으면 그 번호가 한 바이트로 나오는 파이프.
pub fn catch_signals(signals: &[libc::c_int]) -> io::Result<File> {
    let (reader, writer) = io::pipe()?;
    set_nonblocking(reader.as_raw_fd())?;
    set_nonblocking(writer.as_raw_fd())?;
    SIGNAL_PIPE.store(writer.into_raw_fd(), Ordering::Relaxed);
    for &signal in signals {
        let handler = on_signal as extern "C" fn(libc::c_int);
        if unsafe { libc::signal(signal, handler as libc::sighandler_t) } == libc::SIG_ERR {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(unsafe { File::from_raw_fd(reader.into_raw_fd()) })
}

/// 이 프로세스가 띄우는 것이 남길 수 있는 코어 파일의 크기.
pub fn core_limit() -> libc::rlimit {
    let mut limit: libc::rlimit = unsafe { mem::zeroed() };
    // 유효한 인자로는 실패하지 않는다
    unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut limit) };
    limit
}

// ---------------------------------------------------------------------------
// 터미널
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

pub fn terminal_size() -> Size {
    let mut size: libc::winsize = unsafe { mem::zeroed() };
    let ret = unsafe { libc::ioctl(STDOUT, libc::TIOCGWINSZ as _, &mut size) };
    if ret == 0 && size.ws_col > 0 && size.ws_row > 0 {
        Size {
            cols: size.ws_col,
            rows: size.ws_row,
        }
    } else {
        Size { cols: 80, rows: 24 }
    }
}

fn get_termios(fd: RawFd) -> io::Result<libc::termios> {
    let mut termios: libc::termios = unsafe { mem::zeroed() };
    check(unsafe { libc::tcgetattr(fd, &mut termios) })?;
    Ok(termios)
}

fn set_termios(fd: RawFd, termios: &libc::termios) -> io::Result<()> {
    check(unsafe { libc::tcsetattr(fd, libc::TCSADRAIN, termios) })?;
    Ok(())
}

/// 살아 있는 동안 키 입력을 그대로 받는다. 사라질 때 원래 설정으로 되돌린다.
pub struct RawTerminal {
    saved: libc::termios,
    raw: libc::termios,
}

impl RawTerminal {
    pub fn enable() -> io::Result<Self> {
        let saved = get_termios(STDIN)?;
        let mut raw = saved;
        raw.c_iflag &= !(libc::IGNBRK
            | libc::BRKINT
            | libc::PARMRK
            | libc::INPCK
            | libc::ISTRIP
            | libc::INLCR
            | libc::IGNCR
            | libc::ICRNL
            | libc::IXON);
        raw.c_lflag &= !(libc::ECHO | libc::ECHONL | libc::ICANON | libc::ISIG | libc::IEXTEN);
        // 출력 쪽 \n → \r\n 변환은 켜 둔다. 바이너리 출력을 그대로 흘려보내도 줄이 맞는다
        raw.c_oflag |= libc::OPOST | libc::ONLCR;
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        set_termios(STDIN, &raw)?;
        Ok(Self { saved, raw })
    }

    /// 다른 프로그램이 쓰게 원래 설정으로 돌려놓는다.
    pub fn suspend(&self) -> io::Result<()> {
        set_termios(STDIN, &self.saved)
    }

    pub fn resume(&self) -> io::Result<()> {
        reclaim_terminal()?;
        set_termios(STDIN, &self.raw)
    }
}

impl Drop for RawTerminal {
    fn drop(&mut self) {
        // 다른 그룹이 터미널을 쓰고 있을 때 건드리면 SIGTTOU를 받고 멈춘다. 설정은 그쪽이 맡는다
        if unsafe { libc::tcgetpgrp(STDIN) == libc::getpgrp() } {
            let _ = set_termios(STDIN, &self.saved);
        }
    }
}

/// 터미널을 가져간 프로세스 그룹이 돌려주지 않고 사라졌으면 되찾는다.
///
/// 셸은 끝날 때 터미널을 돌려주지만, `exec zsh`로 바뀐 셸은 원래 주인을 몰라 그대로 끝난다.
fn reclaim_terminal() -> io::Result<()> {
    unsafe {
        let owner = libc::tcgetpgrp(STDIN);
        let gone = owner > 1
            && libc::kill(-owner, 0) == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if !gone {
            return Ok(());
        }
        give_terminal(libc::getpgrp())
    }
}

fn give_terminal(group: libc::pid_t) -> io::Result<()> {
    unsafe {
        // 터미널의 주인이 아닌 그룹이 부르면 SIGTTOU를 받고 멈추므로 잠시 막는다
        let mut block = mem::zeroed();
        let mut before = mem::zeroed();
        libc::sigemptyset(&mut block);
        libc::sigaddset(&mut block, libc::SIGTTOU);
        libc::pthread_sigmask(libc::SIG_BLOCK, &block, &mut before);
        let result = check(libc::tcsetpgrp(STDIN, group));
        libc::pthread_sigmask(libc::SIG_SETMASK, &before, std::ptr::null_mut());
        result?;
    }
    Ok(())
}

/// 터미널을 가져간 자식이 저 혼자 멈췄으면 함께 멈추고, `fg`로 돌아오면 함께 움직인다.
///
/// bash에서 `suspend`를 치면 이렇게 된다. 그냥 두면 터미널을 쓸 프로그램이 남지 않는다.
pub fn stop_along(child: u32) -> io::Result<()> {
    let child = child as libc::pid_t;
    unsafe {
        let mut info: libc::siginfo_t = mem::zeroed();
        let stops = libc::WSTOPPED | libc::WNOHANG;
        check(libc::waitid(
            libc::P_PID,
            child as libc::id_t,
            &mut info,
            stops,
        ))?;
        // 같은 그룹이면 Ctrl+Z로 이미 함께 멈췄다
        if info.si_pid() != child || libc::getpgid(child) == libc::getpgrp() {
            return Ok(());
        }
        give_terminal(libc::getpgrp())?;
        // XIO를 띄운 셸이 없으면 커널이 이 시그널을 무시하므로 바로 다시 움직인다
        libc::kill(0, libc::SIGTSTP);
        give_terminal(child)?;
        libc::kill(-child, libc::SIGCONT);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// pty
// ---------------------------------------------------------------------------

/// (XIO가 읽는 쪽, 바이너리에 줄 쪽)
pub fn open_pty(size: Size) -> io::Result<(File, File)> {
    let flags = libc::O_RDWR | libc::O_NOCTTY;
    let master = unsafe { File::from_raw_fd(check(libc::posix_openpt(flags))?) };
    let fd = master.as_raw_fd();
    let slave = unsafe {
        // posix_openpt가 O_CLOEXEC을 받지 않는 유닉스도 있다
        check(libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC))?;
        check(libc::grantpt(fd))?;
        check(libc::unlockpt(fd))?;
        // 이름이 하나뿐인 버퍼에 담겨 나오므로 열 때까지 다른 스레드가 부르지 못하게 한다.
        // 버퍼를 따로 받는 ptsname_r은 없는 유닉스도 있다
        static NAME: Mutex<()> = Mutex::new(());
        let _name = NAME.lock();
        let name = libc::ptsname(fd);
        if name.is_null() {
            return Err(io::Error::last_os_error());
        }
        File::from_raw_fd(check(libc::open(name, flags | libc::O_CLOEXEC))?)
    };

    // 출력 바이트를 손대지 않게 한다. 기본값이면 \n이 \r\n으로 바뀌어 히스토리에 남는다
    let mut termios = get_termios(slave.as_raw_fd())?;
    termios.c_oflag &= !libc::OPOST;
    termios.c_lflag &= !(libc::ECHO | libc::ECHONL);
    set_termios(slave.as_raw_fd(), &termios)?;

    resize_pty(fd, size)?;
    set_nonblocking(fd)?;
    Ok((master, slave))
}

pub fn resize_pty(fd: RawFd, size: Size) -> io::Result<()> {
    let size = libc::winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    check(unsafe { libc::ioctl(fd, libc::TIOCSWINSZ as _, &size) })?;
    Ok(())
}
