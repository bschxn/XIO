//! 식 계산. `'A'*72 + pack 0x401136` 같은 글을 값으로 바꾼다.
//!
//! - `+`로 이어진 식에서는 이웃한 숫자끼리 먼저 계산하고, 문자열과 만나면 그 결과를 글자로 붙인다.
//! - 함수는 뒤에 오는 식을 인자로 가져가되, 자기가 받는 종류까지만 가져간다.
//!   그래서 `pack 1+2 + pack 3`은 `(pack 3) + (pack 3)`이다.

use crate::history::{self, History};
use crate::variables::{self, Variables};

/// 이보다 큰 결과는 오타로 보고 만들지 않는다.
const MAX_BYTES: usize = 16 << 20;
const MAX_DEPTH: usize = 200;

type Result<T> = std::result::Result<T, String>;

// ---------------------------------------------------------------------------
// 값
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `literal`은 계산을 거치지 않은 숫자가 적힌 모양. 글자로 바뀔 때 이 모양을 쓴다
    Int {
        value: i128,
        literal: Option<String>,
    },
    Float(f64),
    /// `first_line`은 히스토리에서 줄 단위로 가져온 값일 때 첫 줄의 번호
    Bytes {
        data: Vec<u8>,
        first_line: Option<usize>,
    },
}

impl Value {
    pub fn int(value: i128) -> Self {
        Self::Int {
            value,
            literal: None,
        }
    }

    fn bytes(data: impl Into<Vec<u8>>) -> Self {
        Self::Bytes {
            data: data.into(),
            first_line: None,
        }
    }

    fn is_bytes(&self) -> bool {
        matches!(self, Self::Bytes { .. })
    }

    /// 바이너리에 보낼 바이트. 숫자는 글자가 된다.
    pub fn into_bytes(self) -> Vec<u8> {
        match self {
            Self::Bytes { data, .. } => data,
            Self::Int {
                literal: Some(text),
                ..
            } => text.into_bytes(),
            Self::Int { value, .. } => value.to_string().into_bytes(),
            Self::Float(value) => value.to_string().into_bytes(),
        }
    }

    pub fn as_integer(&self) -> Option<i128> {
        match self {
            Self::Int { value, .. } => Some(*value),
            _ => None,
        }
    }
}

/// 접두사가 붙은 글자(10진수는 접두사가 없다). 음수는 부호가 접두사 앞에 온다.
pub fn with_radix(value: i128, radix: u32) -> String {
    let sign = if value < 0 { "-" } else { "" };
    let size = value.unsigned_abs();
    match radix {
        16 => format!("{sign}{size:#x}"),
        10 => format!("{sign}{size}"),
        8 => format!("{sign}{size:#o}"),
        _ => format!("{sign}{size:#b}"),
    }
}

// ---------------------------------------------------------------------------
// 함수
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Function {
    /// 바이트 수
    Pack(usize),
    Unpack(usize),
    /// 진법
    Radix(u32),
}

impl Function {
    fn find(name: &str) -> Option<Self> {
        Some(match name {
            "pack" => Self::Pack(8),
            "pack32" => Self::Pack(4),
            "pack16" => Self::Pack(2),
            "unpack" => Self::Unpack(8),
            "unpack32" => Self::Unpack(4),
            "unpack16" => Self::Unpack(2),
            "hex" => Self::Radix(16),
            "dec" => Self::Radix(10),
            "oct" => Self::Radix(8),
            "bin" => Self::Radix(2),
            _ => return None,
        })
    }

    fn takes_bytes(self) -> bool {
        matches!(self, Self::Unpack(_))
    }

    fn returns_bytes(self) -> bool {
        !self.takes_bytes()
    }

    fn call(self, name: &str, arg: &Value) -> Result<Value> {
        if let (Self::Unpack(size), Value::Bytes { data, .. }) = (self, arg) {
            if data.is_empty() {
                return Err(format!("{name} got no bytes"));
            }
            if data.len() > size {
                return Err(format!(
                    "{name} takes up to {size} bytes, got {}",
                    data.len()
                ));
            }
            let value = data.iter().rev().fold(0, |n, &b| n << 8 | i128::from(b));
            return Ok(Value::int(value));
        }
        let Some(value) = arg.as_integer() else {
            return Err(format!("{name} needs an integer"));
        };
        match self {
            Self::Pack(size) => {
                let bits = size * 8;
                if value < -(1 << (bits - 1)) || value >= 1 << bits {
                    let shown = with_radix(value, 16);
                    return Err(format!("{shown} does not fit in {name} ({size} bytes)"));
                }
                Ok(Value::bytes(&value.to_le_bytes()[..size]))
            }
            Self::Radix(radix) => Ok(Value::bytes(with_radix(value, radix))),
            Self::Unpack(_) => unreachable!("unpack only receives bytes"),
        }
    }
}

pub fn is_function(name: &str) -> bool {
    Function::find(name).is_some()
}

// ---------------------------------------------------------------------------
// 토큰
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Rem,
    Open,
    Close,
    OpenIndex,
    CloseIndex,
    Colon,
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Value(Value),
    Function(Function),
    Variable(String),
    History(usize),
    Op(Op),
}

struct Token<'a> {
    kind: Kind,
    /// 오류 메시지에 쓸 원래 글자
    text: &'a str,
}

pub fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `0x41`, `x41`처럼 진법 접두사가 붙은 정수면 (진법, 숫자 부분).
pub fn split_radix(word: &str) -> Option<(u32, &str)> {
    let rest = word.strip_prefix('0').unwrap_or(word);
    let radix = match rest.chars().next()? {
        'x' | 'X' => 16,
        'o' | 'O' => 8,
        'b' | 'B' => 2,
        _ => return None,
    };
    let digits = &rest[1..];
    let valid = !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix));
    valid.then_some((radix, digits))
}

