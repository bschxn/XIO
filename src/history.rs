//! 바이너리 출력 히스토리. 한 칸은 입력과 다음 입력 사이에 나온 출력 전체다.

use std::collections::VecDeque;

pub const DEFAULT_LIMIT: usize = 10;
pub const MAX_LIMIT: usize = 30;
/// 한 칸의 최대 크기. 출력을 끝없이 쏟는 바이너리가 메모리를 다 쓰지 않게 한다.
const MAX_ENTRY: usize = 8 << 20;

pub struct History {
    /// 앞쪽이 최근
    entries: VecDeque<Vec<u8>>,
    limit: usize,
    /// 최근 칸에 이어 붙이는 중인가. 입력을 보내면 닫힌다
    open: bool,
    overflowed: bool,
}

impl History {
    pub fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            limit: DEFAULT_LIMIT,
            open: false,
            overflowed: false,
        }
    }

    /// 입력을 보냈다. 다음 출력부터 새 칸에 담는다.
    pub fn close_entry(&mut self) {
        self.open = false;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// 출력이 오기 전에 부른다. 새 칸이 필요하면 만들고 `true`를 돌려준다.
    pub fn open_entry(&mut self) -> bool {
        if self.open {
            return false;
        }
        self.open = true;
        self.overflowed = false;
        self.entries.push_front(Vec::new());
        self.entries.truncate(self.limit);
        true
    }

    /// 최근 칸에 이어 붙인다. 이번에 처음으로 칸이 가득 찼으면 `true`.
    pub fn append(&mut self, data: &[u8]) -> bool {
        let Some(entry) = self.entries.front_mut() else {
            return false;
        };
        let room = MAX_ENTRY - entry.len();
        entry.extend_from_slice(&data[..data.len().min(room)]);
        let first = data.len() > room && !self.overflowed;
        self.overflowed |= first;
        first
    }

    /// `n`번째로 최근인 칸. 1이 가장 최근이다.
    pub fn get(&self, n: usize) -> Option<&[u8]> {
        self.entries.get(n.checked_sub(1)?).map(Vec::as_slice)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
        self.entries.truncate(limit);
    }
}

/// 줄 단위로 나눈다. 마지막 줄바꿈 뒤의 빈 자리는 줄로 세지 않는다.
pub fn lines(data: &[u8]) -> Vec<&[u8]> {
    let data = data.strip_suffix(b"\n").unwrap_or(data);
    data.split(|&b| b == b'\n').collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(history: &mut History, data: &[u8]) {
        history.open_entry();
        history.append(data);
    }

    #[test]
    fn an_entry_spans_everything_between_two_inputs() {
        let mut history = History::new();
        record(&mut history, b"a");
        record(&mut history, b"b\n");
        history.close_entry();
        record(&mut history, b"c");
        assert_eq!(history.get(1), Some(&b"c"[..]));
        assert_eq!(history.get(2), Some(&b"ab\n"[..]));
        assert_eq!(history.get(3), None);
        assert_eq!(history.get(0), None);
    }

    #[test]
    fn input_without_output_does_not_make_an_empty_entry() {
        let mut history = History::new();
        record(&mut history, b"a");
        history.close_entry();
        history.close_entry();
        assert_eq!(history.len(), 1);
        assert_eq!(history.get(1), Some(&b"a"[..]));
    }

    #[test]
    fn keeps_only_the_most_recent_entries() {
        let mut history = History::new();
        for i in 0..12u8 {
            record(&mut history, &[i]);
            history.close_entry();
        }
        assert_eq!(history.len(), DEFAULT_LIMIT);
        assert_eq!(history.get(1), Some(&[11][..]));
        history.set_limit(3);
        assert_eq!(history.len(), 3);
        assert_eq!(history.get(3), Some(&[9][..]));
    }

    #[test]
    fn a_full_entry_stops_growing_and_says_so_once() {
        let mut history = History::new();
        history.open_entry();
        assert!(!history.append(&vec![0; MAX_ENTRY - 1]));
        assert!(history.append(b"abc"));
        assert!(!history.append(b"def"));
        assert_eq!(history.get(1).unwrap().len(), MAX_ENTRY);
        history.close_entry();
        history.open_entry();
        assert!(!history.append(b"next"));
    }

    #[test]
    fn line_splitting() {
        assert_eq!(lines(b"a\nb\n"), [&b"a"[..], b"b"]);
        assert_eq!(lines(b"a\nb"), [&b"a"[..], b"b"]);
        assert_eq!(lines(b"a\n\n"), [&b"a"[..], b""]);
        assert_eq!(lines(b"\n"), [&b""[..]]);
    }
}
