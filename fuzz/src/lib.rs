// SPDX-License-Identifier: MIT OR Apache-2.0

//! The fuzz target bodies of the Rust twin. They mirror the Go targets in
//! `table/fuzz_test.go`: the same names, input layouts, properties and
//! outcomes (see `fuzz/README.md`). The libFuzzer binaries
//! (`fuzz_targets/`), the stable replay (`tests/replay.rs`) and the outcome
//! driver of the differential (`src/bin/outcomes.rs`) call these functions.
//!
//! A target returns its outcome, a one-line summary of what the library did
//! with the input, or the property it broke. A failure text never contains
//! input bytes.

#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Cursor;
use std::sync::atomic::AtomicBool;
use std::sync::OnceLock;

use tableprims::binary64::{decimal_facts, integer_facts, Facts};
use tableprims::documents::{parse_policy, parse_schema, ExactNumberPolicy, Limits, Policy};
use tableprims::exact::{Decimal, DecimalType, ExactError, Integer, RoundingMode};
use tableprims::json::{parse_document, Json};
use tableprims::ndjson::{Cell, ReadError, RowReader};
use tableprims::table::{Column, LogicalType, Scalar, Schema, Value};
use tableprims::temporal::{Date, FractionPrecision, LocalTimestamp, OffsetTimestamp};

/// The outcome of one input, or the property it broke.
pub type Outcome = Result<String, &'static str>;

/// A fuzz target body.
pub type Target = fn(&[u8]) -> Outcome;

/// Every target, by name.
pub const TARGETS: [(&str, Target); 4] = [
    ("values", values),
    ("quantize", quantize),
    ("documents", documents),
    ("rows", rows),
];

/// Runs a target body and panics on a property failure, as a libFuzzer
/// target must.
pub fn check(target: Target, data: &[u8]) {
    if let Err(failure) = target(data) {
        panic!("property: {failure}");
    }
}

/// Line limit of the rows target, small enough that the limit can be
/// reached. The policies of the rows target set the same limit.
pub const MAX_LINE: usize = 4096;

/// The order in which a selector byte names a rounding mode: the order of
/// the standard's `rounding_modes`.
const ROUNDING: [RoundingMode; 5] = [
    RoundingMode::HalfEven,
    RoundingMode::HalfAwayFromZero,
    RoundingMode::TowardZero,
    RoundingMode::TowardPositive,
    RoundingMode::TowardNegative,
];

// The schemas and policies the targets embed. table/fuzz_test.go holds the
// same text.

/// The all-types table-schema fixture of the standard.
pub const ALL_TYPES: &str = concat!(
    r#"{"format":"tabular-exchange.schema/0","columns":["#,
    r#"{"id":"invoice","label":"Invoice","type":"string","nullable":false},"#,
    r#"{"id":"qty","label":"Qty","type":"integer","nullable":false},"#,
    r#"{"id":"amount","label":"Amount","type":"decimal","precision":12,"scale":4,"nullable":true},"#,
    r#"{"id":"paid","label":"Paid","type":"boolean","nullable":true},"#,
    r#"{"id":"day","label":"","type":"date","nullable":true},"#,
    r#"{"id":"seen","label":"Seen","type":"local-timestamp","fraction":3,"nullable":true},"#,
    r#"{"id":"sent","label":"Seen","type":"offset-timestamp","fraction":0,"nullable":true}]}"#,
);

/// The two schemas of the standard's row vectors.
pub const ROWS_SCHEMA: &str = concat!(
    r#"{"format":"tabular-exchange.schema/0","columns":["#,
    r#"{"id":"id","label":"Id","type":"string","nullable":false},"#,
    r#"{"id":"qty","label":"Qty","type":"integer","nullable":true}]}"#,
);
pub const ROWS_ALT_SCHEMA: &str = concat!(
    r#"{"format":"tabular-exchange.schema/0","columns":["#,
    r#"{"id":"seen","label":"Seen","type":"local-timestamp","fraction":0,"nullable":false},"#,
    r#"{"id":"sent","label":"Sent","type":"offset-timestamp","fraction":0,"nullable":true}]}"#,
);