fn tokenize(src: &str) -> Result<Vec<Token<'_>>> {
    let mut tokens = Vec::new();
    let mut rest = src.trim_start();
    while let Some(c) = rest.chars().next() {
        let (kind, len) = match c {
            '\'' | '"' => read_string(rest, c)?,
            '{' => read_braces(rest)?,
            '$' => {
                let name = read_name(&rest[1..])?;
                (Kind::Variable(name.into()), 1 + name.len())
            }
            '@' => {
                let word = leading_word(&rest[1..]);
                let n = word
                    .parse()
                    .map_err(|_| "@ needs a number, like @1".to_string())?;
                (Kind::History(n), 1 + word.len())
            }
            '!' => {
                return Err("! runs a shell command, but only at the start (output is @1)".into());
            }
            c if is_name_char(c) => read_word(rest)?,
            _ => read_op(rest)?,
        };
        tokens.push(Token {
            kind,
            text: &rest[..len],
        });
        rest = rest[len..].trim_start();
    }
    Ok(tokens)
}

/// `$` 바로 뒤의 변수 이름. 카운터의 이름은 `+n`처럼 방향까지다.
pub fn read_name(src: &str) -> Result<&str> {
    let sign = usize::from(src.starts_with(['+', '-']));
    let len = leading_word(&src[sign..]).len();
    match (sign, len) {
        (0, 0) => Err("$ needs a name, like $base".into()),
        (_, 0) => Err(format!("${0} needs a name, like ${0}n", &src[..sign])),
        _ => Ok(&src[..sign + len]),
    }
}

fn leading_word(src: &str) -> &str {
    let end = src.find(|c| !is_name_char(c)).unwrap_or(src.len());
    &src[..end]
}

fn read_string(src: &str, quote: char) -> Result<(Kind, usize)> {
    let (data, len) = read_quoted(src, quote)?;
    Ok((Kind::Value(Value::bytes(data)), len))
}

/// 여는 따옴표부터 읽어 (내용, 닫는 따옴표까지의 길이)를 돌려준다.
pub fn read_quoted(src: &str, quote: char) -> Result<(Vec<u8>, usize)> {
    let mut data = Vec::new();
    let mut chars = src.char_indices().skip(1);
    while let Some((at, c)) = chars.next() {
        if c == quote {
            return Ok((data, at + 1));
        }
        if c != '\\' {
            data.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            continue;
        }
        let Some((_, escape)) = chars.next() else {
            break;
        };
        data.push(match escape {
            'n' => b'\n',
            't' => b'\t',
            'r' => b'\r',
            '0' => 0,
            '\\' | '\'' | '"' => escape as u8,
            'x' => {
                let mut digit = || chars.next().and_then(|(_, c)| c.to_digit(16));
                match (digit(), digit()) {
                    (Some(high), Some(low)) => (high << 4 | low) as u8,
                    _ => return Err("\\x needs two hex digits, like \\x41".into()),
                }
            }
            other => {
                return Err(format!(
                    "unknown escape \\{other} (write \\\\ for a backslash)"
                ));
            }
        });
    }
    Err(format!("missing closing {quote}"))
}

fn read_braces(src: &str) -> Result<(Kind, usize)> {
    let end = src.find('}').ok_or("missing closing }")?;
    let mut data = Vec::new();
    for group in src[1..end].split(|c: char| c.is_whitespace() || c == ',') {
        let digits: Option<Vec<u32>> = group.chars().map(|c| c.to_digit(16)).collect();
        let Some(digits) = digits else {
            return Err(format!("{group} is not hex (inside {{ }})"));
        };
        if digits.len() % 2 != 0 {
            return Err(format!("{group} needs two hex digits per byte"));
        }
        data.extend(digits.chunks(2).map(|pair| (pair[0] << 4 | pair[1]) as u8));
    }
    Ok((Kind::Value(Value::bytes(data)), end + 1))
}

fn read_word(src: &str) -> Result<(Kind, usize)> {
    let word = leading_word(src);
    if let Some((radix, digits)) = split_radix(word) {
        let value = i128::from_str_radix(digits, radix).map_err(|_| too_large())?;
        let prefix = if word.starts_with('0') { "" } else { "0" };
        let literal = Some(format!("{prefix}{word}"));
        return Ok((Kind::Value(Value::Int { value, literal }), word.len()));
    }
    if !word.starts_with(|c: char| c.is_ascii_digit()) {
        let function = Function::find(word).ok_or_else(|| format!("unknown name {word}"))?;
        return Ok((Kind::Function(function), word.len()));
    }
    if !word.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{word} is not a number"));
    }
    // 소수점 뒤에 숫자가 있으면 실수
    if let Some(fraction) = src[word.len()..].strip_prefix('.') {
        let fraction = leading_word(fraction);
        let len = word.len() + 1 + fraction.len();
        if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("{} is not a number", &src[..len]));
        }
        let value = src[..len].parse().map_err(|_| too_large())?;
        return Ok((Kind::Value(Value::Float(value)), len));
    }
    let value = word.parse().map_err(|_| too_large())?;
    let literal = Some(word.into());
    Ok((Kind::Value(Value::Int { value, literal }), word.len()))
}

fn read_op(src: &str) -> Result<(Kind, usize)> {
    if src.starts_with("//") {
        return Ok((Kind::Op(Op::FloorDiv), 2));
    }
    let c = src.chars().next().unwrap_or_default();
    let op = match c {
        '+' => Op::Add,
        '-' => Op::Sub,
        '*' => Op::Mul,
        '/' => Op::Div,
        '%' => Op::Rem,
        '(' => Op::Open,
        ')' => Op::Close,
        '[' => Op::OpenIndex,
        ']' => Op::CloseIndex,
        ':' => Op::Colon,
        _ => return Err(format!("unexpected {c}")),
    };
    Ok((Kind::Op(op), 1))
}

fn too_large() -> String {
    "number too large".into()
}

// ---------------------------------------------------------------------------
// 계산
// ---------------------------------------------------------------------------

