//! Recognize a closed set of piecewise constant assignments. There is no
//! interpreter: all statements, references and interval edges must match.
use super::{Map, Result, invalid, require, unsupported};
use ir::{DecimalCase, DecimalOp, Expr};

fn lines(body: &str) -> impl Iterator<Item = &str> {
    body.split(['\r', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('\''))
}

pub(super) fn inactive(body: &str) -> bool {
    lines(body).next().is_none()
}

pub(super) fn cancel(body: &str) -> bool {
    inactive(body) || lines(body).eq(["Call OnPrintJobEnd"])
}

pub(super) fn editor_only(event: &str, body: &str) -> bool {
    let mut iter = lines(body);
    let Some(statement) = iter.next() else {
        return event == "OnPrintEnd";
    };
    if iter.next().is_some() {
        return false;
    }
    if event == "OnAutoSelectedExpression" {
        return quoted(statement).is_ok();
    }
    let Ok(("Value", rhs)) = assignment(statement) else {
        return false;
    };
    match event {
        "OnPrintEnd" | "OnAutoSelectedEvent" => quoted(rhs).is_ok(),
        "OnFillList" => rhs.split(" + vbCr + ").all(|s| quoted(s).is_ok()),
        _ => false,
    }
}

fn name(s: &str) -> Result<&str> {
    require(
        s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
    )?;
    Ok(s)
}

fn quoted(s: &str) -> Result<&str> {
    let s = s
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .ok_or_else(invalid)?;
    require(!s.contains('"') && !s.chars().any(char::is_control))?;
    Ok(s)
}

fn assignment(s: &str) -> Result<(&str, &str)> {
    let (key, rhs) = s.split_once('=').ok_or_else(invalid)?;
    Ok((key.trim_end(), rhs.trim_start()))
}

fn binding<'a>(s: &'a str, fields: &Map<String>) -> Result<(&'a str, String)> {
    let (var, rhs) = assignment(s)?;
    let literal = rhs
        .strip_prefix("Format.NamedSubStrings(")
        .and_then(|v| v.strip_suffix(").Value"))
        .ok_or_else(invalid)?;
    let field = fields.get(quoted(literal)?).ok_or_else(invalid)?;
    Ok((name(var)?, field.clone()))
}

// Restrict source constants to non-negative fixed-point numbers. Compare
// interval edges as integers; retain their exact spelling for the IR.
fn number(s: &str) -> Result<i64> {
    let (whole, frac) = match s.split_once('.') {
        Some((a, b)) if !b.is_empty() => (a, b),
        None => (s, ""),
        _ => return Err(invalid()),
    };
    require(
        !whole.is_empty()
            && whole.len() <= 8
            && frac.len() <= 6
            && whole
                .bytes()
                .chain(frac.bytes())
                .all(|c| c.is_ascii_digit()),
    )?;
    format!("{whole}{frac:0<6}").parse().map_err(|_| invalid())
}

fn comparison<'a>(s: &'a str, var: &str) -> Result<(&'a str, &'a str)> {
    let rhs = s.strip_prefix(var).ok_or_else(invalid)?.trim_start();
    for op in ["<=", ">=", "<", ">"] {
        if let Some(n) = rhs.strip_prefix(op) {
            let n = n.trim_start();
            number(n)?;
            return Ok((op, n));
        }
    }
    Err(invalid())
}

fn table<'a>(
    iter: &mut impl Iterator<Item = &'a str>,
    var: &str,
    field: String,
    target: &str,
) -> Result<Expr> {
    let mut cases = Vec::new();
    let mut direction = None;
    let mut previous = None;
    let mut fallback = None;
    let mut leading_gap = None;
    let mut saw_else = false;
    loop {
        let line = iter.next().ok_or_else(invalid)?;
        if line == "End If" {
            break;
        }
        require(!saw_else && cases.len() < 64)?;
        let (lhs, rhs) = assignment(iter.next().ok_or_else(invalid)?)?;
        require(lhs == target)?;
        let value = if target == "Value" {
            let literal = quoted(rhs)?;
            require(literal.len() <= 64)?;
            literal.to_owned()
        } else {
            number(rhs)?;
            rhs.to_owned()
        };
        if line == "Else" {
            saw_else = true;
            if fallback.is_none() {
                fallback = Some(value.clone());
            }
            if let Some((op, threshold)) = leading_gap.take() {
                cases.insert(
                    0,
                    DecimalCase {
                        op,
                        threshold,
                        value,
                    },
                );
            }
            continue;
        }
        require(fallback.is_none())?;
        let cond = line
            .strip_prefix(if cases.is_empty() { "If " } else { "ElseIf " })
            .and_then(|v| v.strip_suffix(" Then"))
            .ok_or_else(invalid)?;
        let mut edge = None;
        let mut guard = None;
        for clause in cond.split(" And ") {
            let (op, n) = comparison(clause.trim(), var)?;
            let slot = if op.len() == 1 { &mut edge } else { &mut guard };
            require(slot.replace((op, n)).is_none())?;
        }
        let ascending = match direction {
            Some(value) => value,
            None => *direction.insert(edge.ok_or_else(invalid)?.0 == "<"),
        };
        let (cut, complement, op) = if ascending {
            ("<", ">=", DecimalOp::Lt)
        } else {
            (">", "<=", DecimalOp::Gt)
        };
        if let Some((cmp, n)) = guard {
            require(cmp == complement)?;
            if let Some(prior) = previous {
                require(number(n)? == prior)?;
            } else {
                leading_gap = Some((
                    if ascending {
                        DecimalOp::Lt
                    } else {
                        DecimalOp::Gt
                    },
                    n.to_owned(),
                ));
                previous = Some(number(n)?);
            }
        } else {
            require(previous.is_none())?;
        }
        if let Some((cmp, n)) = edge {
            let next = number(n)?;
            require(
                cmp == cut
                    && previous.is_none_or(|old| if ascending { old < next } else { old > next }),
            )?;
            previous = Some(next);
            cases.push(DecimalCase {
                op,
                threshold: n.to_owned(),
                value,
            });
        } else {
            require(guard.is_some())?;
            fallback = Some(value);
        }
    }
    require(!cases.is_empty() && leading_gap.is_none())?;
    Ok(Expr::DecimalCases {
        field,
        cases,
        fallback: fallback.ok_or_else(invalid)?,
    })
}

