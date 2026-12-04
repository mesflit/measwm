//! The menu's calculator: `= 2^10 / 4`, `sqrt(2) * pi`, `17 % 5`.

pub fn eval(input: &str) -> Option<f64> {
    let tokens = tokenize(input)?;
    let mut p = Parser { t: &tokens, i: 0 };
    let v = p.expr()?;
    (p.i == tokens.len() && v.is_finite()).then_some(v)
}

/// A short, readable form of a result: no float noise, up to 12 significant digits.
pub fn format(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    // Round to 12 significant digits, then print the shortest exact form of that.
    let rounded: f64 = format!("{v:.11e}").parse().unwrap_or(v);
    format!("{rounded}")
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Op(char),
}

fn tokenize(s: &str) -> Option<Vec<Tok>> {
    let mut out = Vec::new();
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch.is_ascii_digit() || ch == '.' || ch == ',' {
            let start = i;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.' || c[i] == ',' || c[i] == '_') {
                i += 1;
            }
            // Accept a decimal comma, as many keyboards type it.
            let text: String = c[start..i].iter().filter(|&&x| x != '_').map(|&x| if x == ',' { '.' } else { x }).collect();
            out.push(Tok::Num(text.parse().ok()?));
        } else if ch.is_alphabetic() {
            let start = i;
            while i < c.len() && c[i].is_alphanumeric() {
                i += 1;
            }
            out.push(Tok::Ident(c[start..i].iter().collect::<String>().to_lowercase()));
        } else if "+-*/%^()×÷".contains(ch) {
            out.push(Tok::Op(match ch {
                '×' => '*',
                '÷' => '/',
                o => o,
            }));
            i += 1;
        } else {
            return None;
        }
    }
    Some(out)
}

struct Parser<'a> {
    t: &'a [Tok],
    i: usize,
}

impl Parser<'_> {
    fn peek_op(&self) -> Option<char> {
        match self.t.get(self.i) {
            Some(Tok::Op(c)) => Some(*c),
            _ => None,
        }
    }

    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        while let Some(op @ ('+' | '-')) = self.peek_op() {
            self.i += 1;
            let r = self.term()?;
            v = if op == '+' { v + r } else { v - r };
        }
        Some(v)
    }

    fn term(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        loop {
            match self.peek_op() {
                Some(op @ ('*' | '/' | '%')) => {
                    self.i += 1;
                    let r = self.unary()?;
                    v = match op {
                        '*' => v * r,
                        '/' => v / r,
                        _ => v % r,
                    };
                }
                // Implicit multiplication: 2pi, 3(4+1)
                _ if matches!(self.t.get(self.i), Some(Tok::Ident(_)) | Some(Tok::Op('('))) => {
                    let r = self.unary()?;
                    v *= r;
                }
                _ => return Some(v),
            }
        }
    }

    fn unary(&mut self) -> Option<f64> {
        match self.peek_op() {
            Some('-') => {
                self.i += 1;
                Some(-self.unary()?)
            }
            Some('+') => {
                self.i += 1;
                self.unary()
            }
            _ => self.power(),
        }
    }

    fn power(&mut self) -> Option<f64> {
        let base = self.atom()?;
        if self.peek_op() == Some('^') {
            self.i += 1;
            let exp = self.unary()?; // right-associative
            return Some(base.powf(exp));
        }
        Some(base)
    }

    fn atom(&mut self) -> Option<f64> {
        match self.t.get(self.i)?.clone() {
            Tok::Num(n) => {
                self.i += 1;
                Some(n)
            }
            Tok::Op('(') => {
                self.i += 1;
                let v = self.expr()?;
                if self.peek_op() != Some(')') {
                    return None;
                }
                self.i += 1;
                Some(v)
            }
            Tok::Ident(name) => {
                self.i += 1;
                match name.as_str() {
                    "pi" | "π" => return Some(std::f64::consts::PI),
                    "e" => return Some(std::f64::consts::E),
                    "tau" => return Some(std::f64::consts::TAU),
                    _ => {}
                }
                let f: fn(f64) -> f64 = match name.as_str() {
                    "sqrt" => f64::sqrt,
                    "abs" => f64::abs,
                    "sin" => f64::sin,
                    "cos" => f64::cos,
                    "tan" => f64::tan,
                    "asin" => f64::asin,
                    "acos" => f64::acos,
                    "atan" => f64::atan,
                    "ln" => f64::ln,
                    "log" => f64::log10,
                    "exp" => f64::exp,
                    "floor" => f64::floor,
                    "ceil" => f64::ceil,
                    "round" => f64::round,
                    _ => return None,
                };
                let arg = self.power()?;
                Some(f(arg))
            }
            Tok::Op(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic() {
        assert_eq!(eval("1 + 2 * 3"), Some(7.0));
        assert_eq!(eval("(1 + 2) * 3"), Some(9.0));
        assert_eq!(eval("2^3^2"), Some(512.0));
        assert_eq!(eval("-2^2"), Some(-4.0));
        assert_eq!(eval("17 % 5"), Some(2.0));
        assert_eq!(eval("2pi"), Some(2.0 * std::f64::consts::PI));
        assert_eq!(eval("sqrt(16) + abs(-1)"), Some(5.0));
        assert_eq!(eval("3,5 × 2"), Some(7.0));
        assert_eq!(eval("1_000 / 8"), Some(125.0));
    }

    #[test]
    fn rejects_nonsense() {
        assert_eq!(eval("1 +"), None);
        assert_eq!(eval("(1"), None);
        assert_eq!(eval("foo(2)"), None);
        assert_eq!(eval("1 / 0"), None);
        assert_eq!(eval("hello"), None);
    }

    #[test]
    fn formatting() {
        assert_eq!(format(0.1 + 0.2), "0.3");
        assert_eq!(format(42.0), "42");
        assert_eq!(format(1.0 / 3.0), "0.333333333333");
        assert_eq!(format(-2.5), "-2.5");
    }
}