/// 식에서 쓸 수 있는 변수와 히스토리.
pub struct Scope<'a> {
    pub variables: &'a Variables,
    pub history: &'a History,
}

pub fn eval(src: &str, scope: &Scope) -> Result<Value> {
    let mut parser = Parser {
        tokens: tokenize(src)?,
        pos: 0,
        scope,
        held: Vec::new(),
        depth: 0,
    };
    let value = parser.chain(None)?;
    match parser.tokens.get(parser.pos) {
        None => Ok(value),
        Some(Token {
            kind: Kind::Op(Op::Div | Op::FloorDiv | Op::Rem),
            ..
        }) => Err("a string cannot be divided".into()),
        Some(token) => Err(format!("unexpected {}", token.text)),
    }
}

/// 식에 적힌 카운터. 여러 번 적혀 있어도 한 번만 나온다.
pub fn counters(src: &str) -> Vec<String> {
    let mut names = Vec::new();
    for token in tokenize(src).unwrap_or_default() {
        if let Kind::Variable(name) = token.kind
            && variables::is_counter(&name)
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    names
}

/// `[ ]` 안에 적힌 것.
enum Pick {
    At(Value),
    Span(Option<Value>, Option<Value>),
    /// `[시작:+개수]`
    Count(Option<Value>, Value),
}

struct Parser<'a> {
    tokens: Vec<Token<'a>>,
    pos: usize,
    scope: &'a Scope<'a>,
    /// 함수가 읽었지만 자기 인자가 아니어서 바깥 식에 돌려주는 항. 뒤에 있는 것이 먼저다
    held: Vec<(Op, Value)>,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Kind> {
        self.tokens.get(self.pos).map(|token| &token.kind)
    }

    fn eat(&mut self, op: Op) -> bool {
        let found = self.peek() == Some(&Kind::Op(op));
        self.pos += usize::from(found);
        found
    }

    /// `+`와 `-`로 이어진 식. `argument_of`가 있으면 그 함수의 인자만큼만 읽는다.
    fn chain(&mut self, argument_of: Option<Function>) -> Result<Value> {
        let mut joined: Option<Vec<u8>> = None;
        let mut current = self.term()?;
        if let Some(function) = argument_of
            && current.is_bytes() != function.takes_bytes()
        {
            return Ok(current);
        }
        loop {
            // 남의 항인 것이 뻔하면 읽지 않고 끝낸다. 읽고 돌려주면 긴 ROP 체인에서 재귀가 깊어진다
            if argument_of.is_some_and(|function| !function.takes_bytes())
                && self.held.is_empty()
                && self.next_starts_with_string()
            {
                break;
            }
            let Some((op, next)) = self.next_operand()? else {
                break;
            };
            let foreign = argument_of.is_some_and(|function| {
                next.is_bytes() != function.takes_bytes() || (next.is_bytes() && op == Op::Sub)
            });
            if foreign {
                self.held.push((op, next));
                break;
            }
            if !current.is_bytes() && !next.is_bytes() {
                current = arithmetic(op, &current, &next)?;
            } else if op == Op::Sub {
                return Err("- only works between numbers".into());
            } else {
                append(joined.get_or_insert_default(), current)?;
                current = next;
            }
        }
        match joined {
            None => Ok(current),
            Some(mut data) => {
                append(&mut data, current)?;
                Ok(Value::bytes(data))
            }
        }
    }

    /// 연산자 다음 항이 문자열로 시작하는가. 그런 항은 끝까지 문자열이다.
    fn next_starts_with_string(&self) -> bool {
        match self.tokens.get(self.pos + 1).map(|token| &token.kind) {
            Some(Kind::Value(value)) => value.is_bytes(),
            Some(Kind::Function(function)) => function.returns_bytes(),
            Some(Kind::Variable(name)) => {
                let value = self.scope.variables.get(name);
                value.is_ok_and(Value::is_bytes)
            }
            Some(Kind::History(_)) => true,
            _ => false,
        }
    }

    fn next_operand(&mut self) -> Result<Option<(Op, Value)>> {
        if let Some(held) = self.held.pop() {
            return Ok(Some(held));
        }
        let op = match self.peek() {
            Some(&Kind::Op(op @ (Op::Add | Op::Sub))) => op,
            _ => return Ok(None),
        };
        self.pos += 1;
        Ok(Some((op, self.term()?)))
    }

    /// `*`, `/`, `//`, `%`로 이어진 항.
    fn term(&mut self) -> Result<Value> {
        let mut left = self.unary()?;
        // held가 있으면 이미 다음 항까지 읽은 상태다
        while self.held.is_empty()
            && let Some(&Kind::Op(op @ (Op::Mul | Op::Div | Op::FloorDiv | Op::Rem))) = self.peek()
        {
            // 문자열은 나눌 수 없다. `unpack @1[1] // 2`처럼 함수가 끝나는 자리일 수 있으니 넘긴다
            if left.is_bytes() && op != Op::Mul {
                break;
            }
            self.pos += 1;
            let right = self.unary()?;
            left = match (left.is_bytes(), right.is_bytes()) {
                (false, false) => arithmetic(op, &left, &right)?,
                (true, false) if op == Op::Mul => repeat(left, &right)?,
                (false, true) if op == Op::Mul => repeat(right, &left)?,
                (true, true) => return Err("a string repeats a number of times".into()),
                _ => return Err("a string cannot be divided".into()),
            };
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Value> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("expression is nested too deeply".into());
        }
        let value = if self.eat(Op::Sub) {
            match self.unary()? {
                Value::Int { value, literal } => Value::Int {
                    value: value.checked_neg().ok_or_else(too_large)?,
                    literal: literal.map(|text| match text.strip_prefix('-') {
                        Some(positive) => positive.into(),
                        None => format!("-{text}"),
                    }),
                },
                Value::Float(value) => Value::Float(-value),
                Value::Bytes { .. } => return Err("- only works on numbers".into()),
            }
        } else {
            self.primary()?
        };
        self.depth -= 1;
        Ok(value)
    }

    fn primary(&mut self) -> Result<Value> {
        let Some(token) = self.tokens.get(self.pos) else {
            return Err(match self.pos.checked_sub(1) {
                Some(last) => format!("{} needs a value after it", self.tokens[last].text),
                None => "a value is needed".into(),
            });
        };
        let (kind, text) = (token.kind.clone(), token.text);
        self.pos += 1;
        let value = match kind {
            Kind::Value(value) => value,
            Kind::Variable(name) => self.scope.variables.get(&name)?.clone(),
            Kind::History(n) => return self.history(n),
            Kind::Function(function) => {
                let arg = self.chain(Some(function))?;
                match (arg.is_bytes(), function.takes_bytes()) {
                    (true, false) => return Err(format!("{text} takes a number, not a string")),
                    (false, true) => return Err(format!("{text} takes bytes, not a number")),
                    _ => function.call(text, &arg)?,
                }
            }
            Kind::Op(Op::Open) => {
                let value = self.chain(None)?;
                if !self.eat(Op::Close) {
                    return Err("missing closing )".into());
                }
                value
            }
            Kind::Op(_) => return Err(format!("unexpected {text}")),
        };
        if self.peek() == Some(&Kind::Op(Op::OpenIndex)) {
            return Err("[ ] only works on output history, like @1[3]".into());
        }
        Ok(value)
    }

    /// `@n` 뒤의 `[ ]`. 첫 번째는 줄을, 그 뒤로는 바이트를 고른다.
    fn history(&mut self, n: usize) -> Result<Value> {
        let history = self.scope.history;
        let Some(data) = history.get(n) else {
            return Err(match (n, history.len()) {
                (0, _) => "history starts at @1, the most recent output".into(),
                (_, 0) => "no output yet".into(),
                (_, len) => format!("@{n} is not there, history has {len}"),
            });
        };
        if !self.eat(Op::OpenIndex) {
            return Ok(Value::Bytes {
                data: data.into(),
                first_line: Some(1),
            });
        }
        let pick = self.pick()?;
        let mut value = pick_lines(data, pick)?;
        while self.eat(Op::OpenIndex) {
            let pick = self.pick()?;
            value = Value::bytes(pick_bytes(&value.into_bytes(), pick)?);
        }
        Ok(value)
    }

    /// 여는 `[`는 이미 읽었다.
    fn pick(&mut self) -> Result<Pick> {
        let start = self.bound()?;
        let pick = if !self.eat(Op::Colon) {
            Pick::At(start.ok_or("[ ] is empty")?)
        } else if self.eat(Op::Add) {
            Pick::Count(start, self.chain(None)?)
        } else {
            Pick::Span(start, self.bound()?)
        };
        if !self.eat(Op::CloseIndex) {
            return Err("missing closing ]".into());
        }
        Ok(pick)
    }

    fn bound(&mut self) -> Result<Option<Value>> {
        match self.peek() {
            Some(Kind::Op(Op::Colon | Op::CloseIndex)) => Ok(None),
            _ => self.chain(None).map(Some),
        }
    }
}

