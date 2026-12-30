//! 죽은 바이너리가 남긴 코어 파일 찾기.
//!
//! 어디에 어떤 이름으로 남는지는 커널 설정(`core_pattern`)이 정한다. 파일로 바로 쓰는 시스템도 있고,
//! 다른 프로그램에 넘겨 따로 보관하게 하는 시스템도 있다.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::process::Binary;
use crate::sys;

/// 우분투의 apport가 코어를 두는 곳
const APPORT: &str = "/var/lib/apport/coredump";
/// 파일에 적히는 시각은 시계보다 조금 늦을 수 있다
const CLOCK_LAG: Duration = Duration::from_millis(10);

/// 코어를 남기고 죽은 바이너리.
#[derive(Debug, Clone)]
pub struct Crash {
    pub name: String,
    pub pid: u32,
    pub path: PathBuf,
    /// 띄운 시각. 이보다 오래된 파일은 다른 실행이 남긴 것이다
    pub started: SystemTime,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Core {
    File(PathBuf),
    /// systemd가 보관하고 있어 `coredumpctl`로 열어야 한다
    Systemd,
}

/// 코어를 남길 수 없는 환경이면 그 이유.
pub fn check_allowed() -> Result<(), String> {
    match sys::core_limit().rlim_max {
        0 => Err("core files are turned off here (ulimit -Hc is 0)".into()),
        _ => Ok(()),
    }
}

impl Crash {
    pub fn core(&self) -> Result<Core, String> {
        let read = |name| fs::read_to_string(format!("/proc/sys/kernel/{name}"));
        let pattern = read("core_pattern").map_err(|_| "gdb core works only on Linux")?;
        let boot = read("random/boot_id").unwrap_or_default();
        let core = self.find(pattern.trim_end(), Path::new(APPORT), boot.trim_end())?;
        if let Core::File(path) = &core {
            // setuid 바이너리의 코어는 root만 읽을 수 있다
            File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        }
        Ok(core)
    }

    fn find(&self, pattern: &str, apport: &Path, boot: &str) -> Result<Core, String> {
        let pid = self.pid;
        let Some(handler) = pattern.strip_prefix('|') else {
            let (folder, name) = pattern.rsplit_once('/').unwrap_or((".", pattern));
            let folder = if folder.is_empty() { "/" } else { folder };
            let name = wildcards(name, pid);
            // `core_uses_pid`가 켜져 있으면 커널이 끝에 pid를 붙인다
            let with_pid = format!("{name}.{pid}");
            return self.newest(folder.as_ref(), &[&name, &with_pid]);
        };
        let handler = handler.split_whitespace().next().unwrap_or_default();
        let handler = handler.rsplit('/').next().unwrap_or_default();
        match handler {
            "apport" => self.newest(apport, &[&format!("core.*.{boot}.{pid}.*")]),
            "systemd-coredump" if Binary::exists("coredumpctl") => Ok(Core::Systemd),
            _ => Err(format!(
                "{handler} took the core file, xio does not know where it is"
            )),
        }
    }

    /// 이름이 맞고 이 실행이 시작된 뒤에 쓰인 것 중 가장 새것.
    fn newest(&self, folder: &Path, patterns: &[&str]) -> Result<Core, String> {
        let files = fs::read_dir(folder).into_iter().flatten().flatten();
        let found = files.filter_map(|file| {
            let name = file.file_name();
            let name = name.to_string_lossy();
            let written = file.metadata().ok()?.modified().ok()?;
            let fits = patterns.iter().any(|pattern| matches(pattern, &name));
            (fits && written + CLOCK_LAG >= self.started).then(|| (written, file.path()))
        });
        match found.max() {
            Some((_, path)) => Ok(Core::File(path)),
            None => Err(format!(
                "no core file for pid {} in {}",
                self.pid,
                folder.display()
            )),
        }
    }