/// A decimal column for each rounding mode, one that can overflow when
/// padded and one whose scale is lowered to zero.
pub const QUANTIZE_SCHEMA: &str = concat!(
    r#"{"format":"tabular-exchange.schema/0","columns":["#,
    r#"{"id":"a","label":"A","type":"decimal","precision":10,"scale":4,"nullable":true},"#,
    r#"{"id":"b","label":"B","type":"decimal","precision":38,"scale":0,"nullable":false},"#,
    r#"{"id":"c","label":"C","type":"decimal","precision":5,"scale":3,"nullable":false},"#,
    r#"{"id":"d","label":"D","type":"decimal","precision":3,"scale":0,"nullable":true},"#,
    r#"{"id":"e","label":"E","type":"decimal","precision":6,"scale":6,"nullable":false}]}"#,
);

pub const BASE_POLICY: &str = concat!(
    r#"{"format":"tabular-exchange.policy/0","exact_numbers":"text-always","#,
    r#""extensions":{"tableprims":{"sheet":"Data","limits":{"max_line_bytes":4096}}}}"#,
);

pub const QUANTIZE_POLICY: &str = concat!(
    r#"{"format":"tabular-exchange.policy/0","exact_numbers":"text-always","quantize":["#,
    r#"{"column":"a","scale":2,"rounding":"half-even"},"#,
    r#"{"column":"b","scale":0,"rounding":"half-away-from-zero"},"#,
    r#"{"column":"c","scale":1,"rounding":"toward-negative"},"#,
    r#"{"column":"d","scale":2,"rounding":"toward-zero"},"#,
    r#"{"column":"e","scale":0,"rounding":"toward-positive"}],"#,
    r#""extensions":{"tableprims":{"sheet":"Data","limits":{"max_line_bytes":4096}}}}"#,
);

/// What `QUANTIZE_POLICY` asks for, column by column, written out here so
/// that the plan the library builds from the policy is checked, not
/// trusted.
const QUANTIZE_TARGETS: [(&str, u8, RoundingMode); 5] = [
    ("a", 2, RoundingMode::HalfEven),
    ("b", 0, RoundingMode::HalfAwayFromZero),
    ("c", 1, RoundingMode::TowardNegative),
    ("d", 2, RoundingMode::TowardZero),
    ("e", 0, RoundingMode::TowardPositive),
];

/// The schema and policy a rows input's selector byte names.
const ROW_CASES: [(&str, &str); 4] = [
    (ROWS_SCHEMA, BASE_POLICY),
    (ROWS_ALT_SCHEMA, BASE_POLICY),
    (ALL_TYPES, BASE_POLICY),
    (QUANTIZE_SCHEMA, QUANTIZE_POLICY),
];

/// Rules of the XLSX write profile that are not rules of the standard and
/// that a scan of rows can report (docs/xlsx-write.md), with their category.
const PROFILE_ROW_RULES: [(&str, &str); 3] = [
    ("cell-too-long", "resource-limit"),
    ("too-many-rows", "resource-limit"),
    ("too-many-empty-ranges", "resource-limit"),
];

/// Each rule the standard registers, with its category, read from the
/// vendored contract.
fn rules() -> &'static HashMap<String, String> {
    static RULES: OnceLock<HashMap<String, String>> = OnceLock::new();
    RULES.get_or_init(|| {
        let text = include_str!(
            "../../third_party/crucible/v0.5.1/config/data/tabular-exchange/v0.1.0/contract.json"
        );
        let contract = parse_document(text, 64).expect("the vendored contract is JSON");
        let mut rules = HashMap::new();
        for rule in member(&contract, "rules")
            .and_then(array)
            .expect("contract rules")
        {
            let name = member(rule, "rule").and_then(string).expect("rule name");
            let category = member(rule, "category")
                .and_then(string)
                .expect("rule category");
            rules.insert(name.to_owned(), category.to_owned());
        }
        assert!(!rules.is_empty(), "the contract registers rules");
        rules
    })
}

