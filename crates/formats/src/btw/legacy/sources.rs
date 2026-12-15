use super::*;
use crate::migration::EXTERNAL_MERGE;
use ir::{DateMask, Filter, FormField, OperatorForm};
use std::collections::BTreeMap;

pub(super) struct Sources {
    pub query: Option<String>,
    pub event: u16,
    values: BTreeMap<String, (Expr, Option<Value>)>,
    screen: u16,
    counter: Option<String>,
    total: Option<String>,
    external: Option<String>,
    scripted: bool,
    parts: Option<[u8; 16]>,
    count_prompt: Option<[u8; 16]>,
}

fn mask(r: &mut Reader<'_>) -> Result<()> {
    require(r.string()? == "(???) ???-????" && r.string()?.is_empty())
}

fn duplicate(r: &mut Reader<'_>, value: &str) -> Result<()> {
    require(r.byte()? <= 1)?;
    let copy = r.string()?;
    require(copy.is_empty() || copy == value)
}

fn end(r: &mut Reader<'_>) -> Result<()> {
    r.expect(&[255, 255, 255, 254, 255, 0, 0, 0])
}

// A source has a counter, two variable-length prompt captions, and three
// processing events. Read these before interpreting the saved value.
fn header(r: &mut Reader<'_>, tag: u16, name: &str) -> Result<bool> {
    require(r.string()? == name && r.dword()? == 0 && r.string()?.is_empty() && r.dword()? == 1)?;
    require(r.string()? == "1")?;
    let limit = r.string()?;
    require(r.string()? == "1")?;
    let serial = r.dword()?;
    require(
        serial <= 1 && r.dword()? == 1 && (limit == "999999" || (serial == 1 && limit == "0")),
    )?;
    r.expect(&[0; 24])?;
    require(r.dword()? == 1)?;
    r.take(16)?;
    let reset = r.word()?;
    require(if serial == 0 {
        reset == 0
    } else if name.is_empty() {
        reset == 0 && limit == "0"
    } else {
        reset == 1 && limit == "999999"
    })?;
    r.take(136)?;
    r.string()?;
    r.take(16)?;
    r.string()?;
    r.take(228)?;
    r.expect(&[255, 255, 3, 0])?;
    for name in ["OnProcessData", "OnPostSerialize", "Functions and Subs"] {
        event(r, tag, name, "")?;
    }
    Ok(serial == 1)
}

fn standard(r: &mut Reader<'_>) -> Result<()> {
    // Earlier prompt records carry a selected options-page string.
    r.take(21)?;
    r.string()?;
    r.take(496)?;
    mask(r)?;
    r.expect(&[255; 4])
}

fn numeric(r: &mut Reader<'_>, tag: u16, screen: u16) -> Result<()> {
    r.take(98)?;
    require(r.word()? == screen && !header(r, tag, "")?)?;
    r.take(67)?;
    if r.0.starts_with(&[255, 255]) {
        require(r.class()? == b"NumberFormatData")?;
    } else {
        require(r.word()? & 0x8000 != 0)?;
    }
    r.take(43 + 436)?;
    mask(r)?;
    r.expect(&[255; 4])?;
    require(r.string()? == "1")?;
    duplicate(r, "1")?;
    end(r)?;
    r.expect(&[255; 8])?;
    require(r.dword()? == 2 && r.byte()? == 0)?;
    r.expect(&[255; 2])
}