    /// gdb에 함께 줄 실행 파일. 스크립트였다면 죽은 것은 그 해석기라 줄 것이 없다.
    pub fn program(&self) -> Option<&Path> {
        let mut magic = [0; 4];
        File::open(&self.path).ok()?.read_exact(&mut magic).ok()?;
        (magic == *b"\x7fELF").then_some(&self.path)
    }
}

/// `core_pattern`의 `%p`는 pid로, 미리 알 수 없는 나머지는 `*`로 바꾼다.
fn wildcards(pattern: &str, pid: u32) -> String {
    let mut chars = pattern.chars();
    let mut name = String::new();
    while let Some(c) = chars.next() {
        match c {
            '%' => match chars.next() {
                Some('p') => name.push_str(&pid.to_string()),
                Some('%') => name.push('%'),
                Some(_) => name.push('*'),
                None => {}
            },
            c => name.push(c),
        }
    }
    name
}

/// `*`는 아무 글자나 몇 개든 맞는다.
fn matches(pattern: &str, name: &str) -> bool {
    let Some((head, rest)) = pattern.split_once('*') else {
        return pattern == name;
    };
    let Some(name) = name.strip_prefix(head) else {
        return false;
    };
    let mut tails = name.char_indices().map(|(at, _)| &name[at..]);
    tails.any(|tail| matches(rest, tail)) || matches(rest, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("xio-core-{name}-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        /// `age`초 전에 쓰인 파일.
        fn file(&self, name: &str, age: u64) -> PathBuf {
            let path = self.0.join(name);
            let file = File::create(&path).unwrap();
            let time = SystemTime::now() - Duration::from_secs(age);
            file.set_modified(time).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// 1분 전에 띄운 pid 42.
    fn crash() -> Crash {
        Crash {
            name: "./vuln".into(),
            pid: 42,
            path: "/tmp/vuln".into(),
            started: SystemTime::now() - Duration::from_secs(60),
        }
    }

    #[test]
    fn a_pattern_names_the_file() {
        let folder = Folder::new("pattern");
        let find = |name: &str| {
            let pattern = format!("{}/{name}", folder.0.display());
            crash().find(&pattern, Path::new("/nowhere"), "boot")
        };
        let missing = format!("no core file for pid 42 in {}", folder.0.display());
        folder.file("core", 90);
        assert_eq!(find("core"), Err(missing.clone()), "older than the run");
        let plain = folder.file("core", 30);
        assert_eq!(find("core"), Ok(Core::File(plain)));
        folder.file("core.41", 1);
        let with_pid = folder.file("core.42", 20);
        assert_eq!(find("core"), Ok(Core::File(with_pid.clone())));
        assert_eq!(find("core.%p"), Ok(Core::File(with_pid)));
        assert_eq!(find("%e.%p.core"), Err(missing));
        folder.file("vuln.41.core", 1);
        let named = folder.file("vuln.42.core", 1);
        assert_eq!(find("%e.%p.core"), Ok(Core::File(named)));
    }

    #[test]
    fn apport_keeps_files_by_boot_and_pid() {
        let folder = Folder::new("apport");
        let find = || crash().find("|/usr/share/apport/apport -p%p -- %E", &folder.0, "b-1");
        folder.file("core._home_me_vuln.1000.b-1.421.99", 1);
        folder.file("core._home_me_vuln.1000.b-0.42.99", 1);
        assert!(find().is_err());
        let file = folder.file("core._home_me_한글_vuln.1000.b-1.42.99", 1);
        assert_eq!(find(), Ok(Core::File(file)));
    }

    #[test]
    fn an_unknown_handler_is_named() {
        let find = |pattern| crash().find(pattern, Path::new("/nowhere"), "boot");
        assert_eq!(
            find("|/wsl-capture-crash %t %E %p %s"),
            Err("wsl-capture-crash took the core file, xio does not know where it is".into())
        );
    }

    #[test]
    fn stars_match_anything() {
        for (pattern, name, fits) in [
            ("core", "core", true),
            ("core", "core.1", false),
            ("core.*", "core.", true),
            ("*.1", "a.1.1", true),
            ("*.1", "a.1.2", false),
            ("a*b*c", "a한b글c", true),
            ("a*b*c", "acb", false),
        ] {
            assert_eq!(matches(pattern, name), fits, "{pattern} {name}");
        }
        assert_eq!(wildcards("100%%.%e.%p%", 7), "100%.*.7");
    }
}