fn member<'a>(json: &'a Json, name: &str) -> Option<&'a Json> {
    match json {
        Json::Object(members) => members.iter().find(|(key, _)| key == name).map(|(_, v)| v),
        _ => None,
    }
}

fn array(json: &Json) -> Option<&[Json]> {
    match json {
        Json::Array(items) => Some(items),
        _ => None,
    }
}

fn string(json: &Json) -> Option<&str> {
    match json {
        Json::String(text) => Some(text),
        _ => None,
    }
}

fn bit(flag: bool) -> &'static str {
    if flag {
        "1"
    } else {
        "0"
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn rounding_name(mode: RoundingMode) -> &'static str {
    match mode {
        RoundingMode::HalfEven => "half-even",
        RoundingMode::HalfAwayFromZero => "half-away-from-zero",
        RoundingMode::TowardZero => "toward-zero",
        RoundingMode::TowardPositive => "toward-positive",
        RoundingMode::TowardNegative => "toward-negative",
        _ => "rounding(?)",
    }
}

// --- values ---------------------------------------------------------------

/// Byte 0 picks the kind (integer, decimal, date, local-timestamp,
/// offset-timestamp), byte 1 the precision less one, byte 2 the scale or the
/// fraction digits; the rest is the text. An accepted value's canonical text
/// is the text it was read from; a decimal keeps its declared scale and
/// precision; the binary64 facts of an exact number are finite and carry its
/// sign.
pub fn values(data: &[u8]) -> Outcome {
    let [kind, precision, scale, rest @ ..] = data else {
        return Ok("short".into());
    };
    let precision = 1 + precision % 38;
    let Ok(text) = std::str::from_utf8(rest) else {
        return Ok("skip".into());
    };
    let accepted: Option<(String, Option<(Facts, i8)>)> = match kind % 5 {
        0 => Integer::parse(text).ok().map(|v| {
            let sign = v.value().signum() as i8;
            (v.to_string(), Some((integer_facts(v), sign)))
        }),
        1 => {
            let declared = DecimalType::new(precision, scale % (precision + 1))
                .map_err(|_| "decimal type in bounds refused")?;
            match Decimal::parse(text, declared) {
                Ok(d) => {
                    if d.scale() != declared.scale() {
                        return Err("decimal scale differs from the declared scale");
                    }
                    if d.significant_digits() > declared.precision() {
                        return Err("decimal has more digits than the declared precision");
                    }
                    let sign = d.coefficient().signum() as i8;
                    Some((d.to_string(), Some((decimal_facts(d), sign))))
                }
                Err(_) => None,
            }
        }
        2 => Date::parse(text).ok().map(|v| (v.to_string(), None)),
        k => {
            let fraction = FractionPrecision::new(scale % 10)
                .map_err(|_| "fraction precision in bounds refused")?;
            if k == 3 {
                LocalTimestamp::parse(text, fraction)
                    .ok()
                    .map(|v| (v.to_string(), None))
            } else {
                match OffsetTimestamp::parse(text, fraction) {
                    Ok(v) => {
                        if !(-1439..=1439).contains(&v.offset().total_minutes()) {
                            return Err("offset outside the bounds");
                        }
                        Some((v.to_string(), None))
                    }
                    Err(_) => None,
                }
            }
        }
    };
    let Some((canonical, facts)) = accepted else {
        return Ok("refuse".into());
    };
    if canonical != text {
        return Err("accepted text is not its canonical text");
    }
    let Some((facts, sign)) = facts else {
        return Ok(format!("accept|{text}"));
    };
    let value = facts.value();
    if !value.is_finite() {
        return Err("binary64 value is not finite");
    }
    match sign {
        0 if value.to_bits() != 0 => return Err("binary64 of zero is not positive zero"),
        1 if value <= 0.0 => return Err("binary64 value has the wrong sign"),
        -1 if value >= 0.0 => return Err("binary64 value has the wrong sign"),
        _ => {}
    }
    Ok(format!(
        "accept|{text}|{:016x}|{}|{}",
        value.to_bits(),
        bit(facts.is_exact()),
        bit(facts.round_trips())
    ))
}

