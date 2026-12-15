use expr::Bindings;
use ir::{DateMask, Expr, Filter, Record, Schema, Value, ValueType, Variable};

#[test]
fn check_character_covers_the_full_concatenation() {
    let record = Record::new();
    let schema = Schema::new();
    let bindings = Bindings::new(&schema, &record).unwrap();
    let check = |input| {
        bindings.evaluate(&Expr::Format {
            input: Box::new(input),
            filters: vec![Filter::Mod43CheckDigit],
        })
    };
    assert_eq!(
        check(Expr::Concat(vec![
            Expr::Literal("+".into()),
            Expr::Literal("ABC123".into())
        ]))
        .unwrap(),
        "+ABC123."
    );
    for invalid in ["", "abc", "A*"] {
        assert!(check(Expr::Literal(invalid.into())).is_err());
    }
}

#[test]
fn calendar_offsets_preserve_date_type_and_reject_impossible_dates() {
    let schema = Schema::from([(
        "start".into(),
        Variable {
            kind: ValueType::Date,
            default: None,
        },
    )]);
    let calculate = |date: &str, years, mask| {
        let record = Record::from([("start".into(), Value::Date(date.into()))]);
        Bindings::new(&schema, &record)
            .unwrap()
            .evaluate(&Expr::Format {
                input: Box::new(Expr::Field("start".into())),
                filters: vec![Filter::AddYears { years }, Filter::DateMask { mask }],
            })
    };
    assert_eq!(
        calculate("2025-04-23", 3, DateMask::YearDayMonth).unwrap(),
        "2028-23-04"
    );
    assert_eq!(
        calculate("2024-02-29", 4, DateMask::Compact).unwrap(),
        "20280229"
    );
    for years in [1, -2024, i32::MAX, i32::MIN] {
        assert!(calculate("2024-02-29", years, DateMask::Iso).is_err());
    }
}
