//! A small parser for the subset of KDL that measwm's configuration uses.
//!
//! Supported: nodes with arguments and `key=value` properties, child blocks in
//! braces, quoted and raw strings, integers, floats, `#true`/`#false` (and the
//! bare `true`/`false` of KDL 1), `//` and `/* */` comments, and `/-` to comment
//! out a node, argument or block. Nodes end at a newline, `;` or `}`.
//!
//! A full KDL library would pull in a diagnostics stack measwm does not need.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    String(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Null,
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Value::Int(i) => Some(i as f64),
            Value::Float(f) => Some(f),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Value::Int(i) => Some(i),
            Value::Float(f) if f.fract() == 0.0 => Some(f as i64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Value::Bool(b) => Some(b),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Node {
    pub name: String,
    pub args: Vec<Value>,
    pub props: Vec<(String, Value)>,
    pub children: Vec<Node>,
    pub line: usize,
}

impl Node {
    pub fn arg(&self, i: usize) -> Option<&Value> {
        self.args.get(i)
    }

    pub fn prop(&self, key: &str) -> Option<&Value> {
        self.props.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
    }

}

#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for Error {}

pub fn parse(text: &str) -> Result<Vec<Node>, Error> {
    let mut p = Parser {
        chars: text.chars().collect(),
        pos: 0,
        line: 1,
    };
    let nodes = p.nodes(false)?;
    Ok(nodes)
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    line: usize,
}

impl Parser {
    fn err<T>(&self, message: impl Into<String>) -> Result<T, Error> {
        Err(Error {
            line: self.line,
            message: message.into(),
        })
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }

    /// Skips spaces, tabs, comments and escaped newlines; stops at a newline.
    fn skip_inline_space(&mut self) -> Result<(), Error> {
        loop {
            match (self.peek(), self.peek_at(1)) {
                (Some(' ' | '\t' | '\r' | '\u{feff}'), _) => {
                    self.bump();
                }
                (Some('\\'), _) => {
                    // Line continuation: a backslash, optional comment, then a newline.
                    self.bump();
                    while matches!(self.peek(), Some(' ' | '\t' | '\r')) {
                        self.bump();
                    }
                    if self.peek() == Some('/') && self.peek_at(1) == Some('/') {
                        self.skip_line_comment();
                    }
                    if self.peek() == Some('\n') {
                        self.bump();
                    }
                }
                (Some('/'), Some('*')) => self.skip_block_comment()?,
                (Some('/'), Some('/')) => {
                    self.skip_line_comment();
                    return Ok(());
                }
                _ => return Ok(()),
            }
        }
    }

    fn skip_line_comment(&mut self) {
        while let Some(c) = self.peek() {
            if c == '\n' {
                break;
            }
            self.bump();
        }
    }

    fn skip_block_comment(&mut self) -> Result<(), Error> {
        self.bump();
        self.bump();
        let mut depth = 1;
        while depth > 0 {
            match (self.bump(), self.peek()) {
                (Some('/'), Some('*')) => {
                    self.bump();
                    depth += 1;
                }
                (Some('*'), Some('/')) => {
                    self.bump();
                    depth -= 1;
                }
                (Some(_), _) => {}
                (None, _) => return self.err("unterminated comment"),
            }
        }
        Ok(())
    }

    fn skip_all_space(&mut self) -> Result<(), Error> {
        loop {
            self.skip_inline_space()?;
            match self.peek() {
                Some('\n' | ';') => {
                    self.bump();
                }
                _ => return Ok(()),
            }
        }
    }

    fn nodes(&mut self, in_block: bool) -> Result<Vec<Node>, Error> {
        let mut nodes = Vec::new();
        loop {
            self.skip_all_space()?;
            match self.peek() {
                None if in_block => return self.err("missing `}`"),
                None => return Ok(nodes),
                Some('}') if in_block => {
                    self.bump();
                    return Ok(nodes);
                }
                Some('}') => return self.err("unexpected `}`"),
                _ => {}
            }
            let discard = self.slashdash()?;
            let node = self.node()?;
            if !discard {
                nodes.push(node);
            }
        }
    }

    fn slashdash(&mut self) -> Result<bool, Error> {
        if self.peek() == Some('/') && self.peek_at(1) == Some('-') {
            self.bump();
            self.bump();
            self.skip_all_space()?;
            return Ok(true);
        }
        Ok(false)
    }

    fn node(&mut self) -> Result<Node, Error> {
        let line = self.line;
        // A type annotation like (u8) is allowed and ignored.
        self.skip_type_annotation()?;
        let name = match self.peek() {
            Some('"') => self.quoted_string()?,
            Some('#') if self.peek_at(1) == Some('"') => self.raw_string()?,
            _ => {
                let word = self.bare_word();
                if word.is_empty() {
                    return self.err(format!("expected a node name, found {:?}", self.peek().unwrap_or(' ')));
                }
                word
            }
        };
        let mut node = Node {
            name,
            line,
            ..Default::default()
        };
        loop {
            self.skip_inline_space()?;
            match self.peek() {
                None | Some('\n' | ';') => {
                    self.bump();
                    return Ok(node);
                }
                Some('}') => return Ok(node),
                Some('{') => {
                    self.bump();
                    node.children = self.nodes(true)?;
                    return Ok(node);
                }
                _ => {}
            }
            let discard = self.slashdash()?;
            if self.peek() == Some('{') {
                self.bump();
                let children = self.nodes(true)?;
                if !discard {
                    node.children = children;
                    return Ok(node);
                }
                continue;
            }
            self.skip_type_annotation()?;
            let entry = self.entry()?;
            if discard {
                continue;
            }
            match entry {
                Entry::Arg(v) => node.args.push(v),
                Entry::Prop(k, v) => node.props.push((k, v)),
            }
        }
    }

    fn skip_type_annotation(&mut self) -> Result<(), Error> {
        if self.peek() == Some('(') {
            while let Some(c) = self.bump() {
                if c == ')' {
                    return Ok(());
                }
            }
            return self.err("unterminated type annotation");
        }
        Ok(())
    }

    fn entry(&mut self) -> Result<Entry, Error> {
        match self.peek() {
            Some('"') => {
                let s = self.quoted_string()?;
                if self.peek() == Some('=') {
                    self.bump();
                    self.skip_type_annotation()?;
                    return Ok(Entry::Prop(s, self.value()?));
                }
                Ok(Entry::Arg(Value::String(s)))
            }
            Some(c) if c.is_ascii_digit() || ((c == '-' || c == '+') && self.peek_at(1).is_some_and(|d| d.is_ascii_digit())) => {
                Ok(Entry::Arg(self.number()?))
            }
            Some('#') => Ok(Entry::Arg(self.value()?)),
            _ => {
                let word = self.bare_word();
                if word.is_empty() {
                    return self.err(format!("unexpected {:?}", self.peek().unwrap_or(' ')));
                }
                if self.peek() == Some('=') {
                    self.bump();
                    self.skip_type_annotation()?;
                    return Ok(Entry::Prop(word, self.value()?));
                }
                Ok(Entry::Arg(keyword_or_string(word)))
            }
        }
    }

    fn value(&mut self) -> Result<Value, Error> {
        match self.peek() {
            Some('"') => Ok(Value::String(self.quoted_string()?)),
            Some('#') if self.peek_at(1) == Some('"') => Ok(Value::String(self.raw_string()?)),
            Some('#') => {
                self.bump();
                let word = self.bare_word();
                match word.as_str() {
                    "true" => Ok(Value::Bool(true)),
                    "false" => Ok(Value::Bool(false)),
                    "null" => Ok(Value::Null),
                    "inf" => Ok(Value::Float(f64::INFINITY)),
                    "-inf" => Ok(Value::Float(f64::NEG_INFINITY)),
                    "nan" => Ok(Value::Float(f64::NAN)),
                    _ => self.err(format!("unknown keyword #{word}")),
                }
            }
            Some(c) if c.is_ascii_digit() || c == '-' || c == '+' => self.number(),
            _ => {
                let word = self.bare_word();
                if word.is_empty() {
                    return self.err("expected a value");
                }
                Ok(keyword_or_string(word))
            }
        }
    }

    fn number(&mut self) -> Result<Value, Error> {
        let word = self.bare_word();
        let clean: String = word.chars().filter(|&c| c != '_').collect();
        let (sign, digits) = match clean.strip_prefix('-') {
            Some(rest) => (-1i64, rest),
            None => (1, clean.strip_prefix('+').unwrap_or(&clean)),
        };
        let radix = [("0x", 16), ("0o", 8), ("0b", 2)]
            .into_iter()
            .find_map(|(p, r)| digits.strip_prefix(p).map(|d| (d, r)));
        if let Some((d, r)) = radix {
            return i64::from_str_radix(d, r)
                .map(|v| Value::Int(sign * v))
                .or_else(|_| self.err(format!("bad number {word}")));
        }
        if let Ok(i) = clean.parse::<i64>() {
            return Ok(Value::Int(i));
        }
        clean
            .parse::<f64>()
            .map(Value::Float)
            .or_else(|_| self.err(format!("bad number {word}")))
    }

    fn bare_word(&mut self) -> String {
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c.is_whitespace() || "(){}[]/\\\"#;=".contains(c) {
                break;
            }
            s.push(c);
            self.bump();
        }
        s
    }

    fn quoted_string(&mut self) -> Result<String, Error> {
        self.bump();
        let mut s = String::new();
        loop {
            match self.bump() {
                None => return self.err("unterminated string"),
                Some('"') => return Ok(s),
                Some('\\') => match self.bump() {
                    Some('n') => s.push('\n'),
                    Some('t') => s.push('\t'),
                    Some('r') => s.push('\r'),
                    Some('"') => s.push('"'),
                    Some('\\') => s.push('\\'),
                    Some('/') => s.push('/'),
                    Some('s') => s.push(' '),
                    Some('u') => {
                        if self.bump() != Some('{') {
                            return self.err("expected `{` after \\u");
                        }
                        let mut hex = String::new();
                        loop {
                            match self.bump() {
                                Some('}') => break,
                                Some(c) => hex.push(c),
                                None => return self.err("unterminated \\u escape"),
                            }
                        }
                        let ch = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32);
                        match ch {
                            Some(c) => s.push(c),
                            None => return self.err(format!("bad escape \\u{{{hex}}}")),
                        }
                    }
                    Some(c) if c.is_whitespace() => {
                        while self.peek().is_some_and(char::is_whitespace) {
                            self.bump();
                        }
                    }
                    Some(c) => return self.err(format!("unknown escape \\{c}")),
                    None => return self.err("unterminated string"),
                },
                Some(c) => s.push(c),
            }
        }
    }

    fn raw_string(&mut self) -> Result<String, Error> {
        let mut hashes = 0;
        while self.peek() == Some('#') {
            self.bump();
            hashes += 1;
        }
        if self.bump() != Some('"') {
            return self.err("expected `\"` in raw string");
        }
        let mut s = String::new();
        loop {
            match self.bump() {
                None => return self.err("unterminated raw string"),
                Some('"') => {
                    let mut n = 0;
                    while n < hashes && self.peek() == Some('#') {
                        self.bump();
                        n += 1;
                    }
                    if n == hashes {
                        return Ok(s);
                    }
                    s.push('"');
                    s.extend(std::iter::repeat_n('#', n));
                }
                Some(c) => s.push(c),
            }
        }
    }
}