// --- quantize -------------------------------------------------------------

/// Byte 0 is the precision less one, byte 1 the declared scale, byte 2 the
/// target scale, byte 3 the rounding mode; the rest is the text. The
/// expected result is computed here from the truncated quotient and the
/// remainder, independently of the library's rounding.
pub fn quantize(data: &[u8]) -> Outcome {
    let [precision, scale, target, mode, rest @ ..] = data else {
        return Ok("short".into());
    };
    let precision = 1 + precision % 38;
    let (scale, target) = (scale % (precision + 1), target % (precision + 1));
    let mode = ROUNDING[usize::from(*mode) % ROUNDING.len()];
    let Ok(text) = std::str::from_utf8(rest) else {
        return Ok("skip".into());
    };
    let (Ok(declared), Ok(wanted)) = (
        DecimalType::new(precision, scale),
        DecimalType::new(precision, target),
    ) else {
        return Err("decimal type in bounds refused");
    };
    let Ok(d) = Decimal::parse(text, declared) else {
        return Ok("refuse-parse".into());
    };
    let (expected, changed) = round_oracle(d.coefficient(), scale, target, mode, precision);
    match d.quantize(wanted, mode) {
        Err(error) => {
            if error != ExactError::PrecisionExceeded {
                return Err("quantize refused under a rule other than quantize-overflow");
            }
            if expected.is_some() {
                return Err("quantize refused a result that fits the precision");
            }
            Ok("refuse-quantize".into())
        }
        Ok(q) => {
            let Some(expected) = expected else {
                return Err("quantize accepted a result with too many digits");
            };
            if q.value.scale() != target {
                return Err("result scale is not the target scale");
            }
            if q.value.coefficient() != expected {
                return Err("result is not the value the rounding mode selects");
            }
            if q.value_changed != changed {
                return Err("value_changed is wrong");
            }
            if q.scale_changed != (scale != target) {
                return Err("scale_changed is wrong");
            }
            match q.value.quantize(wanted, mode) {
                Ok(again)
                    if again.value == q.value && !again.value_changed && !again.scale_changed => {}
                _ => return Err("quantizing the result again changed it"),
            }
            Ok(format!(
                "accept|{}|{}|{}",
                q.value,
                bit(q.value_changed),
                bit(q.scale_changed)
            ))
        }
    }
}

/// Whether `TABLEPRIMS_FUZZ_SELF_TEST=1` asks the oracle to report the
/// wrong `value_changed`, so that a control can see the replay fail
/// (scripts/fuzz-replay.test.sh).
fn self_test() -> bool {
    static SELF_TEST: OnceLock<bool> = OnceLock::new();
    *SELF_TEST.get_or_init(|| std::env::var("TABLEPRIMS_FUZZ_SELF_TEST").as_deref() == Ok("1"))
}

/// The coefficient at the target scale that `mode` selects, or `None` when
/// it has more than `precision` digits, and whether the value changed.
fn round_oracle(
    c: i128,
    scale: u8,
    target: u8,
    mode: RoundingMode,
    precision: u8,
) -> (Option<i128>, bool) {
    let (pick, changed) = select_rounding(c, scale, target, mode, precision);
    (pick, changed != self_test())
}

fn select_rounding(
    c: i128,
    scale: u8,
    target: u8,
    mode: RoundingMode,
    precision: u8,
) -> (Option<i128>, bool) {
    if target >= scale {
        let pad = target - scale;
        if c != 0 && digits(c) + pad > precision {
            return (None, false);
        }
        // At most 38 digits, so the product is in range.
        return (Some(c * 10_i128.pow(u32::from(pad))), false);
    }
    let divisor = 10_i128.pow(u32::from(scale - target));
    let (q, r) = (c / divisor, c % divisor);
    if r == 0 {
        return (Some(q), false);
    }
    let away = q + r.signum();
    let magnitude = r.abs();
    // The remainder against half the divisor, without doubling it.
    let half = magnitude.cmp(&(divisor - magnitude));
    let up = match mode {
        RoundingMode::TowardPositive => r > 0,
        RoundingMode::TowardNegative => r < 0,
        RoundingMode::HalfAwayFromZero => half != Ordering::Less,
        RoundingMode::HalfEven => {
            half == Ordering::Greater || (half == Ordering::Equal && q % 2 != 0)
        }
        _ => false, // toward-zero
    };
    let pick = if up { away } else { q };
    if pick != 0 && digits(pick) > precision {
        return (None, true);
    }
    (Some(pick), true)
}