fn date(r: &mut Reader<'_>, tag: u16, screen: u16) -> Result<Expr> {
    r.take(67)?;
    if r.0.starts_with(&[255, 255]) {
        require(r.class()? == b"DateFormatData")?;
    } else {
        require(r.word()? == 0x8012)?;
    }
    r.take(18)?;
    let mask_kind = match r.string()?.as_str() {
        "yyyyMMdd" => DateMask::Compact,
        "yyyy-MM-dd" => DateMask::Iso,
        "yyyy-dd-MM" => DateMask::YearDayMonth,
        _ => return Err(invalid()),
    };
    require(r.byte()? == 1)?;
    let mut filters = Vec::new();
    match (r.dword()?, r.dword()?, r.dword()?) {
        (0, 0, 4) => (),
        (1, years @ 1..=99, 1) => filters.push(Filter::AddYears {
            years: years as i32,
        }),
        _ => return Err(invalid()),
    }
    require(r.byte()? == 0)?;
    r.take(25)?;
    numeric(r, tag, screen)?;
    r.expect(&[255; 2])?;
    r.string()?;
    r.take(6)?;
    require(r.string()? == "System.Globalization.GregorianCalendar")?;
    r.take(8 + 436)?;
    mask(r)?;
    r.expect(&[255, 255])?;
    require(matches!(r.word()?, 0xfffe | 0))?;
    r.expect(&[0, 0, 0, 0, 0, 1, 255, 255, 0, 255, 254, 255, 0, 1])?;
    filters.push(Filter::DateMask { mask: mask_kind });
    Ok(Expr::Format {
        input: Box::new(Expr::Field("printDate".into())),
        filters,
    })
}

impl Sources {
    pub fn job_numbering(&self, parts: &[Expr]) -> bool {
        self.scripted
            && self.query.is_none()
            && matches!(parts, [_, Expr::Field(index), _, Expr::Field(_)]
                if Some(index) == self.counter.as_ref())
    }

    pub fn new(query: Option<String>) -> Self {
        let (event, screen) = if query.is_some() {
            (0x8003, 0x800b)
        } else {
            (0x8005, 0x8003)
        };
        Self {
            query,
            event,
            screen,
            values: BTreeMap::new(),
            counter: None,
            total: None,
            external: None,
            scripted: false,
            parts: None,
            count_prompt: None,
        }
    }

    pub fn named(&mut self, r: &mut Reader<'_>) -> Result<()> {
        let count = r.word()?;
        require(count <= 128)?;
        for _ in 0..count {
            let name = r.string()?;
            require(!name.trim().is_empty() && name.len() <= 128 && name != "printDate")?;
            let is_date = if r.0.starts_with(&[255; 2]) {
                require(r.class()? == b"DateDs")?;
                true
            } else {
                let class = r.word()?;
                require(class == self.screen || class == 0x800d)?;
                class != self.screen
            };
            let serial = header(r, self.event, &name)?;
            let (expr, sample) = if is_date {
                require(!serial)?;
                (date(r, self.event, self.screen)?, None)
            } else {
                let number = r.0.get(67..69) == Some(&[255, 255]);
                if number {
                    require(self.query.is_some() && self.total.replace(name.clone()).is_none())?;
                    self.count_prompt = Some(source_id(*r)?);
                    r.take(67)?;
                    require(r.class()? == b"NumberFormatData")?;
                    r.take(41)?;
                    require(r.string()? == "0")?;
                    r.take(22)?;
                    numeric(r, self.event, self.screen)?;
                    r.take(18 + 436)?;
                    mask(r)?;
                    r.expect(&[255; 4])?;
                } else {
                    standard(r)?;
                }
                let value = r.string()?;
                duplicate(r, &value)?;
                if serial {
                    require(
                        !number
                            && value == "1"
                            && self.query.is_some()
                            && self.counter.replace(name.clone()).is_none(),
                    )?;
                }
                (Expr::Field(name.clone()), Some(Value::Text(value)))
            };
            require(self.values.insert(name, (expr, sample)).is_none())?;
            r.expect(&[255; 2])?;
        }
        Ok(())
    }