enum Entry {
    Arg(Value),
    Prop(String, Value),
}

fn keyword_or_string(word: String) -> Value {
    match word.as_str() {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "null" => Value::Null,
        _ => Value::String(word),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_args_props_children() {
        let doc = parse(
            r##"
            // a comment
            theme "horizon"
            gaps 12; border width=2 color="#3b2cff"
            bar {
                clock format="%H:%M" seconds=#false
                /- hidden "x"
            }
            spawn-at-startup "foot" "-e" "htop"
            "##,
        )
        .unwrap();
        assert_eq!(doc.len(), 5);
        assert_eq!(doc[0].arg(0).and_then(Value::as_str), Some("horizon"));
        assert_eq!(doc[1].arg(0).and_then(Value::as_i64), Some(12));
        assert_eq!(doc[2].prop("width").and_then(Value::as_i64), Some(2));
        assert_eq!(doc[2].prop("color").and_then(Value::as_str), Some("#3b2cff"));
        let bar = &doc[3];
        assert_eq!(bar.children.len(), 1);
        assert_eq!(bar.children[0].prop("seconds"), Some(&Value::Bool(false)));
        assert_eq!(doc[4].args.len(), 3);
    }

    #[test]
    fn strings_and_numbers() {
        let doc = parse(r##"n "a\tb\u{1F31F}" #"raw "quoted""# -3 1.5 0x1f 1_000 true"##).unwrap();
        let a = &doc[0].args;
        assert_eq!(a[0], Value::String("a\tb🌟".into()));
        assert_eq!(a[1], Value::String("raw \"quoted\"".into()));
        assert_eq!(a[2], Value::Int(-3));
        assert_eq!(a[3], Value::Float(1.5));
        assert_eq!(a[4], Value::Int(31));
        assert_eq!(a[5], Value::Int(1000));
        assert_eq!(a[6], Value::Bool(true));
    }

    #[test]
    fn slashdash_and_block_comments() {
        let doc = parse("/-skip { a; b }\nkeep /* note */ 1 /-2 3\n/* multi\nline */ last").unwrap();
        assert_eq!(doc.len(), 2);
        assert_eq!(doc[0].args, vec![Value::Int(1), Value::Int(3)]);
        assert_eq!(doc[1].name, "last");
        assert_eq!(doc[1].line, 4);
    }

    #[test]
    fn keys_with_plus_are_names() {
        let doc = parse("binds {\n Super+Return { spawn \"foot\"; }\n \"Super+Shift+Q\" { quit; }\n}").unwrap();
        let binds = &doc[0].children;
        assert_eq!(binds[0].name, "Super+Return");
        assert_eq!(binds[0].children[0].name, "spawn");
        assert_eq!(binds[1].name, "Super+Shift+Q");
    }

    #[test]
    fn errors_have_lines() {
        let err = parse("a {\n b \"open\n").unwrap_err();
        assert_eq!(err.line, 3);
        assert!(parse("}").is_err());
        assert!(parse("a {").is_err());
    }
}
