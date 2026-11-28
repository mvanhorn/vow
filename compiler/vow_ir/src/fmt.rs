//! Numeric formatting (spec 2.17) and float parsing, shared by the compiler,
//! interpreter and native runtime.

/// Decimal digits of a signed or unsigned 64-bit integer.
pub fn integer(bits: i64, unsigned: bool, buf: &mut [u8; 20]) -> &[u8] {
    let mut n = if unsigned {
        bits as u64
    } else {
        bits.unsigned_abs()
    };
    let mut i = buf.len();
    // Emit two digits per division. Indexing this table preserves the
    // leading zero in internal pairs such as the middle of 10001.
    const PAIRS: &[u8; 200] = b"0001020304050607080910111213141516171819\
        2021222324252627282930313233343536373839\
        4041424344454647484950515253545556575859\
        6061626364656667686970717273747576777879\
        8081828384858687888990919293949596979899";
    while n >= 100 {
        let pair = (n % 100) as usize * 2;
        i -= 2;
        buf[i..i + 2].copy_from_slice(&PAIRS[pair..pair + 2]);
        n /= 100;
    }
    if n < 10 {
        i -= 1;
        buf[i] = b'0' + n as u8;
    } else {
        let pair = n as usize * 2;
        i -= 2;
        buf[i..i + 2].copy_from_slice(&PAIRS[pair..pair + 2]);
    }
    if !unsigned && bits < 0 {
        i -= 1;
        buf[i] = b'-';
    }
    &buf[i..]
}

/// The shortest decimal that reads back to the same value, always with a `.`
/// or an exponent; exponent notation outside 1e-7 ..= 1e20.
pub fn float(x: f64, is32: bool) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let e = if is32 {
        format!("{:e}", x as f32)
    } else {
        format!("{x:e}")
    };
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if neg { "-" } else { "" };
    if (-7..=20).contains(&exp) {
        let n = digits.len() as i32;
        let s = if exp >= 0 {
            if n > exp + 1 {
                let (a, b) = digits.split_at((exp + 1) as usize);
                format!("{a}.{b}")
            } else {
                format!("{digits}{}.0", "0".repeat((exp + 1 - n) as usize))
            }
        } else {
            format!("0.{}{digits}", "0".repeat((-exp - 1) as usize))
        };
        format!("{sign}{s}")
    } else {
        let m = if digits.len() > 1 {
            format!("{}.{}", &digits[..1], &digits[1..])
        } else {
            digits
        };
        let es = if exp >= 0 { "+" } else { "-" };
        format!("{sign}{m}e{es}{}", exp.abs())
    }
}

/// Parses the float literal syntax of chapter 1, with an optional leading
/// `-`.
pub fn parse_float(s: &str) -> Option<f64> {
    let body = s.strip_prefix('-').unwrap_or(s);
    let mut seen_digit = false;
    let mut chars = body.chars().peekable();
    let mut clean = String::new();
    while let Some(c) = chars.next() {
        match c {
            '0'..='9' => {
                seen_digit = true;
                clean.push(c);
            }
            '_' if seen_digit => {}
            '.' => {
                if !matches!(chars.peek(), Some('0'..='9')) {
                    return None;
                }
                clean.push(c);
            }
            'e' | 'E' => {
                clean.push('e');
                if let Some(&x) = chars.peek() {
                    if x == '+' || x == '-' {
                        clean.push(x);
                        chars.next();
                    }
                }
            }
            _ => return None,
        }
    }
    if !seen_digit {
        return None;
    }
    let v: f64 = clean.parse().ok()?;
    Some(if s.starts_with('-') { -v } else { v })
}

/// `x.fixed(d)`: `d` digits after the point, rounded half to even on the
/// exact binary value; inf, -inf and NaN print as in [`float`].
pub fn fixed(x: f64, d: usize) -> String {
    if !x.is_finite() {
        return float(x, false);
    }
    format!("{x:.d$}")
}

/// Whether a character is in a class of the `Str.is_*` predicates:
/// 0 digit, 1 alphabetic, 2 alphanumeric, 3 whitespace, 4 uppercase,
/// 5 lowercase, by Unicode properties (spec 15.2).
pub fn char_class(c: char, class: i64) -> bool {
    match class {
        0 => c.is_numeric(),
        1 => c.is_alphabetic(),
        2 => c.is_alphanumeric(),
        3 => c.is_whitespace(),
        4 => c.is_uppercase(),
        _ => c.is_lowercase(),
    }
}

/// Whether a non-empty string has only characters of the class.
pub fn all_in_class(s: &str, class: i64) -> bool {
    !s.is_empty() && s.chars().all(|c| char_class(c, class))
}
