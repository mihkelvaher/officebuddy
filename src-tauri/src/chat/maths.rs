//! Maths tools for the assistant. Small local models get arithmetic and date counting wrong,
//! so the system prompt tells them to call these instead of calculating themselves.
//!
//! - `calculate`: exact decimal arithmetic (no 0.1 + 0.2 = 0.30000000000000004), percentages,
//!   Excel-style rounding, sum/average/min/max.
//! - `date_calc`: days between dates, adding days/months, working days (Mon–Fri without
//!   Estonian public holidays unless turned off).

use chrono::{Datelike, Duration, NaiveDate, Weekday};
use rust_decimal::prelude::*;
use rust_decimal::MathematicalOps;
use serde_json::Value;

const MAX_EXPR_CHARS: usize = 5000;
const MAX_EXPRESSIONS: usize = 50;
/// Digits after the decimal point shown for inexact results (e.g. 10/3).
const SHOW_DP: u32 = 10;

// ───────────────────────────── calculate ─────────────────────────────

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(Decimal),
    Ident(String),
    Op(char),
}

fn tokenize(s: &str) -> Result<Vec<Tok>, String> {
    let cs: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() || c == '\u{a0}' {
            i += 1;
        } else if c.is_ascii_digit() || (c == '.' && cs.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_digit() || cs[i] == '.' || cs[i] == '_') {
                i += 1;
            }
            // scientific notation: 1.5e3
            if i < cs.len() && (cs[i] == 'e' || cs[i] == 'E') {
                let mut j = i + 1;
                if j < cs.len() && (cs[j] == '+' || cs[j] == '-') {
                    j += 1;
                }
                if j < cs.len() && cs[j].is_ascii_digit() {
                    i = j;
                    while i < cs.len() && cs[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let text: String = cs[start..i].iter().filter(|c| **c != '_').collect();
            let n = if text.contains(['e', 'E']) { Decimal::from_scientific(&text) } else { Decimal::from_str(&text) };
            out.push(Tok::Num(n.map_err(|_| format!("Not a number: {text}"))?));
        } else if c.is_alphabetic() {
            let start = i;
            while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == '_') {
                i += 1;
            }
            out.push(Tok::Ident(cs[start..i].iter().collect::<String>().to_lowercase()));
        } else if "+-*/^%(),;×÷−".contains(c) {
            out.push(Tok::Op(match c {
                '×' => '*',
                '÷' => '/',
                '−' => '-',
                c => c,
            }));
            i += 1;
        } else {
            return Err(format!("Unexpected character '{c}'. Use numbers with '.' as the decimal point, + - * / ^ %, parentheses and functions like round(x; 2)."));
        }
    }
    Ok(out)
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    /// Some operation lost exactness (sqrt, non-integer power, division that doesn't terminate).
    inexact: bool,
}

type R = Result<Decimal, String>;