fn append(data: &mut Vec<u8>, value: Value) -> Result<()> {
    data.extend(value.into_bytes());
    if data.len() > MAX_BYTES {
        return Err(too_long());
    }
    Ok(())
}

fn repeat(string: Value, count: &Value) -> Result<Value> {
    let count = count
        .as_integer()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or("a string repeats 0 or more whole times")?;
    let data = string.into_bytes();
    if data.len().saturating_mul(count) > MAX_BYTES {
        return Err(too_long());
    }
    Ok(Value::bytes(data.repeat(count)))
}

fn too_long() -> String {
    format!("result is longer than {} MiB", MAX_BYTES >> 20)
}

fn arithmetic(op: Op, left: &Value, right: &Value) -> Result<Value> {
    if let (Some(a), Some(b)) = (left.as_integer(), right.as_integer()) {
        if b == 0 && matches!(op, Op::Div | Op::FloorDiv | Op::Rem) {
            return Err("division by zero".into());
        }
        // 나머지의 부호는 나누는 수를 따른다 (Python과 같음)
        let floor_rem = || {
            let rem = a.checked_rem(b)?;
            Some(if rem != 0 && (rem < 0) != (b < 0) {
                rem + b
            } else {
                rem
            })
        };
        let result = match op {
            Op::Add => a.checked_add(b),
            Op::Sub => a.checked_sub(b),
            Op::Mul => a.checked_mul(b),
            Op::Rem => floor_rem(),
            Op::FloorDiv => floor_rem().and_then(|rem| a.checked_sub(rem)?.checked_div(b)),
            // 나누어떨어지지 않으면 아래에서 실수로 계산한다
            _ if a.checked_rem(b).is_some_and(|rem| rem != 0) => {
                return float_arithmetic(op, a as f64, b as f64);
            }
            _ => a.checked_div(b),
        };
        return result.map(Value::int).ok_or_else(too_large);
    }
    float_arithmetic(op, to_float(left), to_float(right))
}

fn to_float(value: &Value) -> f64 {
    match value {
        Value::Int { value, .. } => *value as f64,
        Value::Float(value) => *value,
        Value::Bytes { .. } => unreachable!("strings never reach arithmetic"),
    }
}

fn float_arithmetic(op: Op, a: f64, b: f64) -> Result<Value> {
    if b == 0.0 && matches!(op, Op::Div | Op::FloorDiv | Op::Rem) {
        return Err("division by zero".into());
    }
    let result = match op {
        Op::Add => a + b,
        Op::Sub => a - b,
        Op::Mul => a * b,
        Op::FloorDiv => (a / b).floor(),
        Op::Rem => a - b * (a / b).floor(),
        _ => a / b,
    };
    if !result.is_finite() {
        return Err(too_large());
    }
    // 정수로 떨어지면 정수로 돌려놓는다. 53비트를 넘으면 실수가 정수를 정확히 담지 못한다
    if result.fract() == 0.0 && result.abs() < (1u64 << 53) as f64 {
        return Ok(Value::int(result as i128));
    }
    Ok(Value::Float(result))
}