    pub fn parts(&mut self, r: &mut Reader<'_>, b: &mut Builder, count: u16) -> Result<Vec<Expr>> {
        require((1..=64).contains(&count))?;
        let mut parts = Vec::new();
        let mut input_id = None;
        for index in 0..count {
            let tag = r.word()?;
            let expr = if tag < 0x8000 {
                let name = r.string()?;
                require(r.word()? == 0)?;
                let (expr, sample) = self.values.get(&name).ok_or_else(invalid)?;
                if let Some(default) = sample {
                    let numeric =
                        self.total.as_ref() == Some(&name) || self.counter.as_ref() == Some(&name);
                    let variable = if numeric {
                        integer()
                    } else {
                        Variable {
                            kind: ValueType::Text,
                            default: Some(default.clone()),
                        }
                    };
                    b.template.variables.entry(name).or_insert(variable);
                } else {
                    b.template
                        .variables
                        .entry("printDate".into())
                        .or_insert(Variable {
                            kind: ValueType::Date,
                            default: None,
                        });
                }
                expr.clone()
            } else {
                let class: &[u8] = if tag == 0xffff {
                    require(r.word()? == 1)?;
                    let size = r.word()?;
                    r.take(usize::from(size))?
                } else if tag == self.screen {
                    b"ScreenDs"
                } else {
                    require(tag == 0x802a && self.external.is_some())?;
                    b"InputFileDs"
                };
                let serial = header(r, self.event, "")?;
                if self.query.is_some() && index == 0 && class == b"ScreenDs" && !serial {
                    input_id = Some(source_id(*r)?);
                }
                standard(r)?;
                let result = match class {
                    b"ScreenDs" => {
                        let value = r.string()?;
                        duplicate(r, &value)?;
                        if serial {
                            require(
                                value == "1"
                                    && self.counter.replace("serialIndex".into()).is_none(),
                            )?;
                            field(b, "serialIndex", integer())?
                        } else {
                            Expr::Literal(value.replace("\r\n", "\n").replace('\r', "\n"))
                        }
                    }
                    b"InputFileDs" if !serial && self.query.is_some() => {
                        let table = r.string()?;
                        require(!table.is_empty() && r.string()? == table)?;
                        require(self.external.get_or_insert(table.clone()) == &table)?;
                        let key = r.string()?;
                        require(
                            !key.trim().is_empty()
                                && r.string()?.is_empty()
                                && r.string()? == "["
                                && r.string()? == "]"
                                && r.string()?.is_empty(),
                        )?;
                        r.expect(&[255, 255, 1])?;
                        r.string()?;
                        require(r.byte()? == 0)?;
                        field(
                            b,
                            &key,
                            Variable {
                                kind: ValueType::Text,
                                default: None,
                            },
                        )?
                    }
                    b"ScriptDs"
                        if !serial && index == 3 && count == 4 && self.counter.is_some() =>
                    {
                        serial_total(r, self.event)?;
                        self.scripted = true;
                        field(b, "serialCount", integer())?
                    }
                    _ => return Err(invalid()),
                };
                end(r)?;
                result
            };
            parts.push(expr);
            if index + 1 < count {
                r.expect(&[255; 2])?;
            }
        }
        r.expect(&[255; 8])?;
        if let (Some(current), Some(total)) = (&self.counter, &self.total)
            && let [
                input @ Expr::Literal(_),
                Expr::Literal(_),
                Expr::Field(x),
                Expr::Literal(_),
                Expr::Field(y),
            ] = parts.as_mut_slice()
            && x == current
            && y == total
        {
            *input = field(
                b,
                "parts",
                Variable {
                    kind: ValueType::Text,
                    default: None,
                },
            )?;
            self.parts = input_id;
        }
        Ok(parts)
    }

