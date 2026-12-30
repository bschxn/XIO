//! 색. 터미널의 기본 16색만 써서 사용자의 테마를 따른다.
//!
//! 바이너리 출력은 기본색, XIO가 내는 글자는 색이 있어서 둘이 구분된다.

/// SGR 코드.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style(pub &'static str);

pub const PLAIN: Style = Style("");
pub const BOLD: Style = Style("1");
/// 줄 번호, 0x00, 부가 설명
pub const DIM: Style = Style("2");

/// 바이너리가 실행 중일 때와 아닐 때의 `xio>`
pub const PROMPT_LIVE: Style = Style("1;32");
pub const PROMPT_IDLE: Style = Style("1;34");
/// 직접 모드의 `$ `
pub const PROMPT_DIRECT: Style = Style("1;31");
pub const LOGO: Style = Style("36");

pub const COMMAND: Style = Style("1;36");
pub const OPTION: Style = Style("36");
pub const FUNCTION: Style = Style("1;35");
/// 문자열과 `{hex}`
pub const TEXT: Style = Style("33");
pub const NUMBER: Style = Style("96");
/// 변수와 히스토리
pub const REFERENCE: Style = Style("32");
/// 보낼 때마다 변하는 변수
pub const COUNTER: Style = Style("94");
/// 보이지 않아 `\x00`으로 적은 바이트
pub const ESCAPE: Style = Style("35");

/// 파일 목록의 폴더와 실행 파일. `ls`와 같은 색이다
pub const FOLDER: Style = Style("1;34");
pub const PROGRAM: Style = Style("1;32");

/// 후보 목록에서 고르고 있는 것
pub const SELECTED: Style = Style("7");

/// XIO가 알리는 말의 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    Good,
    Info,
    Warn,
    Bad,
}

impl Note {
    /// (표시, 표시의 색, 글의 색)
    pub fn look(self) -> (&'static str, Style, Style) {
        match self {
            Self::Good => ("[+] ", Style("1;32"), Style("32")),
            Self::Info => ("[*] ", Style("1;36"), Style("36")),
            Self::Warn => ("[!] ", Style("1;33"), Style("33")),
            Self::Bad => ("[-] ", Style("1;31"), Style("31")),
        }
    }
}