/// Number of significant digits of |c|; zero has none.
fn digits(c: i128) -> u8 {
    if c == 0 {
        return 0;
    }
    c.unsigned_abs().to_string().len() as u8
}

// --- documents ------------------------------------------------------------

/// Byte 0 picks a table schema (even) or a conversion policy (odd); the rest
/// is the document. A policy is planned against the all-types schema. Bytes
/// that are not UTF-8 are refused, as a document reader of the standard
/// refuses them.
pub fn documents(data: &[u8]) -> Outcome {
    let [selector, rest @ ..] = data else {
        return Ok("short".into());
    };
    let Ok(text) = std::str::from_utf8(rest) else {
        return Ok("refuse".into());
    };
    if selector % 2 == 0 {
        match parse_schema(text) {
            Ok(schema) => schema_outcome(&schema),
            Err(_) => Ok("refuse".into()),
        }
    } else {
        match parse_policy(text) {
            Ok(policy) => policy_outcome(&policy),
            Err(_) => Ok("refuse".into()),
        }
    }
}

fn type_spelling(ty: LogicalType) -> String {
    match ty {
        LogicalType::Boolean => "boolean".into(),
        LogicalType::String => "string".into(),
        LogicalType::Integer => "integer".into(),
        LogicalType::Decimal(d) => format!("decimal({},{})", d.precision(), d.scale()),
        LogicalType::Date => "date".into(),
        LogicalType::LocalTimestamp(f) => format!("local-timestamp({})", f.digits()),
        LogicalType::OffsetTimestamp(f) => format!("offset-timestamp({})", f.digits()),
        _ => "type(?)".into(),
    }
}

fn schema_outcome(schema: &Schema) -> Outcome {
    let columns = schema.columns();
    if columns.is_empty() {
        return Err("accepted schema has no columns");
    }
    let mut seen = HashSet::new();
    let mut spelled = Vec::with_capacity(columns.len());
    for column in columns {
        if !seen.insert(column.id()) {
            return Err("accepted schema repeats a column identifier");
        }
        spelled.push(format!(
            "{},{},{},{}",
            hex(column.id().as_bytes()),
            hex(column.label().as_bytes()),
            type_spelling(column.logical_type()),
            bit(column.nullable())
        ));
    }
    let base = parse_policy(BASE_POLICY).map_err(|_| "embedded base policy refused")?;
    if base.quantize_plan(schema).is_err() {
        return Err("accepted schema does not plan with a policy that quantizes nothing");
    }
    Ok(format!("schema|{}|{}", columns.len(), spelled.join(";")))
}

fn policy_outcome(policy: &Policy) -> Outcome {
    let exact = match policy.exact_numbers() {
        ExactNumberPolicy::RequireExact => "require-exact",
        ExactNumberPolicy::TextIfNeeded => "text-if-needed",
        ExactNumberPolicy::TextAlways => "text-always",
        _ => "exact-numbers(?)",
    };
    let sheet = policy
        .sheet()
        .map_or_else(|| "-".to_owned(), |s| hex(s.as_bytes()));
    let limit = |l: Option<u64>| l.map_or_else(|| "-".to_owned(), |v| v.to_string());
    let Limits {
        max_rows,
        max_line_bytes,
        max_empty_ranges,
        ..
    } = policy.limits();
    let mut columns = HashSet::new();
    let mut quantize = Vec::with_capacity(policy.quantize().len());
    for q in policy.quantize() {
        if !columns.insert(q.column()) {
            return Err("accepted policy quantizes a column twice");
        }
        quantize.push(format!(
            "{},{},{}",
            hex(q.column().as_bytes()),
            q.scale(),
            rounding_name(q.rounding())
        ));
    }
    let schema = parse_schema(ALL_TYPES).map_err(|_| "embedded all-types schema refused")?;
    let plan = if policy.quantize_plan(&schema).is_ok() {
        "plan-ok"
    } else {
        "plan-refuse"
    };
    Ok(format!(
        "policy|{exact}|{sheet}|{},{},{}|{}|{plan}",
        limit(max_rows),
        limit(max_line_bytes),
        limit(max_empty_ranges),
        quantize.join(";")
    ))
}