fn overflow() -> String {
    "The number is too large.".into()
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    fn eat(&mut self, op: char) -> bool {
        if self.peek() == Some(&Tok::Op(op)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expr(&mut self) -> R {
        let mut v = self.term()?;
        loop {
            if self.eat('+') {
                v = v.checked_add(self.term()?).ok_or_else(overflow)?;
            } else if self.eat('-') {
                v = v.checked_sub(self.term()?).ok_or_else(overflow)?;
            } else {
                return Ok(v);
            }
        }
    }

    fn term(&mut self) -> R {
        let mut v = self.unary()?;
        loop {
            if self.eat('*') {
                v = v.checked_mul(self.unary()?).ok_or_else(overflow)?;
            } else if self.eat('/') {
                let d = self.unary()?;
                if d.is_zero() {
                    return Err("Division by zero.".into());
                }
                v = v.checked_div(d).ok_or_else(overflow)?;
                if v.scale() >= 27 {
                    self.inexact = true;
                }
            } else {
                return Ok(v);
            }
        }
    }

    fn unary(&mut self) -> R {
        if self.eat('-') {
            return Ok(-self.unary()?);
        }
        if self.eat('+') {
            return self.unary();
        }
        self.power()
    }

    fn power(&mut self) -> R {
        let base = self.postfix()?;
        if self.eat('^') {
            let exp = self.unary()?; // right-associative: 2^3^2 = 2^9
            return self.pow(base, exp);
        }
        Ok(base)
    }

    fn pow(&mut self, base: Decimal, exp: Decimal) -> R {
        if exp.fract().is_zero() && exp.abs() <= Decimal::from(1000) {
            let e = exp.to_i64().unwrap_or(0);
            if base.is_zero() && e < 0 {
                return Err("Division by zero.".into());
            }
            return base.checked_powi(e).ok_or_else(overflow);
        }
        if base.is_sign_negative() {
            return Err("A negative number can't be raised to a fractional power.".into());
        }
        self.inexact = true;
        base.checked_powd(exp).ok_or_else(overflow)
    }

    /// `20%` = 0.2
    fn postfix(&mut self) -> R {
        let mut v = self.primary()?;
        while self.eat('%') {
            v /= Decimal::from(100);
        }
        Ok(v)
    }

    fn primary(&mut self) -> R {
        match self.peek().cloned() {
            Some(Tok::Num(n)) => {
                self.pos += 1;
                Ok(n)
            }
            Some(Tok::Op('(')) => {
                self.pos += 1;
                let v = self.expr()?;
                if !self.eat(')') {
                    return Err("Missing ')'.".into());
                }
                Ok(v)
            }
            Some(Tok::Ident(name)) => {
                self.pos += 1;
                if name == "pi" {
                    self.inexact = true;
                    return Ok(Decimal::PI);
                }
                if !self.eat('(') {
                    return Err(format!("Unknown name '{name}'. Functions need parentheses, e.g. round(2.345; 2)."));
                }
                let mut args = Vec::new();
                if !self.eat(')') {
                    loop {
                        args.push(self.expr()?);
                        if self.eat(')') {
                            break;
                        }
                        if !(self.eat(',') || self.eat(';')) {
                            return Err(format!("Expected ',' or ')' in {name}(...)."));
                        }
                    }
                }
                self.call(&name, &args)
            }
            Some(Tok::Op(c)) => Err(format!("Unexpected '{c}'.")),
            None => Err("The expression ends too early.".into()),
        }
    }

    fn call(&mut self, name: &str, a: &[Decimal]) -> R {
        let n = a.len();
        let need = |k: std::ops::RangeInclusive<usize>| -> Result<(), String> {
            if k.contains(&n) { Ok(()) } else { Err(format!("{name}() takes {} argument(s), got {n}.", fmt_range(&k))) }
        };
        let places = |i: usize| -> Result<i32, String> {
            match a.get(i) {
                None => Ok(0),
                Some(d) if d.fract().is_zero() && d.abs() <= Decimal::from(20) => Ok(d.to_i32().unwrap_or(0)),
                Some(_) => Err(format!("{name}(): the number of decimal places must be a whole number from -20 to 20.")),
            }
        };
        match name {
            "round" => {
                need(1..=2)?;
                round_to(a[0], places(1)?, RoundingStrategy::MidpointAwayFromZero)
            }
            "roundup" => {
                need(1..=2)?;
                round_to(a[0], places(1)?, RoundingStrategy::AwayFromZero)
            }
            "rounddown" | "trunc" => {
                need(1..=2)?;
                round_to(a[0], places(1)?, RoundingStrategy::ToZero)
            }
            "floor" => {
                need(1..=1)?;
                Ok(a[0].floor())
            }
            "ceil" | "ceiling" => {
                need(1..=1)?;
                Ok(a[0].ceil())
            }
            "abs" => {
                need(1..=1)?;
                Ok(a[0].abs())
            }
            "sqrt" => {
                need(1..=1)?;
                if a[0].is_sign_negative() && !a[0].is_zero() {
                    return Err("sqrt() of a negative number.".into());
                }
                let r = a[0].sqrt().ok_or_else(overflow)?;
                if r * r != a[0] {
                    self.inexact = true;
                }
                Ok(r)
            }
            "pow" | "power" => {
                need(2..=2)?;
                self.pow(a[0], a[1])
            }
            "mod" => {
                need(2..=2)?;
                if a[1].is_zero() {
                    return Err("Division by zero.".into());
                }
                // Excel MOD: the result has the sign of the divisor.
                let r = a[0] % a[1];
                Ok(if !r.is_zero() && (r.is_sign_negative() != a[1].is_sign_negative()) { r + a[1] } else { r })
            }
            "sum" => a.iter().try_fold(Decimal::ZERO, |s, x| s.checked_add(*x).ok_or_else(overflow)),
            "avg" | "average" | "mean" => {
                if n == 0 {
                    return Err(format!("{name}() needs at least one number."));
                }
                let s = a.iter().try_fold(Decimal::ZERO, |s, x| s.checked_add(*x).ok_or_else(overflow))?;
                let v = s / Decimal::from(n);
                if v.scale() >= 27 {
                    self.inexact = true;
                }
                Ok(v)
            }
            "min" => a.iter().copied().min().ok_or_else(|| "min() needs at least one number.".into()),
            "max" => a.iter().copied().max().ok_or_else(|| "max() needs at least one number.".into()),
            "count" => Ok(Decimal::from(n)),
            _ => Err(format!(
                "Unknown function '{name}'. Available: round, roundup, rounddown, floor, ceil, abs, sqrt, pow, mod, sum, avg, min, max, count."
            )),
        }
    }
}

fn fmt_range(k: &std::ops::RangeInclusive<usize>) -> String {
    if k.start() == k.end() { k.start().to_string() } else { format!("{}–{}", k.start(), k.end()) }
}

/// Round to `places` decimals; negative places round to tens, hundreds, … (as in Excel).
fn round_to(x: Decimal, places: i32, s: RoundingStrategy) -> R {
    if places >= 0 {
        return Ok(x.round_dp_with_strategy(places as u32, s));
    }
    let f = Decimal::from(10i64.pow((-places) as u32));
    Ok((x / f).round_dp_with_strategy(0, s).checked_mul(f).ok_or_else(overflow)?)
}

/// Evaluate one expression. Returns the shown result and whether it was rounded for display.
pub fn evaluate(expr: &str) -> Result<(String, bool), String> {
    if expr.chars().count() > MAX_EXPR_CHARS {
        return Err(format!("The expression is too long (max {MAX_EXPR_CHARS} characters)."));
    }
    let toks = tokenize(expr)?;
    if toks.is_empty() {
        return Err("The expression is empty.".into());
    }
    let mut p = Parser { toks, pos: 0, inexact: false };
    let v = p.expr()?;
    if p.pos < p.toks.len() {
        return Err(match &p.toks[p.pos] {
            Tok::Op(')') => "Too many ')'.".into(),
            t => format!("Unexpected {t:?} after the end of the expression."),
        });
    }
    let shown = if p.inexact || v.scale() > SHOW_DP { v.round_dp(SHOW_DP) } else { v };
    let rounded = shown != v;
    Ok((shown.normalize().to_string(), rounded))
}

/// `calculate` tool: {"expression": "..."} or {"expressions": ["...", ...]}.
pub fn calculate(args: &Value) -> Result<String, String> {
    let mut list: Vec<String> = Vec::new();
    if let Some(e) = args.get("expression").and_then(Value::as_str) {
        list.push(e.to_string());
    }
    if let Some(a) = args.get("expressions").and_then(Value::as_array) {
        list.extend(a.iter().filter_map(|v| v.as_str().map(String::from)));
    }
    if list.is_empty() {
        return Err("Give an expression, e.g. {\"expression\": \"1200 * 24%\"}.".into());
    }
    if list.len() > MAX_EXPRESSIONS {
        return Err(format!("At most {MAX_EXPRESSIONS} expressions per call."));
    }
    let mut out = Vec::new();
    let mut errors = 0;
    for e in &list {
        match evaluate(e) {
            Ok((v, rounded)) => out.push(format!("{} = {}{v}", e.trim(), if rounded { "≈ " } else { "" })),
            Err(msg) => {
                errors += 1;
                out.push(format!("{} → error: {msg}", e.trim()));
            }
        }
    }
    if errors == list.len() {
        return Err(out.join("\n"));
    }
    Ok(out.join("\n"))
}

// ───────────────────────────── date_calc ─────────────────────────────

fn easter(year: i32) -> NaiveDate {
    // Anonymous Gregorian algorithm (Meeus/Jones/Butcher).
    let a = year % 19;
    let b = year / 100;
    let c = year % 100;
    let d = b / 4;
    let e = b % 4;
    let f = (b + 8) / 25;
    let g = (b - f + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let i = c / 4;
    let k = c % 4;
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let month = (h + l - 7 * m + 114) / 31;
    let day = (h + l - 7 * m + 114) % 31 + 1;
    NaiveDate::from_ymd_opt(year, month as u32, day as u32).expect("valid Easter date")
}

/// Estonian public holidays (riigipühad) of a year.
pub fn estonian_holidays(year: i32) -> Vec<(NaiveDate, &'static str)> {
    let d = |m: u32, day: u32| NaiveDate::from_ymd_opt(year, m, day).expect("valid date");
    let e = easter(year);
    let mut v = vec![
        (d(1, 1), "uusaasta"),
        (d(2, 24), "iseseisvuspäev"),
        (e - Duration::days(2), "suur reede"),
        (e, "ülestõusmispühade 1. püha"),
        (d(5, 1), "kevadpüha"),
        (e + Duration::days(49), "nelipühade 1. püha"),
        (d(6, 23), "võidupüha"),
        (d(6, 24), "jaanipäev"),
        (d(8, 20), "taasiseseisvumispäev"),
        (d(12, 24), "jõululaupäev"),
        (d(12, 25), "esimene jõulupüha"),
        (d(12, 26), "teine jõulupüha"),
    ];
    v.sort();
    v
}

fn is_holiday(day: NaiveDate) -> bool {
    estonian_holidays(day.year()).iter().any(|(h, _)| *h == day)
}

fn is_workday(day: NaiveDate, holidays: bool) -> bool {
    !matches!(day.weekday(), Weekday::Sat | Weekday::Sun) && !(holidays && is_holiday(day))
}

fn parse_date(s: &str) -> Result<NaiveDate, String> {
    let s = s.trim();
    for f in ["%Y-%m-%d", "%d.%m.%Y", "%d/%m/%Y", "%Y.%m.%d"] {
        if let Ok(d) = NaiveDate::parse_from_str(s, f) {
            return Ok(d);
        }
    }
    Err(format!("Not a date: '{s}'. Use YYYY-MM-DD (or DD.MM.YYYY)."))
}

fn add_months(d: NaiveDate, months: i32) -> Result<NaiveDate, String> {
    let total = d.year() * 12 + d.month0() as i32 + months;
    let (y, m0) = (total.div_euclid(12), total.rem_euclid(12) as u32);
    // Clamp to the month's last day (31 Jan + 1 month = 28/29 Feb), as Excel EDATE does.
    let mut day = d.day();
    loop {
        if let Some(r) = NaiveDate::from_ymd_opt(y, m0 + 1, day) {
            return Ok(r);
        }
        day -= 1;
        if day == 0 {
            return Err("Date out of range.".into());
        }
    }
}

fn fmt_day(d: NaiveDate) -> String {
    const ET: [&str; 7] = ["esmaspäev", "teisipäev", "kolmapäev", "neljapäev", "reede", "laupäev", "pühapäev"];
    format!("{} ({}, {})", d.format("%Y-%m-%d"), d.weekday(), ET[d.weekday().num_days_from_monday() as usize])
}

/// `date_calc` tool.
/// - op "between": from, to → calendar days and working days (both ends counted for working days).
/// - op "add": date + days / months / working_days (negative to go back).
/// - op "holidays": year → Estonian public holidays.
pub fn date_calc(args: &Value) -> Result<String, String> {
    let op = args.get("op").and_then(Value::as_str).unwrap_or("between");
    let holidays = args.get("estonian_holidays").and_then(Value::as_bool).unwrap_or(true);
    let date = |k: &str| -> Result<NaiveDate, String> {
        parse_date(args.get(k).and_then(Value::as_str).ok_or_else(|| format!("{k} is required (YYYY-MM-DD)."))?)
    };
    let int = |k: &str| -> Result<Option<i64>, String> {
        match args.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).map(Some).ok_or(format!("{k} must be a whole number.")),
        }
    };
    let hol_note = if holidays { "Mon–Fri without Estonian public holidays" } else { "Mon–Fri" };
    match op {
        "between" => {
            let (a, b) = (date("from")?, date("to")?);
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            let days = (hi - lo).num_days();
            if days > 366 * 200 {
                return Err("The range is too long (max 200 years).".into());
            }
            let mut work = 0;
            let mut hol_hits = Vec::new();
            let mut d = lo;
            while d <= hi {
                if is_workday(d, holidays) {
                    work += 1;
                } else if holidays && !matches!(d.weekday(), Weekday::Sat | Weekday::Sun) && hol_hits.len() < 20 {
                    hol_hits.push(d.format("%Y-%m-%d").to_string());
                }
                d += Duration::days(1);
            }
            let sign = if a <= b { "" } else { "-" };
            let mut s = format!(
                "From {} to {}: {sign}{days} calendar days between them; {work} working days counting both dates ({hol_note}).",
                fmt_day(a),
                fmt_day(b)
            );
            if !hol_hits.is_empty() {
                s.push_str(&format!(" Public holidays on weekdays in the range: {}.", hol_hits.join(", ")));
            }
            Ok(s)
        }
        "add" => {
            let start = date("date")?;
            let (days, months, work) = (int("days")?, int("months")?, int("working_days")?);
            if days.is_none() && months.is_none() && work.is_none() {
                return Err("Give days, months or working_days to add.".into());
            }
            let mut d = start;
            if let Some(m) = months {
                d = add_months(d, i32::try_from(m).map_err(|_| "months is too large.")?)?;
            }
            if let Some(n) = days {
                if n.abs() > 366 * 200 {
                    return Err("days is too large.".into());
                }
                d += Duration::days(n);
            }
            if let Some(n) = work {
                if n.abs() > 260 * 100 {
                    return Err("working_days is too large.".into());
                }
                let step = if n >= 0 { 1 } else { -1 };
                let mut left = n.abs();
                while left > 0 {
                    d += Duration::days(step);
                    if is_workday(d, holidays) {
                        left -= 1;
                    }
                }
            }
            let what = [
                months.map(|m| format!("{m} months")),
                days.map(|n| format!("{n} days")),
                work.map(|n| format!("{n} working days ({hol_note})")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" + ");
            let mut s = format!("{} + {what} = {}", fmt_day(start), fmt_day(d));
            if !is_workday(d, holidays) {
                s.push_str(" — note: that is not a working day.");
            }
            Ok(s)
        }
        "holidays" => {
            let year = int("year")?.ok_or("year is required.")?;
            if !(1900..=2200).contains(&year) {
                return Err("year must be between 1900 and 2200.".into());
            }
            Ok(estonian_holidays(year as i32)
                .into_iter()
                .map(|(d, name)| format!("{} {name}", fmt_day(d)))
                .collect::<Vec<_>>()
                .join("\n"))
        }
        other => Err(format!("Unknown op '{other}'. Use between, add or holidays.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(s: &str) -> String {
        evaluate(s).map(|(v, r)| if r { format!("≈{v}") } else { v }).unwrap_or_else(|e| format!("ERR {e}"))
    }

    #[test]
    fn exact_decimal_arithmetic() {
        assert_eq!(ev("0.1 + 0.2"), "0.3");
        assert_eq!(ev("1200 * 24%"), "288");
        assert_eq!(ev("1200 * (1 + 24%)"), "1488");
        assert_eq!(ev("1488 / 1.24"), "1200");
        assert_eq!(ev("2 + 3 * 4"), "14");
        assert_eq!(ev("(2 + 3) * 4"), "20");
        assert_eq!(ev("-2^2"), "-4");
        assert_eq!(ev("2^3^2"), "512");
        assert_eq!(ev("2^-1"), "0.5");
        assert_eq!(ev("1_000_000 / 4"), "250000");
        assert_eq!(ev("1.5e3 + 1"), "1501");
        assert_eq!(ev("12 × 3 ÷ 4 − 1"), "8");
    }

    #[test]
    fn inexact_results_are_marked() {
        assert_eq!(ev("10 / 3"), "≈3.3333333333");
        assert_eq!(ev("sqrt(16)"), "4");
        assert_eq!(ev("sqrt(2)"), "≈1.4142135624");
        assert_eq!(ev("2 / 8"), "0.25");
    }

    #[test]
    fn excel_like_functions() {
        assert_eq!(ev("round(2.345; 2)"), "2.35");
        assert_eq!(ev("round(-2.5)"), "-3");
        assert_eq!(ev("round(1234; -2)"), "1200");
        assert_eq!(ev("roundup(2.341, 2)"), "2.35");
        assert_eq!(ev("rounddown(2.349, 2)"), "2.34");
        assert_eq!(ev("sum(1; 2; 3.5)"), "6.5");
        assert_eq!(ev("avg(1, 2, 4)"), "≈2.3333333333");
        assert_eq!(ev("max(3, 9, -1) - min(3, 9, -1)"), "10");
        assert_eq!(ev("mod(-7, 3)"), "2");
        assert_eq!(ev("count(5, 6, 7)"), "3");
        assert_eq!(ev("abs(-3) + floor(2.7) + ceil(2.1)"), "8");
    }

    #[test]
    fn errors_are_explained() {
        assert!(ev("1 / 0").contains("Division by zero"));
        assert!(ev("(1 + 2").contains("Missing ')'"));
        assert!(ev("1 + 2)").contains("Too many ')'"));
        assert!(ev("1,5 + 2").starts_with("ERR"));
        assert!(ev("foo(1)").contains("Unknown function"));
        assert!(ev("x + 1").contains("Unknown name"));
        assert!(ev("1 $ 2").contains("Unexpected character"));
        assert!(ev("").contains("empty"));
        assert!(ev("10^100").contains("too large"));
    }

    #[test]
    fn calculate_tool_lists_results() {
        let r = calculate(&json!({"expressions": ["100 * 20%", "1/0"]})).unwrap();
        assert_eq!(r, "100 * 20% = 20\n1/0 → error: Division by zero.");
        assert!(calculate(&json!({"expression": "1/0"})).is_err());
        assert!(calculate(&json!({})).is_err());
    }

    #[test]
    fn estonian_holidays_and_easter() {
        assert_eq!(easter(2025), NaiveDate::from_ymd_opt(2025, 4, 20).unwrap());
        assert_eq!(easter(2026), NaiveDate::from_ymd_opt(2026, 4, 5).unwrap());
        let h = estonian_holidays(2026);
        assert_eq!(h.len(), 12);
        assert!(h.iter().any(|(d, n)| *n == "suur reede" && *d == NaiveDate::from_ymd_opt(2026, 4, 3).unwrap()));
        assert!(h.iter().any(|(d, _)| *d == NaiveDate::from_ymd_opt(2026, 5, 24).unwrap()), "nelipühad");
    }

    #[test]
    fn working_days_between() {
        // December 2026: 23 weekdays, minus 24, 25 Dec (Thu, Fri) = 21.
        let r = date_calc(&json!({"op": "between", "from": "2026-12-01", "to": "2026-12-31"})).unwrap();
        assert!(r.contains("30 calendar days") && r.contains("21 working days"), "{r}");
        let r = date_calc(&json!({"from": "01.12.2026", "to": "31.12.2026", "estonian_holidays": false})).unwrap();
        assert!(r.contains("23 working days"), "{r}");
    }

    #[test]
    fn adding_dates() {
        let r = date_calc(&json!({"op": "add", "date": "2026-01-31", "months": 1})).unwrap();
        assert!(r.contains("= 2026-02-28"), "{r}");
        // Wed 2026-12-23 + 2 working days: 24–25 Dec are holidays, 26–27 the weekend → Tue 29 Dec.
        let r = date_calc(&json!({"op": "add", "date": "2026-12-23", "working_days": 2})).unwrap();
        assert!(r.contains("= 2026-12-29"), "{r}");
        let r = date_calc(&json!({"op": "add", "date": "2026-12-04", "days": "30"})).unwrap();
        assert!(r.contains("= 2027-01-03") && r.contains("not a working day"), "{r}");
        assert!(date_calc(&json!({"op": "add", "date": "2026-13-01", "days": 1})).is_err());
    }
}