// ---------------------------------------------------------------------------
// 히스토리에서 고르기
// ---------------------------------------------------------------------------

/// 줄은 1부터 세고 끝을 포함한다. 고른 마지막 줄의 줄바꿈은 빠진다.
fn pick_lines(data: &[u8], pick: Pick) -> Result<Value> {
    let lines = history::lines(data);
    let number = |value: Value| match value {
        Value::Int { value, .. } if value >= 1 => Ok(usize::try_from(value).unwrap_or(usize::MAX)),
        Value::Bytes { .. } => {
            Err("the first [ ] picks lines by number, search with @1[:]['...':]".to_string())
        }
        _ => Err("lines are counted from 1".to_string()),
    };
    let (first, last) = match pick {
        Pick::At(value) => {
            let n = number(value)?;
            (n, n)
        }
        Pick::Span(start, end) => (
            start.map_or(Ok(1), number)?,
            end.map_or(Ok(usize::MAX), number)?,
        ),
        Pick::Count(..) => {
            return Err("+ counts bytes, so pick the line first, like @1[3][8:+6]".into());
        }
    };
    if first > lines.len() {
        let plural = if lines.len() == 1 { "" } else { "s" };
        return Err(format!(
            "line {first} is not there, that output has {} line{plural}",
            lines.len()
        ));
    }
    if last < first {
        return Err(format!("line {last} comes before line {first}"));
    }
    Ok(Value::Bytes {
        data: lines[first - 1..last.min(lines.len())].join(&b'\n'),
        first_line: Some(first),
    })
}

/// 바이트는 0부터 세고 끝을 포함하지 않는다. 음수는 뒤에서부터 센다.
///
/// 문자열을 적으면 그 문자열을 찾는다. 시작은 처음 나온 곳의 바로 뒤, 끝은 시작 다음에 처음 나온
/// 곳의 바로 앞이다. 그래서 `['<':'>']`는 둘 사이에 있는 것만 고른다.
///
/// 끝에 `+n`을 적으면 시작부터 n바이트다. 끝을 넘는 만큼은 `[5:99]`처럼 잘린다.
fn pick_bytes(data: &[u8], pick: Pick) -> Result<Vec<u8>> {
    let offset = |value: i128| {
        if value < 0 {
            value + data.len() as i128
        } else {
            value
        }
    };
    let clamp = |value: i128| offset(value).clamp(0, data.len() as i128) as usize;
    let integer = "bytes are picked by whole numbers or strings";

    let (start, end, count) = match pick {
        Pick::At(Value::Bytes { data: needle, .. }) => {
            find(data, &needle, 0)?;
            return Ok(needle);
        }
        Pick::At(value) => {
            let n = value.as_integer().ok_or(integer)?;
            let byte = usize::try_from(offset(n)).ok().and_then(|i| data.get(i));
            return match byte {
                Some(&byte) => Ok(vec![byte]),
                None => Err(format!("byte {n} is not there, there are {}", data.len())),
            };
        }
        Pick::Span(start, end) => (start, end, None),
        Pick::Count(None, _) => return Err("+ needs a start to count from, like [8:+6]".into()),
        Pick::Count(start, count) => {
            let count = count
                .as_integer()
                .filter(|&n| n >= 0)
                .ok_or("+ takes 0 or more whole bytes, like [8:+6]")?;
            (start, None, Some(count))
        }
    };
    let start = match start {
        None => 0,
        Some(Value::Bytes { data: needle, .. }) => find(data, &needle, 0)? + needle.len(),
        Some(value) => clamp(value.as_integer().ok_or(integer)?),
    };
    let end = match (end, count) {
        (_, Some(count)) => {
            let left = data.len() - start;
            start + usize::try_from(count).map_or(left, |n| n.min(left))
        }
        (None, None) => data.len(),
        (Some(Value::Bytes { data: needle, .. }), None) => find(data, &needle, start)?,
        (Some(value), None) => clamp(value.as_integer().ok_or(integer)?),
    };
    Ok(data[start..end.max(start)].into())
}