// --- rows -----------------------------------------------------------------

/// Where the core read of rows stopped.
enum Stop {
    End(u64),
    Refused(Option<u64>, Option<String>),
}

/// Byte 0 picks the schema and policy; the rest is the rows. The rows are
/// read with the library's row reader and schema check, and quantized as the
/// policy asks, which is what the Go package's row reader does in one step.
/// The same bytes are then scanned by the XLSX write plan, which must stop
/// where the core read stopped, apart from the profile's own limits.
pub fn rows(data: &[u8]) -> Outcome {
    let [selector, rest @ ..] = data else {
        return Ok("short".into());
    };
    let (schema_text, policy_text) = ROW_CASES[usize::from(*selector) % ROW_CASES.len()];
    let (Ok(schema), Ok(policy)) = (parse_schema(schema_text), parse_policy(policy_text)) else {
        return Err("embedded schema or policy refused");
    };
    let targets = policy
        .quantize_plan(&schema)
        .map_err(|_| "embedded schema and policy do not plan")?;
    plan_as_written(&schema, &targets, policy_text == QUANTIZE_POLICY)?;
    let (outcome, stop) = core_rows(&schema, &targets, rest)?;
    compare_scan(&schema, &policy, rest, &stop)?;
    Ok(outcome)
}

/// Compares the quantize plan with what the policy asks for:
/// `QUANTIZE_TARGETS` for the quantize policy, nothing for the others.
fn plan_as_written(
    schema: &Schema,
    targets: &[Option<(DecimalType, RoundingMode)>],
    quantize_policy: bool,
) -> Result<(), &'static str> {
    if targets.len() != schema.columns().len() {
        return Err("the plan does not have one entry per column");
    }
    for (column, target) in schema.columns().iter().zip(targets) {
        let asked = QUANTIZE_TARGETS
            .iter()
            .find(|(id, _, _)| quantize_policy && *id == column.id());
        match (target, asked) {
            (None, None) => {}
            (Some((wanted, mode)), Some(&(_, scale, want_mode))) => {
                let LogicalType::Decimal(declared) = column.logical_type() else {
                    return Err("the plan quantizes a column that is not a decimal");
                };
                if wanted.scale() != scale
                    || *mode != want_mode
                    || wanted.precision() != declared.precision()
                {
                    return Err("the plan's target differs from the policy");
                }
            }
            _ => return Err("the plan quantizes a column the policy does not, or not one it does"),
        }
    }
    Ok(())
}