    pub fn finish(self, b: &mut Builder, options: &[u8]) -> Result<()> {
        if let Some(query) = self.query {
            require(self.external.is_some())?;
            frequency(options, self.count_prompt.ok_or_else(invalid)?, 1)?;
            frequency(options, self.parts.ok_or_else(invalid)?, 2)?;
            let current = self.counter.ok_or_else(invalid)?;
            let total = self.total.ok_or_else(invalid)?;
            // The quantity control must actually reference this named source.
            let mut bindings = options.windows(18).enumerate().filter(|(_, w)| {
                w.starts_with(super::super::objects::GUID) && w[16..] == [255, 255]
            });
            require(bindings.any(|(i, _)| {
                let mut binding = Reader(&options[i + 18..]);
                binding
                    .expect(&[0, 255, 254, 255, 0, 0, 0, 0, 0, 1, 0])
                    .is_ok()
                    && binding.word().is_ok_and(|id| id < 0x8000)
                    && binding.string().is_ok_and(|name| name == total)
            }))?;
            b.migration_blocker(
                EXTERNAL_MERGE,
                query,
                format!("Filter records locally. Map all fields including {current} and {total}."),
            );
            b.warn("btw_box_series", "serialization", "Use a local box count per record and enter parts per box, or supply complete rows numbered from 1 for each record.");
            prompt(
                b,
                vec![
                    ("parts", "Parts for this box"),
                    (&current, "Box number (reset per record)"),
                    (&total, "Boxes in this record"),
                ],
            );
        } else if self.counter.is_some() {
            require(self.scripted)?;
            b.migration_blocker(
                EXTERNAL_MERGE,
                "serialization",
                "Map serialIndex and serialCount.",
            );
            b.warn("btw_job_series", "serialization", "Enter a local job count or supply complete rows numbered from 1 through the job total. No continuing counter is used.");
            prompt(
                b,
                vec![
                    ("serialIndex", "Label number"),
                    ("serialCount", "Labels in job"),
                ],
            );
        }
        Ok(())
    }
}

fn source_id(mut r: Reader<'_>) -> Result<[u8; 16]> {
    r.take(51)?;
    r.take(16)?.try_into().map_err(|_| invalid())
}

pub(super) fn frequency(options: &[u8], id: [u8; 16], expected: u32) -> Result<()> {
    let mut matches = options.windows(16).enumerate().filter(|(_, w)| *w == id);
    let offset = matches.next().ok_or_else(invalid)?.0;
    require(matches.next().is_none())?;
    let mut r = Reader(&options[offset + 16..]);
    r.take(9)?;
    require(r.dword()? == expected && r.dword()? == 1)
}

fn integer() -> Variable {
    Variable {
        kind: ValueType::Integer,
        default: None,
    }
}

fn field(b: &mut Builder, key: &str, var: Variable) -> Result<Expr> {
    require(b.template.variables.insert(key.into(), var).is_none())?;
    Ok(Expr::Field(key.into()))
}

pub(super) fn prompt(b: &mut Builder, fields: Vec<(&str, &str)>) {
    b.template.operator_form = Some(OperatorForm {
        title: "Label data".into(),
        fields: fields
            .into_iter()
            .map(|(variable, label)| FormField {
                variable: variable.into(),
                label: label.into(),
            })
            .collect(),
    });
}

// Recognize only a direct job-count read in both active callbacks. No script
// interpreter, evaluation, or reuse of the saved preview count.
pub(super) fn serial_total(r: &mut Reader<'_>, tag: u16) -> Result<()> {
    require(r.word()? == 13)?;
    for name in [
        "OnFillList",
        "OnSerialize",
        "OnPrintEnd",
        "OnPrintStart",
        "OnScreenUpdate",
        "OnAutoSelectedEvent",
        "OnPrePrompt",
        "OnAutoSelectedExpression",
        "OnPrintCancel",
        "OnPostPrompt",
        "OnNewRecord",
        "Functions and Subs",
        "OnIdenticalCopies",
    ] {
        require(r.string()? == name && r.word()? == tag)?;
        let code = r.string()?;
        let expected = match name {
            "OnFillList" => "Value = \"Value 1\" + vbCr + \"Value 2\"",
            "OnAutoSelectedEvent" | "OnPostPrompt" => "Value = Format.NumberSerializedLabels",
            "OnAutoSelectedExpression" => "\"Sample Text\"",
            "OnPrintCancel" => "Call OnPrintEnd",
            _ => "",
        };
        let mut statements = code
            .split(['\r', '\n'])
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('\''));
        require(statements.next().unwrap_or("") == expected && statements.next().is_none())?;
        r.expect(&[255; 2])?;
    }
    r.expect(&[255; 2])?;
    require(
        r.string()? == "OnPostPrompt" && r.string()?.parse::<u32>().is_ok() && r.dword()? == 2,
    )?;
    r.expect(&[0; 5])
}
