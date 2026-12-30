//! 바이트와 글자 사이.

/// 바이트열의 맨 앞에 있는 것.
#[derive(Debug, PartialEq)]
pub enum Decoded {
    /// 눈에 보이는 글자
    Char(char),
    /// 보이지 않거나 UTF-8이 아닌 바이트
    Byte(u8),
    /// 글자의 앞부분만 있음
    Incomplete,
}

/// 맨 앞에서 하나를 읽고, 읽은 바이트 수와 함께 돌려준다. `data`는 비어 있으면 안 된다.
pub fn decode(data: &[u8]) -> (Decoded, usize) {
    let head = &data[..data.len().min(4)];
    let valid = match str::from_utf8(head) {
        Ok(text) => text,
        Err(e) if e.valid_up_to() > 0 => {
            str::from_utf8(&head[..e.valid_up_to()]).unwrap_or_default()
        }
        Err(e) if e.error_len().is_none() => return (Decoded::Incomplete, head.len()),
        Err(_) => "",
    };
    match valid.chars().next() {
        Some(c) if is_visible(c) => (Decoded::Char(c), c.len_utf8()),
        _ => (Decoded::Byte(data[0]), 1),
    }
}

/// 출력을 화면에 옮길 때의 한 조각.
#[derive(Debug, PartialEq)]
pub enum Piece<'a> {
    /// 글자. 보이지 않는 글자가 섞여 있을 수 있다
    Text(&'a str),
    /// 글자가 아닌 바이트
    Binary(&'a [u8]),
    /// 글자가 잘려 있어 더 읽어야 안다
    Incomplete,
}

/// 맨 앞 조각과 그 길이. `previous`는 바로 앞에 있던 바이트, `last`는 더 올 것이 없는가.
///
/// 누출된 주소의 일부가 우연히 올바른 UTF-8이면 엉뚱한 한자로 보여 바이트가 가려진다. 그래서 ASCII가
/// 아닌 바이트는 잇닿은 것끼리 묶어서 보고, 깨진 바이트가 섞였거나 제어 문자와 붙어 있으면 모두
/// 바이트로 본다.
pub fn next_piece(data: &[u8], previous: u8, last: bool) -> (Piece<'_>, usize) {
    let run = |wanted: fn(u8) -> bool| {
        let end = data.iter().position(|&b| !wanted(b));
        &data[..end.unwrap_or(data.len())]
    };
    let ascii = run(|b| matches!(b, b' '..=b'~'));
    if !ascii.is_empty() {
        return (
            Piece::Text(str::from_utf8(ascii).unwrap_or_default()),
            ascii.len(),
        );
    }
    let high = run(|b| b >= 0x80);
    if high.is_empty() {
        return (Piece::Binary(&data[..1]), 1);
    }
    let next = data.get(high.len()).copied();
    let suspicious = |b| matches!(b, 0x01..=0x08 | 0x0b | 0x0c | 0x0e..=0x1a | 0x1c..=0x1f | 0x7f);
    if suspicious(previous) || next.is_some_and(suspicious) {
        return (Piece::Binary(high), high.len());
    }
    match str::from_utf8(high) {
        Ok(text) => (Piece::Text(text), high.len()),
        Err(e) if e.error_len().is_none() && next.is_none() && !last => {
            match str::from_utf8(&high[..e.valid_up_to()]) {
                Ok(text) if !text.is_empty() => (Piece::Text(text), text.len()),
                _ => (Piece::Incomplete, high.len()),
            }
        }
        Err(_) => (Piece::Binary(high), high.len()),
    }
}

pub fn is_visible(c: char) -> bool {
    width(c) > 0
}

pub fn escape(byte: u8) -> String {
    format!("\\x{byte:02x}")
}

/// 글자가 차지하는 칸 수. 눈에 보이고 폭이 확실한 글자만 알고, 나머지는 0이다.
///
/// 보이지 않는 글자를 그대로 내보내면 그 바이트가 화면에서 사라진다. 예를 들어 `de ad`는 UTF-8로는
/// 앞 글자에 겹쳐 찍히는 기호다. 그래서 모르는 글자는 보이지 않는다고 보고 바이트로 드러낸다.
pub fn width(c: char) -> usize {
    match c as u32 {
        // 제어 문자, 빈칸처럼 보이지만 빈칸이 아닌 글자, 비어 있는 자리
        0..0x20 | 0x7f..=0xa0 | 0xad | 0x2800 | 0x3000 | 0x3164 => 0,
        // 두 칸짜리 그림으로 그려지는 기호
        0x231a..=0x231b
        | 0x2329..=0x232a
        | 0x23e9..=0x23ec
        | 0x23f0
        | 0x23f3
        | 0x25fd..=0x25fe
        | 0x2614..=0x2615
        | 0x2648..=0x2653
        | 0x267f
        | 0x2693
        | 0x26a1
        | 0x26aa..=0x26ab
        | 0x26bd..=0x26be
        | 0x26c4..=0x26c5
        | 0x26ce
        | 0x26d4
        | 0x26ea
        | 0x26f2..=0x26f3
        | 0x26f5
        | 0x26fa
        | 0x26fd
        | 0x2705
        | 0x270a..=0x270b
        | 0x2728
        | 0x274c
        | 0x274e
        | 0x2753..=0x2755
        | 0x2757
        | 0x2795..=0x2797
        | 0x27b0
        | 0x27bf
        | 0x2b1b..=0x2b1c
        | 0x2b50
        | 0x2b55 => 2,
        // 라틴, 그리스, 키릴 문자
        0x20..0x300 | 0x370..=0x482 | 0x48a..=0x52f | 0x1e00..=0x1fff => 1,
        // 문장 부호, 화살표, 수학 기호, 상자 그리기
        0x2010..=0x2027 | 0x2030..=0x205e | 0x2070..=0x20cf | 0x2100..=0x2bff => 1,
        // 한글, 한자, 가나
        0x2e80..=0x3029
        | 0x3030..=0x303e
        | 0x3041..=0x3096
        | 0x309b..=0xa4cf
        | 0xac00..=0xd7a3
        | 0xf900..=0xfaff
        | 0xfe30..=0xfe6f
        | 0xff01..=0xff60
        | 0xffe0..=0xffe6
        | 0x20000..=0x3fffd => 2,
        // 반각 가나와 한글
        0xff61..=0xff9f | 0xffa1..=0xffdc => 1,
        // 이모지
        0x1f300..=0x1f64f | 0x1f680..=0x1f6ff | 0x1f900..=0x1f9ff | 0x1fa70..=0x1faff => 2,
        _ => 0,
    }
}

pub fn text_width(text: &str) -> usize {
    text.chars().map(width).sum()
}

/// 맨 앞의 색 지정(`ESC [ … m`).
pub enum Sgr {
    /// 길이
    Complete(usize),
    Incomplete,
    /// 다른 시퀀스이거나 시퀀스가 아님
    Other,
}

pub fn leading_sgr(data: &[u8]) -> Sgr {
    let Some(rest) = data.strip_prefix(b"\x1b") else {
        return Sgr::Other;
    };
    match rest.first() {
        None => return Sgr::Incomplete,
        Some(b'[') => {}
        Some(_) => return Sgr::Other,
    }
    let params = &rest[1..];
    let end = params
        .iter()
        .position(|b| !matches!(b, b'0'..=b'9' | b';' | b':'));
    match end {
        Some(end) if params[end] == b'm' => Sgr::Complete(end + 3),
        // 끝나지 않는 숫자를 언제까지나 기다리지 않는다
        None if params.len() < 64 => Sgr::Incomplete,
        _ => Sgr::Other,
    }
}

/// 맨 앞의 `ESC [` 시퀀스. 색 지정도 포함한다.
pub fn leading_csi(data: &[u8]) -> Sgr {
    match data {
        [0x1b] => return Sgr::Incomplete,
        [0x1b, b'[', ..] => {}
        _ => return Sgr::Other,
    }
    match data[2..].iter().position(|b| !matches!(b, b' '..=b'?')) {
        Some(end) if matches!(data[2 + end], b'@'..=b'~') => Sgr::Complete(end + 3),
        None if data.len() < 64 => Sgr::Incomplete,
        _ => Sgr::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_text_and_everything_else() {
        assert_eq!(decode(b"A\0"), (Decoded::Char('A'), 1));
        assert_eq!(decode("한글".as_bytes()), (Decoded::Char('한'), 3));
        assert_eq!(decode(b"\0"), (Decoded::Byte(0), 1));
        assert_eq!(decode(b"\n"), (Decoded::Byte(b'\n'), 1));
        assert_eq!(decode(b"\x7f"), (Decoded::Byte(0x7f), 1));
        assert_eq!(decode(b"\xc0xV"), (Decoded::Byte(0xc0), 1));
        assert_eq!(decode(b"\xed\x95"), (Decoded::Incomplete, 2));
        assert_eq!(decode(b"\xed\x95A"), (Decoded::Byte(0xed), 1));
        // 폭 없는 공백은 보이지 않으므로 바이트로 드러낸다
        assert_eq!(decode("\u{200b}".as_bytes()), (Decoded::Byte(0xe2), 1));
        // 앞 네 바이트가 두 번째 글자 중간에서 잘려도 첫 글자는 온전하다
        assert_eq!(decode("é한".as_bytes()), (Decoded::Char('é'), 2));
    }

    #[test]
    fn leaked_bytes_are_not_mistaken_for_letters() {
        let piece = |data| next_piece(data, b' ', true);
        assert_eq!(piece("한글 a".as_bytes()), (Piece::Text("한글"), 6));
        assert_eq!(piece(b"leak: \xff"), (Piece::Text("leak: "), 6));
        assert_eq!(piece(b"\n"), (Piece::Binary(b"\n"), 1));
        // e9 88 ad는 그 자체로는 한 글자다
        let leak = b"\x80\xe9\x88\xadm\x7f";
        assert_eq!(piece(leak), (Piece::Binary(&leak[..4]), 4));
        let leak = b"\xe9\x88\xad\x12\x7f";
        assert_eq!(piece(leak), (Piece::Binary(&leak[..3]), 3));
        let after_control = next_piece(b"\xe9\x88\xad", 0x12, true);
        assert_eq!(after_control, (Piece::Binary(b"\xe9\x88\xad"), 3));
        // 색 지정이나 문자열 끝의 0과 붙은 글자는 글자다
        assert_eq!(piece("한\x1b[0m".as_bytes()), (Piece::Text("한"), 3));
        assert_eq!(piece("한\0".as_bytes()), (Piece::Text("한"), 3));
    }

    #[test]
    fn a_letter_cut_in_half_waits_for_the_rest() {
        let half = &"한글".as_bytes()[..4];
        assert_eq!(next_piece(half, b' ', false), (Piece::Text("한"), 3));
        assert_eq!(next_piece(&half[3..], b' ', false), (Piece::Incomplete, 1));
        assert_eq!(next_piece(half, b' ', true), (Piece::Binary(half), 4));
    }

    #[test]
    fn bytes_never_vanish_from_the_screen() {
        // 겹쳐 찍히는 기호, 폭 없는 공백, 줄 바꿈 없는 공백, 전각 공백, 한글 채움 문자
        for text in [
            "\u{7ad}", "\u{301}", "\u{200b}", "\u{a0}", "\u{3000}", "\u{3164}",
        ] {
            let c = text.chars().next().unwrap();
            assert!(!is_visible(c), "{}", c.escape_unicode());
            assert_eq!(decode(text.as_bytes()).0, Decoded::Byte(text.as_bytes()[0]));
        }
    }

    #[test]
    fn widths() {
        assert_eq!(text_width("abc"), 3);
        assert_eq!(text_width("한글"), 4);
        assert_eq!(text_width("│▀█é→"), 5);
        assert_eq!(text_width("🚩✅"), 4);
    }

    #[test]
    fn color_sequences() {
        assert!(matches!(leading_sgr(b"\x1b[1;31mred"), Sgr::Complete(7)));
        assert!(matches!(leading_sgr(b"\x1b[m"), Sgr::Complete(3)));
        assert!(matches!(leading_sgr(b"\x1b[1;3"), Sgr::Incomplete));
        assert!(matches!(leading_sgr(b"\x1b"), Sgr::Incomplete));
        assert!(matches!(leading_sgr(b"\x1b[2J"), Sgr::Other));
        assert!(matches!(leading_sgr(b"\x1bc"), Sgr::Other));
        assert!(matches!(leading_sgr(b"red"), Sgr::Other));
        assert!(matches!(leading_csi(b"\x1b[2Jx"), Sgr::Complete(4)));
        assert!(matches!(leading_csi(b"\x1b[?25"), Sgr::Incomplete));
        assert!(matches!(leading_csi(b"\x1b[\x01"), Sgr::Other));
        assert!(matches!(leading_csi(b"\x1b]0;"), Sgr::Other));
    }
}