fn find(data: &[u8], needle: &[u8], from: usize) -> Result<usize> {
    if needle.is_empty() {
        return Err("cannot search for an empty string".into());
    }
    let found = data[from..].windows(needle.len()).position(|w| w == needle);
    found.map(|at| from + at).ok_or_else(|| {
        let after = if from > 0 { " after the start" } else { "" };
        format!("'{}' not found{after}", needle.escape_ascii())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEAK: &[u8] = b"Welcome\nname?\nleak: \xc0\x78\x56\x34\x12\x7f\n> ";

    fn run(src: &str) -> Result<Value> {
        let mut history = History::new();
        history.open_entry();
        history.append(b"older <one> <two>");
        history.close_entry();
        history.open_entry();
        history.append(LEAK);
        let mut variables = Variables::default();
        variables.set("base", Value::int(0x7f12_3450_0000))?;
        variables.set("typed", run_with("0x10", &variables, &history)?)?;
        variables.set_counter("+n", 7, 1)?;
        variables.set_counter("-i", -1, 1)?;
        run_with(src, &variables, &history)
    }

    fn run_with(src: &str, variables: &Variables, history: &History) -> Result<Value> {
        eval(src, &Scope { variables, history })
    }

    fn bytes(src: &str) -> Vec<u8> {
        let value = run(src).unwrap_or_else(|e| panic!("{src}: {e}"));
        assert!(value.is_bytes(), "{src} should be a string, got {value:?}");
        value.into_bytes()
    }

    fn int(src: &str) -> i128 {
        let value = run(src).unwrap_or_else(|e| panic!("{src}: {e}"));
        value
            .as_integer()
            .unwrap_or_else(|| panic!("{src} should be an integer, got {value:?}"))
    }

    fn sent(src: &str) -> String {
        let value = run(src).unwrap_or_else(|e| panic!("{src}: {e}"));
        String::from_utf8(value.into_bytes()).unwrap()
    }

    fn error(src: &str) -> String {
        match run(src) {
            Ok(value) => panic!("{src} should fail, got {value:?}"),
            Err(message) => message,
        }
    }

    #[test]
    fn numbers_in_every_base() {
        assert_eq!(int("10"), 10);
        assert_eq!(int("0x41"), 0x41);
        assert_eq!(int("0o17"), 0o17);
        assert_eq!(int("0b101"), 0b101);
        assert_eq!(int("x41"), 0x41);
        assert_eq!(int("o17"), 0o17);
        assert_eq!(int("b101"), 0b101);
        assert_eq!(int("xdeadBEEF"), 0xdead_beef);
        assert_eq!(error("12ab"), "12ab is not a number");
        assert_eq!(error("0xzz"), "0xzz is not a number");
        assert_eq!(error("deadbeef"), "unknown name deadbeef");
    }

    #[test]
    fn number_arithmetic() {
        assert_eq!(int("1 + 2 * 3"), 7);
        assert_eq!(int("(1 + 2) * 3"), 9);
        assert_eq!(int("0x10 - 20"), -4);
        assert_eq!(int("7 // 2"), 3);
        assert_eq!(int("7 % 3"), 1);
        assert_eq!(int("-7 // 2"), -4);
        assert_eq!(int("-7 % 3"), 2);
        assert_eq!(int("7 // -2"), -4);
        assert_eq!(int("7 % -3"), -2);
        assert_eq!(int("8 / 2"), 4);
        assert_eq!(int("7 / 2 * 2"), 7);
        assert_eq!(run("7 / 2"), Ok(Value::Float(3.5)));
        assert_eq!(run("1.5 + 1"), Ok(Value::Float(2.5)));
        assert_eq!(error("1 / 0"), "division by zero");
        assert_eq!(error("1 // 0"), "division by zero");
        assert_eq!(error("1.5 % 0"), "division by zero");
        // 64비트보다 큰 값도 실수를 거치지 않으면 정확하다
        assert_eq!(int("0xffffffffffffffff + 1"), 1 << 64);
        assert_eq!(int("0xfffffffffffffffe / 2"), 0x7fff_ffff_ffff_ffff);
    }

    #[test]
    fn strings_and_hex_bytes() {
        assert_eq!(bytes("'AB'"), b"AB");
        assert_eq!(bytes(r#""it's""#), b"it's");
        assert_eq!(bytes(r"'\x41\n\0\\\''"), b"A\n\0\\'");
        assert_eq!(bytes("'한글'"), "한글".as_bytes());
        for src in [
            "{41 48 30 42}",
            "{41483042}",
            "{41,48,30,42}",
            "{41, 48, 3042}",
        ] {
            assert_eq!(bytes(src), b"AH0B", "{src}");
        }
        assert_eq!(bytes("{de ad be ef}"), b"\xde\xad\xbe\xef");
        assert_eq!(error("{414}"), "414 needs two hex digits per byte");
        assert_eq!(error("{4g}"), "4g is not hex (inside { })");
        assert_eq!(error("'abc"), "missing closing '");
        assert_eq!(
            error(r"'\q'"),
            r"unknown escape \q (write \\ for a backslash)"
        );
    }

    #[test]
    fn numbers_join_strings_as_written_or_as_decimal() {
        assert_eq!(bytes("'A'*4 + 0x401136"), b"AAAA0x401136");
        assert_eq!(bytes("'A'*4 + (0x401136+8)"), b"AAAA4198718");
        assert_eq!(bytes("'A'*4 + 0x401136 + 8"), b"AAAA4198718");
        assert_eq!(bytes("'A' + 1 + 2"), b"A3");
        assert_eq!(bytes("1 + 2 + 'A'"), b"3A");
        assert_eq!(bytes("'A'+1+'B'+2"), b"A1B2");
        assert_eq!(bytes("'A' + 10 - 3 + 'B'"), b"A7B");
        assert_eq!(bytes("'A' + x41"), b"A0x41");
        assert_eq!(bytes("'A' + hex (0x10+8)"), b"A0x18");
        assert_eq!(bytes("'A' + $typed"), b"A0x10");
        assert_eq!(bytes("2 * 'AB' + 'C'"), b"ABABC");
    }

    #[test]
    fn a_number_is_sent_as_text() {
        assert_eq!(sent("1"), "1");
        assert_eq!(sent("007"), "007");
        assert_eq!(sent("0x10"), "0x10");
        assert_eq!(sent("0x10 + 8"), "24");
        assert_eq!(sent("-1"), "-1");
        assert_eq!(sent("--1"), "1");
        assert_eq!(sent("7/2"), "3.5");
    }

    #[test]
    fn pack_takes_the_numbers_that_follow() {
        assert_eq!(bytes("pack 0x401136"), 0x40_1136u64.to_le_bytes());
        assert_eq!(bytes("pack 0x401136+8"), 0x40_113eu64.to_le_bytes());
        assert_eq!(bytes("pack32 0xdeadbeef"), 0xdead_beefu32.to_le_bytes());
        assert_eq!(bytes("pack16 0x1234"), 0x1234u16.to_le_bytes());
        assert_eq!(bytes("pack -1"), [0xff; 8]);
        assert_eq!(bytes("pack 0x10 * 3"), 0x30u64.to_le_bytes());
        assert_eq!(bytes("(pack16 0x10) * 3"), b"\x10\0\x10\0\x10\0");
        assert_eq!(bytes("pack16 1 + 'A' + pack16 2 + 3"), b"\x01\0A\x05\0");
        assert_eq!(
            error("pack32 0x100000000"),
            "0x100000000 does not fit in pack32 (4 bytes)"
        );
        assert_eq!(
            error("pack16 -32769"),
            "-0x8001 does not fit in pack16 (2 bytes)"
        );
        assert_eq!(error("pack 7/2"), "pack needs an integer");
        assert_eq!(error("pack 'A'"), "pack takes a number, not a string");
        assert_eq!(error("pack"), "pack needs a value after it");
    }

    #[test]
    fn rop_chains_need_no_parentheses() {
        let chain = bytes("'A'*4 + pack 0x401016 + pack $base+0x10 + pack 0");
        let mut expected = b"AAAA".to_vec();
        expected.extend(0x40_1016u64.to_le_bytes());
        expected.extend(0x7f12_3450_0010u64.to_le_bytes());
        expected.extend(0u64.to_le_bytes());
        assert_eq!(chain, expected);
    }

    #[test]
    fn chains_can_be_long() {
        for part in ["pack 1+2", "'A'", "@1[1]", "hex 7", "1"] {
            let chain = vec![part; 5000].join(" + ");
            assert!(run(&chain).is_ok(), "{part}");
        }
        let chain = vec!["pack 1+2"; 5000].join(" + ");
        assert_eq!(run(&chain).map(|v| v.into_bytes().len()), Ok(40_000));
    }

    #[test]
    fn unpack_takes_the_bytes_that_follow() {
        assert_eq!(int("unpack {36 11 40}"), 0x40_1136);
        assert_eq!(int("unpack16 {34} + {12}"), 0x1234);
        assert_eq!(int("unpack @1[3][6:]"), 0x7f12_3456_78c0);
        assert_eq!(int("unpack @1[3][6:] - 0x8c0"), 0x7f12_3456_7000);
        assert_eq!(int("unpack @1[3][6:] // 0x1000"), 0x7_f123_4567);
        assert_eq!(bytes("hex unpack @1[3][6:] - 0x8c0"), b"0x7f1234567000");
        assert_eq!(
            bytes("pack unpack @1[3][6:] - 0x8c0"),
            0x7f12_3456_7000u64.to_le_bytes()
        );
        assert_eq!(error("unpack @1[3]"), "unpack takes up to 8 bytes, got 12");
        assert_eq!(error("unpack ''"), "unpack got no bytes");
        assert_eq!(error("unpack 10"), "unpack takes bytes, not a number");
    }

    #[test]
    fn radix_functions() {
        assert_eq!(bytes("hex 255"), b"0xff");
        assert_eq!(bytes("dec 0xff"), b"255");
        assert_eq!(bytes("dec 0x10 + 8"), b"24");
        assert_eq!(bytes("dec -0x10"), b"-16");
        assert_eq!(bytes("'A' + dec 0x10 + 'B'"), b"A16B");
        assert_eq!(bytes("dec unpack {10 27}"), b"10000");
        assert_eq!(bytes("oct 8"), b"0o10");
        assert_eq!(bytes("bin 5"), b"0b101");
        assert_eq!(bytes("hex -16"), b"-0x10");
        assert_eq!(bytes("hex 1 + pack16 2 + 'B'"), b"0x1\x02\0B");
    }

    #[test]
    fn counters_are_numbers() {
        assert_eq!(bytes("'A'*$+n"), b"AAAAAAA");
        assert_eq!(bytes("'%' + $+n + '$p'"), b"%7$p");
        assert_eq!(bytes("'chunk' + $+n"), b"chunk7");
        assert_eq!(sent("$-i"), "-1");
        assert_eq!(int("$+n-$-i"), 8);
        assert_eq!(int("$+n+$+n"), 14);
        assert_eq!(int("-$-i"), 1);
        assert_eq!(bytes("pack16 $+n + $-i"), b"\x06\0");
        assert_eq!(bytes("@1[1][$+n-7:+$+n-5]"), b"We");
        assert_eq!(error("$+"), "$+ needs a name, like $+n");
        assert_eq!(error("$- i"), "$- needs a name, like $-n");
        assert_eq!(error("$n"), "$n is not set, but $+n is");
        assert_eq!(error("$+base"), "$+base is not set, but $base is");
    }

    #[test]
    fn finds_the_counters_of_a_value() {
        assert_eq!(counters("$-i + 'x'*$+n + pack $+n + $base"), ["-i", "+n"]);
        assert!(counters("'$+n' + 1").is_empty());
        assert!(counters("$+n + 'open").is_empty());
    }

    #[test]
    fn history_lines_count_from_one_and_include_the_end() {
        assert_eq!(bytes("@1"), LEAK);
        assert_eq!(bytes("@1[1]"), b"Welcome");
        assert_eq!(bytes("@1[1:2]"), b"Welcome\nname?");
        assert_eq!(bytes("@1[4:]"), b"> ");
        assert_eq!(bytes("@1[:2]"), b"Welcome\nname?");
        assert_eq!(bytes("@1[2:99]"), &LEAK[8..]);
        assert_eq!(bytes("@2"), b"older <one> <two>");
        assert_eq!(
            error("@1[5]"),
            "line 5 is not there, that output has 4 lines"
        );
        assert_eq!(error("@1[0]"), "lines are counted from 1");
        assert_eq!(error("@1[3:2]"), "line 2 comes before line 3");
        assert_eq!(error("@1[]"), "[ ] is empty");
        assert_eq!(error("@0"), "history starts at @1, the most recent output");
        assert_eq!(error("@3"), "@3 is not there, history has 2");
    }

    #[test]
    fn history_bytes_count_from_zero_and_exclude_the_end() {
        assert_eq!(bytes("@1[1][0]"), b"W");
        assert_eq!(bytes("@1[1][0:3]"), b"Wel");
        assert_eq!(bytes("@1[1][3:]"), b"come");
        assert_eq!(bytes("@1[1][-2:]"), b"me");
        assert_eq!(bytes("@1[1][:-2]"), b"Welco");
        assert_eq!(bytes("@1[1][3:1]"), b"");
        assert_eq!(bytes("@1[1][5:99]"), b"me");
        assert_eq!(bytes("@1[1][3:][1:]"), b"ome");
        assert_eq!(bytes("@1[1][1+1:$typed]"), b"lcome");
        assert_eq!(error("@1[1][7]"), "byte 7 is not there, there are 7");
    }

    #[test]
    fn history_bytes_by_string() {
        assert_eq!(bytes("@1[3]['leak: ':]"), &LEAK[20..26]);
        assert_eq!(int("unpack @1[3]['leak: ':]"), 0x7f12_3456_78c0);
        // 여러 번 나오면 시작은 처음 나온 것, 끝은 시작 다음에 처음 나온 것
        assert_eq!(bytes("@2[1]['<':'>']"), b"one");
        assert_eq!(bytes("@2[1]['> ':'>']"), b"<two");
        assert_eq!(bytes("@2[1]['e':'e']"), b"r <on");
        assert_eq!(bytes("@2[1][:' ']"), b"older");
        assert_eq!(bytes("@2[1][8:'>']"), b"ne");
        assert_eq!(bytes("@2[1]['<':9]"), b"on");
        assert_eq!(bytes("@2[1]['one']"), b"one");
        assert_eq!(bytes("@1[:]['leak: ':{0a}]"), &LEAK[20..26]);
        assert_eq!(error("@2[1]['zzz':]"), "'zzz' not found");
        assert_eq!(error("@2[1]['two':'<']"), "'<' not found after the start");
        assert_eq!(error("@2[1]['':]"), "cannot search for an empty string");
        assert_eq!(
            error("@1['leak: ':]"),
            "the first [ ] picks lines by number, search with @1[:]['...':]"
        );
    }

    #[test]
    fn history_bytes_by_count() {
        assert_eq!(bytes("@1[1][3:+2]"), b"co");
        assert_eq!(bytes("@1[1][ 3 : + 2 ]"), b"co");
        assert_eq!(bytes("@1[1][0:+1+2]"), b"Wel");
        assert_eq!(bytes("@1[1][1+1:+$typed]"), b"lcome");
        assert_eq!(bytes("@1[1][3:+0]"), b"");
        assert_eq!(bytes("@1[1][-4:+2]"), b"co");
        // 끝을 넘으면 있는 데까지
        assert_eq!(bytes("@1[1][5:+99]"), b"me");
        assert_eq!(bytes("@1[1][99:+2]"), b"");
        assert_eq!(bytes(&format!("@1[1][5:+{}]", i128::MAX)), b"me");
        // 문자열로 시작하면 찾은 글자 바로 뒤부터 센다
        assert_eq!(bytes("@2[1]['<':+3]"), b"one");
        assert_eq!(bytes("@2[1]['<':+3][1:+1]"), b"n");
        assert_eq!(int("unpack @1[3]['leak: ':+6]"), 0x7f12_3456_78c0);
        assert_eq!(int("unpack @1[3][6:+2] + 1"), 0x78c1);

        assert_eq!(
            error("@1[1][:+2]"),
            "+ needs a start to count from, like [8:+6]"
        );
        for src in ["@1[1][3:+-1]", "@1[1][3:+'a']", "@1[1][3:+1/2]"] {
            assert_eq!(
                error(src),
                "+ takes 0 or more whole bytes, like [8:+6]",
                "{src}"
            );
        }
        for src in ["@1[2:+1]", "@1[:+1]"] {
            assert_eq!(
                error(src),
                "+ counts bytes, so pick the line first, like @1[3][8:+6]",
                "{src}"
            );
        }
        assert_eq!(error("@1[1][3:+]"), "unexpected ]");
        assert_eq!(error("@1[1][+3]"), "unexpected +");
        assert_eq!(error("@2[1]['zzz':+1]"), "'zzz' not found");
    }

    #[test]
    fn remembers_which_lines_a_value_came_from() {
        let first_line = |src| match run(src).unwrap() {
            Value::Bytes { first_line, .. } => first_line,
            other => panic!("{other:?}"),
        };
        assert_eq!(first_line("@1"), Some(1));
        assert_eq!(first_line("@1[2:3]"), Some(2));
        assert_eq!(first_line("@1[3][6:]"), None);
        assert_eq!(first_line("@1 + 'A'"), None);
    }

    #[test]
    fn mistakes_are_explained() {
        assert_eq!(error(""), "a value is needed");
        assert_eq!(error("1 +"), "+ needs a value after it");
        assert_eq!(error("(1"), "missing closing )");
        assert_eq!(error("1)"), "unexpected )");
        assert_eq!(error("1 2"), "unexpected 2");
        assert_eq!(error("'A' - 1"), "- only works between numbers");
        assert_eq!(error("-'A'"), "- only works on numbers");
        assert_eq!(error("'A' / 2"), "a string cannot be divided");
        assert_eq!(error("4 / 'A'"), "a string cannot be divided");
        assert_eq!(error("'A' * 'B'"), "a string repeats a number of times");
        assert_eq!(error("'A' * -1"), "a string repeats 0 or more whole times");
        assert_eq!(error("$nope"), "$nope is not set");
        assert_eq!(
            error("'abc'[1]"),
            "[ ] only works on output history, like @1[3]"
        );
        assert_eq!(error("'A' * 99999999999"), "result is longer than 16 MiB");
        assert_eq!(error("#"), "unexpected #");
    }

    #[test]
    fn deep_nesting_is_refused_instead_of_crashing() {
        let deep = "(".repeat(100_000);
        assert_eq!(error(&deep), "expression is nested too deeply");
        assert_eq!(
            error(&"-".repeat(100_000)),
            "expression is nested too deeply"
        );
        assert_eq!(
            error(&"hex ".repeat(100_000)),
            "expression is nested too deeply"
        );
    }
}
