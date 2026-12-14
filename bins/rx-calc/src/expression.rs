#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    Syntax,
    DivisionByZero,
    Domain,
    Range,
}

pub fn evaluate(expression: &str) -> Result<f64, Error> {
    let mut parser = Parser(expression);
    let value = parser.sum()?;
    if !parser.0.trim().is_empty() {
        return Err(Error::Syntax);
    }
    finite(value)
}

fn finite(value: f64) -> Result<f64, Error> {
    if value.is_nan() {
        Err(Error::Domain)
    } else if value.is_infinite() {
        Err(Error::Range)
    } else {
        Ok(value)
    }
}

struct Parser<'a>(&'a str);

impl Parser<'_> {
    fn take(&mut self, token: &str) -> bool {
        self.0 = self.0.trim_start();
        if let Some(rest) = self.0.strip_prefix(token) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn sum(&mut self) -> Result<f64, Error> {
        let mut value = self.product()?.0;
        loop {
            let sign = if self.take("+") {
                1.0
            } else if self.take("-") {
                -1.0
            } else {
                return Ok(value);
            };
            let (mut operand, percentage) = self.product()?;
            if percentage {
                operand *= value;
            }
            value = finite(value + sign * operand)?;
        }
    }

    // A lone percentage directly after + or - is relative to the running total.
    fn product(&mut self) -> Result<(f64, bool), Error> {
        let (mut value, mut percentage) = self.signed()?;
        loop {
            if self.take("*") {
                value = finite(value * self.signed()?.0)?;
            } else if self.take("/") {
                let divisor = self.signed()?.0;
                if divisor == 0.0 {
                    return Err(Error::DivisionByZero);
                }
                value = finite(value / divisor)?;
            } else if self.take("mod") {
                let divisor = self.signed()?.0;
                if divisor == 0.0 {
                    return Err(Error::DivisionByZero);
                }
                value = finite(value.rem_euclid(divisor))?;
            } else if self.0.starts_with('(') {
                value = finite(value * self.signed()?.0)?;
            } else {
                return Ok((value, percentage));
            }
            percentage = false;
        }
    }

    fn signed(&mut self) -> Result<(f64, bool), Error> {
        if self.take("-") {
            let (value, percent) = self.signed()?;
            return Ok((-value, percent));
        }
        if self.take("+") {
            return self.signed();
        }
        let mut value = self.atom()?;
        while self.take("!") {
            if value < 0.0 || value.fract() != 0.0 {
                return Err(Error::Domain);
            }
            if value > 170.0 {
                return Err(Error::Range);
            }
            value = (1..=value as u32).map(f64::from).product();
        }
        if self.take("^") {
            let exponent = self.signed()?.0;
            if value == 0.0 && exponent < 0.0 {
                return Err(Error::DivisionByZero);
            }
            return Ok((finite(value.powf(exponent))?, false));
        }
        let percentage = self.take("%");
        if percentage {
            value /= 100.0;
        }
        Ok((value, percentage))
    }

    fn atom(&mut self) -> Result<f64, Error> {
        if self.take("(") {
            let value = self.sum()?;
            return if self.take(")") {
                Ok(value)
            } else {
                Err(Error::Syntax)
            };
        }
        if self.take("pi") {
            return Ok(std::f64::consts::PI);
        }
        if self.0.starts_with('e') && !self.0.starts_with("exp") {
            self.take("e");
            return Ok(std::f64::consts::E);
        }
        for (name, apply) in FUNCTIONS {
            if self.take(name) {
                if !self.0.starts_with('(') {
                    return Err(Error::Syntax);
                }
                return finite(apply(self.atom()?));
            }
        }
        self.number()
    }

    fn number(&mut self) -> Result<f64, Error> {
        for (prefix, base) in [("0x", 16), ("0o", 8), ("0b", 2)] {
            if self.take(prefix) {
                let end = self.0.chars().take_while(|ch| ch.is_digit(base)).count();
                if end == 0 {
                    return Err(Error::Syntax);
                }
                let value = u64::from_str_radix(&self.0[..end], base).map_err(|_| Error::Range)?;
                self.0 = &self.0[end..];
                return Ok(value as f64);
            }
        }
        let mut end = self
            .0
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count();
        if matches!(self.0.as_bytes().get(end), Some(b'e' | b'E')) {
            end += 1;
            if matches!(self.0.as_bytes().get(end), Some(b'+' | b'-')) {
                end += 1;
            }
            end += self.0[end..].bytes().take_while(u8::is_ascii_digit).count();
        }
        let value = self.0[..end].parse().map_err(|_| Error::Syntax)?;
        self.0 = &self.0[end..];
        finite(value)
    }
}

type Function = (&'static str, fn(f64) -> f64);

const FUNCTIONS: &[Function] = &[
    ("sqrt", f64::sqrt),
    ("cbrt", f64::cbrt),
    ("abs", f64::abs),
    ("round", f64::round),
    ("floor", f64::floor),
    ("ceil", f64::ceil),
    ("log", f64::log10),
    ("ln", f64::ln),
    ("exp", f64::exp),
    ("sin", |v| v.to_radians().sin()),
    ("cos", |v| v.to_radians().cos()),
    ("tan", |v| v.to_radians().tan()),
];