fn core_rows(
    schema: &Schema,
    targets: &[Option<(DecimalType, RoundingMode)>],
    input: &[u8],
) -> Result<(String, Stop), &'static str> {
    let columns = schema.columns();
    let mut out = String::new();
    let mut count = 0_u64;
    let refused = |out: &mut String, row: Option<u64>, column: Option<&str>| {
        let at = row.map_or_else(|| "-".to_owned(), |r| r.to_string());
        let col = column.map_or_else(|| "-".to_owned(), |c| hex(c.as_bytes()));
        let _ = write!(out, "refuse {at} {col}");
        Stop::Refused(row, column.map(str::to_owned))
    };
    let mut reader = RowReader::new(Cursor::new(input), MAX_LINE);
    while let Some(item) = reader.next() {
        let (row, cells): (u64, Vec<Cell>) = match item {
            Ok(item) => item,
            Err(error) => {
                let row = match error {
                    ReadError::ByteOrderMark => None,
                    ReadError::InvalidUtf8 { row }
                    | ReadError::LineTooLong { row }
                    | ReadError::Line { row, .. } => Some(row),
                    _ => return Err("row reader failed on an in-memory input"),
                };
                if row.is_some_and(|r| r != count) {
                    return Err("refusal is not located at the row after the last one returned");
                }
                if reader.next().is_some() {
                    return Err("reader returned more after a refusal");
                }
                let stop = refused(&mut out, row, None);
                return Ok((out, stop));
            }
        };
        if row != count {
            return Err("rows are not numbered in order from zero");
        }
        let scalars: Vec<Scalar<'_>> = cells.iter().map(Cell::as_scalar).collect();
        let values = match schema.check_row(row, &scalars) {
            Ok(values) => values,
            Err(error) => {
                if error.row() != count {
                    return Err("refusal is not located at the row after the last one returned");
                }
                if let Some(column) = error.column() {
                    if !columns.iter().any(|c| c.id() == column) {
                        return Err("refusal names a column the schema does not have");
                    }
                }
                let stop = refused(&mut out, Some(row), error.column());
                return Ok((out, stop));
            }
        };
        if values.len() != columns.len() {
            return Err("row does not have one value per column");
        }
        let mut spelled = Vec::with_capacity(values.len());
        for (at, value) in values.into_iter().enumerate() {
            match cell_of(value, &columns[at], targets[at])? {
                Ok(cell) => spelled.push(cell),
                Err(()) => {
                    let stop = refused(&mut out, Some(row), Some(columns[at].id()));
                    return Ok((out, stop));
                }
            }
        }
        let _ = write!(out, "r{count}:{} ", spelled.join(","));
        count += 1;
    }
    let _ = write!(out, "end {count}");
    Ok((out, Stop::End(count)))
}