pub(super) fn text(body: &str, fields: &Map<String>) -> Result<Expr> {
    let mut iter = lines(body);
    let mut first = iter.next().ok_or_else(invalid)?;
    // An initial literal is overwritten on every path of the total table.
    if let ("Value", rhs) = assignment(first)? {
        quoted(rhs)?;
        first = iter.next().ok_or_else(invalid)?;
    }
    let (var, field) = binding(first, fields)?;
    require(var != "Value")?;
    let expr = table(&mut iter, var, field, "Value")?;
    require(iter.next().is_none())?;
    Ok(expr)
}

pub(super) struct Move {
    pub x: f64,
    pub y: Expr,
    pub offset: f64,
}

fn object(line: &str) -> Result<(&str, &str)> {
    let (key, rhs) = assignment(line.strip_prefix("Set ").ok_or_else(invalid)?)?;
    let s = rhs
        .strip_prefix("Objects(")
        .and_then(|s| s.strip_suffix(')'))
        .ok_or_else(invalid)?;
    Ok((name(key)?, quoted(s)?))
}

fn distance(s: &str) -> Result<f64> {
    let n = number(s)?;
    require(n <= 10_000_000_000)?;
    Ok(n as f64 / 1_000_000.)
}

pub(super) fn reset(body: &str) -> Result<Map<f64>> {
    let mut names = std::collections::BTreeMap::new();
    let mut reset = Map::new();
    for line in lines(body) {
        if line.starts_with("Set ") {
            let (var, key) = object(line)?;
            require(names.insert(var, key).is_none())?;
        } else {
            let (lhs, rhs) = assignment(line)?;
            let var = lhs.strip_suffix(".Y").ok_or_else(invalid)?;
            let key = names.remove(var).ok_or_else(invalid)?;
            require(reset.insert(key.to_owned(), distance(rhs)?).is_none())?;
        }
    }
    require(names.is_empty())?;
    Ok(reset)
}

pub(super) fn placement(body: &str, fields: &Map<String>) -> Result<Map<Move>> {
    let mut names = std::collections::BTreeMap::new();
    let mut xs = std::collections::BTreeMap::new();
    let mut source = None;
    let mut offset = None;
    let mut iter = lines(body);
    loop {
        let line = iter.next().ok_or_else(invalid)?;
        if line == "Dim ypos" {
            break;
        }
        if line.starts_with("Set ") {
            let (var, key) = object(line)?;
            require(names.insert(var, key).is_none() && names.len() <= 16)?;
        } else {
            let (lhs, rhs) = assignment(line)?;
            if lhs == "offset" {
                require(offset.replace(distance(rhs)?).is_none())?;
            } else if let Some(var) = lhs.strip_suffix(".X") {
                require(names.contains_key(var) && xs.insert(var, distance(rhs)?).is_none())?;
            } else {
                require(source.replace(binding(line, fields)?).is_none())?;
            }
        }
    }
    let (var, field) = source.ok_or_else(invalid)?;
    require(
        !names.contains_key(var)
            && !matches!(var, "offset" | "ypos")
            && !names.contains_key("offset")
            && !names.contains_key("ypos"),
    )?;
    let expr = table(&mut iter, var, field, "ypos")?;
    let mut moves = Map::new();
    for line in iter {
        let (lhs, rhs) = assignment(line)?;
        let var = lhs.strip_suffix(".Y").ok_or_else(invalid)?;
        let key = names.remove(var).ok_or_else(invalid)?;
        let x = xs.remove(var).ok_or_else(invalid)?;
        let offset = match rhs {
            "ypos" => 0.,
            "ypos - offset" => offset.ok_or_else(invalid)?,
            _ => {
                return Err(unsupported(
                    "Position",
                    "Recreate the record placement rule before importing.",
                ));
            }
        };
        require(
            moves
                .insert(
                    key.to_owned(),
                    Move {
                        x,
                        y: expr.clone(),
                        offset,
                    },
                )
                .is_none(),
        )?;
    }
    require(names.is_empty() && !moves.is_empty())?;
    Ok(moves)
}