/// Checks one value against its column, quantizes it when the plan says
/// so, and spells it for the outcome. The inner error is a quantize
/// overflow, which refuses the cell.
fn cell_of(
    value: Value,
    column: &Column,
    target: Option<(DecimalType, RoundingMode)>,
) -> Result<Result<String, ()>, &'static str> {
    let ty = column.logical_type();
    let mismatch = "value type differs from the column type";
    let not_canonical = "value is not canonical text of its type";
    let spelled = match value {
        Value::Null => {
            if !column.nullable() {
                return Err("null in a column that does not accept it");
            }
            "n".to_owned()
        }
        Value::Boolean(flag) => {
            if ty != LogicalType::Boolean {
                return Err(mismatch);
            }
            format!("b{flag}")
        }
        Value::String(text) => {
            if ty != LogicalType::String {
                return Err(mismatch);
            }
            format!("s{}", hex(text.as_bytes()))
        }
        Value::Integer(v) => {
            if ty != LogicalType::Integer {
                return Err(mismatch);
            }
            let text = v.to_string();
            if Integer::parse(&text).map(|w| w.to_string()).as_deref() != Ok(text.as_str()) {
                return Err(not_canonical);
            }
            format!("i{text}")
        }
        Value::Decimal(v) => {
            let LogicalType::Decimal(declared) = ty else {
                return Err(mismatch);
            };
            let (v, change) = match target {
                Some((wanted, mode)) => {
                    let (expected, changed) = round_oracle(
                        v.coefficient(),
                        v.scale(),
                        wanted.scale(),
                        mode,
                        wanted.precision(),
                    );
                    match (v.quantize(wanted, mode), expected) {
                        (Ok(q), Some(expected)) => {
                            if q.value.coefficient() != expected {
                                return Err(
                                    "a quantized cell is not the value the rounding mode selects",
                                );
                            }
                            if q.value_changed != changed {
                                return Err("a quantized cell's value_changed is wrong");
                            }
                            if q.scale_changed != (v.scale() != wanted.scale()) {
                                return Err("a quantized cell's scale_changed is wrong");
                            }
                            (
                                q.value,
                                u8::from(q.value_changed) | (u8::from(q.scale_changed) << 1),
                            )
                        }
                        (Err(_), None) => return Ok(Err(())),
                        (Ok(_), None) => {
                            return Err("a quantized cell has more digits than the precision")
                        }
                        (Err(_), Some(_)) => {
                            return Err("quantize-overflow refused a value that fits the precision")
                        }
                    }
                }
                None => (v, 0),
            };
            let want = target.map_or(declared, |(wanted, _)| wanted);
            if v.scale() != want.scale() {
                return Err("decimal is not at the planned scale");
            }
            let text = v.to_string();
            if Decimal::parse(&text, want)
                .map(|w| w.to_string())
                .as_deref()
                != Ok(text.as_str())
            {
                return Err(not_canonical);
            }
            if change == 0 {
                format!("d{text}")
            } else {
                format!("d{text}~{change}")
            }
        }
        Value::Date(v) => {
            if ty != LogicalType::Date {
                return Err(mismatch);
            }
            let text = v.to_string();
            if Date::parse(&text).map(|w| w.to_string()).as_deref() != Ok(text.as_str()) {
                return Err(not_canonical);
            }
            format!("D{text}")
        }
        Value::LocalTimestamp(v) => {
            let LogicalType::LocalTimestamp(f) = ty else {
                return Err(mismatch);
            };
            let text = v.to_string();
            if LocalTimestamp::parse(&text, f)
                .map(|w| w.to_string())
                .as_deref()
                != Ok(text.as_str())
            {
                return Err(not_canonical);
            }
            format!("L{text}")
        }
        Value::OffsetTimestamp(v) => {
            let LogicalType::OffsetTimestamp(f) = ty else {
                return Err(mismatch);
            };
            let text = v.to_string();
            if OffsetTimestamp::parse(&text, f)
                .map(|w| w.to_string())
                .as_deref()
                != Ok(text.as_str())
            {
                return Err(not_canonical);
            }
            format!("O{text}")
        }
        _ => return Err("value of an unknown type"),
    };
    Ok(Ok(spelled))
}

/// The XLSX write plan scans the same rows. It must refuse what the core
/// refused, at the same row and column, with a registered rule; beyond that
/// it may refuse only under the profile's own row limits, no later than the
/// core stopped.
fn compare_scan(
    schema: &Schema,
    policy: &Policy,
    input: &[u8],
    stop: &Stop,
) -> Result<(), &'static str> {
    let plan = tableprims_xlsx::Plan::new(schema, policy)
        .map_err(|_| "embedded schema and policy do not plan for the workbook")?;
    let scan = plan.scan(Cursor::new(input), &AtomicBool::new(false));
    match (stop, scan) {
        (Stop::End(count), Ok(scan)) => {
            if scan.rows() != *count {
                return Err("workbook scan counted other rows than the core read");
            }
        }
        (Stop::Refused(..), Ok(_)) => return Err("workbook scan accepted rows the core refused"),
        (stop, Err(error)) => {
            let (rule, category) = (error.rule(), error.category().as_str());
            let profile = PROFILE_ROW_RULES
                .iter()
                .any(|&(r, c)| r == rule && c == category);
            if !profile && rules().get(rule).map(String::as_str) != Some(category) {
                return Err("workbook scan refused under a rule that is not registered");
            }
            match stop {
                Stop::End(count) => {
                    if !profile || error.row().is_none_or(|r| r >= *count) {
                        return Err("workbook scan refused rows the core accepted");
                    }
                }
                Stop::Refused(row, column) => {
                    if profile {
                        if error.row().is_none()
                            || row.is_none_or(|r| error.row().is_some_and(|e| e > r))
                        {
                            return Err("workbook scan stopped after the core refused");
                        }
                    } else if error.row() != *row || error.column() != column.as_deref() {
                        return Err("workbook scan refused at another location than the core");
                    }
                }
            }
        }
    }
    Ok(())
}
