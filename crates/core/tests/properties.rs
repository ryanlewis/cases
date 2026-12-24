//! Properties of the core's readers, over text made at random: a record
//! reads as plain `serde_json` and a table of its fields say, and an id and
//! a time read back as what they show.
#![allow(
    clippy::unwrap_used,
    reason = "a test panics to fail; clippy exempts #[test] functions but not the helpers here"
)]

use std::collections::HashSet;
use std::fmt::Write as _;

use cases_core::{Category, EventType, Key, Record, Time};
use cases_vectors::fuzz::{Rng, mutate, run};
use serde_json::{Map, Value, json};

/// What a field holds.
#[derive(Clone, Copy)]
enum Type {
    Text,
    Flag,
    /// A flag kept at `false` too, as an amend's `landed` is.
    Set,
    Whole,
    Count,
    Time,
    List(&'static Type),
    Object(&'static [(&'static str, Type)]),
}

use Type::{Count, Flag, List, Object, Set, Text, Whole};

const ACTOR: Type = Object(&[("id", Text)]);
const TEXTS: Type = List(&Text);
const ROWS: Type = List(&Object(&[
    ("id", Text),
    ("label", Text),
    ("script", Text),
    ("link", Text),
    ("note", Text),
    ("by", Text),
]));
const VERDICTS: Type = List(&Object(&[("id", Text), ("verdict", Text), ("note", Text)]));

/// Each event's record.
const RECORDS: [(EventType, Type); 9] = [
    (
        EventType::Open,
        Object(&[
            ("kind", Text),
            ("urgency", Text),
            ("title", Text),
            ("body", Text),
            ("options", TEXTS),
            ("recommend", Whole),
            ("rows", ROWS),
            ("landed", Flag),
            ("left_out", TEXTS),
            ("links", TEXTS),
            ("labels", TEXTS),
            ("worker", Text),
            ("brief", Text),
            ("context", Text),
            ("for", Text),
            ("re", Text),
            ("actor", ACTOR),
            ("opened_at", Type::Time),
        ]),
    ),
    (
        EventType::Amend,
        Object(&[
            ("title", Text),
            ("body", Text),
            ("options", TEXTS),
            ("recommend", Whole),
            ("rows", ROWS),
            ("landed", Set),
            ("left_out", TEXTS),
            ("links", TEXTS),
            ("drop_links", TEXTS),
            ("labels", TEXTS),
            ("context", Text),
            ("reopen", Flag),
            ("actor", ACTOR),
            ("amended_at", Type::Time),
        ]),
    ),
    (
        EventType::Answer,
        Object(&[
            ("choice", Whole),
            ("other", Flag),
            ("rows", VERDICTS),
            ("signoff", Text),
            ("briefing", Text),
            ("file", List(&Whole)),
            ("text", Text),
            ("drop", Flag),
            ("ack", Flag),
            ("note", Text),
            ("amend_seq", Count),
            ("actor", ACTOR),
            ("answered_at", Type::Time),
        ]),
    ),
    (
        EventType::Pickup,
        Object(&[("by", Text), ("actor", ACTOR), ("picked_up_at", Type::Time)]),
    ),
    (
        EventType::Note,
        Object(&[
            ("body", Text),
            ("reopen", Flag),
            ("actor", ACTOR),
            ("noted_at", Type::Time),
        ]),
    ),
    (
        EventType::Close,
        Object(&[
            ("outcome", Text),
            ("links", TEXTS),
            ("expired", Flag),
            ("actor", ACTOR),
            ("closed_at", Type::Time),
        ]),
    ),
    (
        EventType::Withdraw,
        Object(&[
            ("reason", Text),
            ("actor", ACTOR),
            ("withdrawn_at", Type::Time),
        ]),
    ),
    (
        EventType::Park,
        Object(&[("note", Text), ("actor", ACTOR), ("parked_at", Type::Time)]),
    ),
    (
        EventType::Resume,
        Object(&[("actor", ACTOR), ("resumed_at", Type::Time)]),
    ),
];

impl Type {
    /// What `value` reads as, written as a record writes it, or `None` when
    /// it is not of the type.
    fn read(self, value: &Value) -> Option<Value> {
        match self {
            Text => value.is_string().then(|| value.clone()),
            Flag | Set => value.is_boolean().then(|| value.clone()),
            Whole => value.as_i64().map(Value::from),
            Count => value.as_i64().filter(|n| *n >= 0).map(Value::from),
            Type::Time => Some(json!(value.as_str()?.parse::<Time>().ok()?.to_string())),
            List(of) => value.as_array()?.iter().map(|v| of.read(v)).collect(),
            Object(fields) => {
                let given = value.as_object()?;
                let mut read = Map::new();
                for (name, of) in fields {
                    let Some(value) = given.get(*name) else {
                        continue;
                    };
                    let value = of.read(value)?;
                    // A field at its zero value is the field left out.
                    let zero = [json!(""), json!(0), json!(false), json!([])].contains(&value);
                    if !zero || matches!(of, Set) {
                        read.insert((*name).to_owned(), value);
                    }
                }
                Some(Value::Object(read))
            }
        }
    }
}

/// JSON made at random, as the pieces of its text: a number is a piece of
/// its own, and so is a string.
struct Json<'a> {
    rng: &'a mut Rng,
    pieces: Vec<String>,
    /// Whether an object in it gives a key twice.
    twice: bool,
}

const NUMBERS: [&str; 14] = [
    "0",
    "-0",
    "-0",
    "1",
    "7",
    "-1",
    "2.0",
    "-0.0",
    "-0e1",
    "1e-0",
    "9223372036854775807",
    "9223372036854775808",
    "-9223372036854775808",
    "99999999999999999999",
];

const TIMES: [&str; 5] = [
    "2026-09-16T22:15:41.605108Z",
    "2026-09-16t11:45:00+02:00",
    "0001-01-01T00:00:00Z",
    "2026-02-30T00:00:00Z",
    "2026-09-16T22:15:41.1234567899z",
];

impl Json<'_> {
    fn push(&mut self, piece: impl Into<String>) {
        self.pieces.push(piece.into());
        let space = self.rng.text(&["", "", "", " ", "\n", "\t\r"], 1);
        self.pieces.push(space);
    }

    /// `text` as a string, some of it escaped that need not be.
    fn string(&mut self, text: &str) {
        let mut piece = String::from("\"");
        for c in text.chars() {
            if c.is_ascii() && self.rng.one_in(6) || c < ' ' || matches!(c, '"' | '\\') {
                let _ = write!(piece, "\\u{:04x}", u32::from(c));
            } else {
                piece.push(c);
            }
        }
        piece.push('"');
        self.push(piece);
    }

    fn text(&mut self) {
        let text = self.rng.text(
            &["a", "\"", "\\", "-0", ",-0", ":", "{", " ", "\n", "é", "日"],
            5,
        );
        self.string(&text);
    }

    fn list(&mut self, most: usize, mut item: impl FnMut(&mut Self)) {
        self.push("[");
        for n in 0..self.rng.below(most + 1) {
            if n > 0 {
                self.push(",");
            }
            item(self);
        }
        self.push("]");
    }

    /// An object of some of `fields`, and some fields that are not.
    fn object(&mut self, fields: &[(&str, Type)], depth: usize) {
        self.push("{");
        let mut names = HashSet::new();
        for _ in 0..self.rng.below(6) {
            let known = !fields.is_empty() && !self.rng.one_in(6);
            let (name, of) = if known {
                let (name, of) = *self.rng.pick(fields);
                (name.to_owned(), Some(of))
            } else {
                (self.rng.text(&["a", "Kind", "-0", "é"], 2), None)
            };
            // A key is given twice once in a while.
            if names.contains(&name) {
                if !self.rng.one_in(8) {
                    continue;
                }
                self.twice = true;
            }
            if !names.is_empty() {
                self.push(",");
            }
            names.insert(name.clone());
            self.string(&name);
            self.push(":");
            match of {
                Some(of) if !self.rng.one_in(20) => self.value(of, depth),
                _ => self.any(depth),
            }
        }
        self.push("}");
    }

    /// A value of the type `of`.
    fn value(&mut self, of: Type, depth: usize) {
        match of {
            Text => self.text(),
            Flag | Set => {
                let flag = *self.rng.pick(&["true", "false"]);
                self.push(flag);
            }
            Whole | Count => {
                let number = *self.rng.pick(&NUMBERS[..5]);
                self.push(number);
            }
            Type::Time => {
                let time = *self.rng.pick(&TIMES[..3]);
                self.string(time);
            }
            List(of) => self.list(3, |json| json.value(*of, depth)),
            Object(fields) => self.object(fields, depth),
        }
    }

    /// Any value.
    fn any(&mut self, depth: usize) {
        match self.rng.below(if depth == 0 { 4 } else { 6 }) {
            0 => self.push("null"),
            1 => self.text(),
            2 => {
                let number = *self.rng.pick(&NUMBERS);
                self.push(number);
            }
            3 => {
                let time = *self.rng.pick(&TIMES);
                self.string(time);
            }
            4 => self.list(3, |json| json.any(depth - 1)),
            _ => self.object(&[], depth - 1),
        }
    }
}

/// Checks that `text` reads as the record of `event` that `plain`, its
/// value, holds, and says whether it reads.
fn check(event: EventType, fields: Type, text: &str, plain: Option<&Value>) -> bool {
    match (
        Record::read(event, text),
        plain.and_then(|v| fields.read(v)),
    ) {
        (Ok(record), Some(want)) => {
            assert_eq!(record.event(), event, "{text}");
            assert_eq!(serde_json::to_value(&record).unwrap(), want, "{text}");
            true
        }
        (Err(error), None) => {
            assert_eq!(error.category(), Category::Malformed, "{text}");
            false
        }
        (got, want) => panic!("{event:?} {text}: {got:?}, not {want:?}"),
    }
}

/// Whether a key of the JSON `text`, whose value is `plain`, may be given
/// twice, or a number in it is `-0`: what `plain` does not show.
fn hides(text: &str, plain: &Value) -> bool {
    fn keys(value: &Value) -> usize {
        match value {
            Value::Array(list) => list.iter().map(keys).sum(),
            Value::Object(object) => object.len() + object.values().map(keys).sum::<usize>(),
            _ => 0,
        }
    }
    // The text with its strings taken out.
    let (mut bare, mut string, mut escaped) = (String::new(), false, false);
    for c in text.chars() {
        if escaped {
            escaped = false;
        } else if string && c == '\\' {
            escaped = true;
        } else if c == '"' {
            string = !string;
        } else if !string {
            bare.push(c);
        }
    }
    bare.matches(':').count() != keys(plain)
        || bare
            .split(|c: char| c.is_whitespace() || "[]{},:".contains(c))
            .any(|token| token == "-0")
}

#[test]
fn a_record_reads_as_its_json_says() {
    run("a record reads as its JSON says", 4_000, |rng| {
        let (event, fields) = *rng.pick(&RECORDS);
        let mut json = Json {
            rng,
            pieces: Vec::new(),
            twice: false,
        };
        json.value(fields, 3);
        let Json { pieces, twice, .. } = json;
        let text = pieces.concat();
        // The integer -0 is 0, which plain serde_json does not say.
        let zeros: String = pieces
            .iter()
            .map(|piece| if piece == "-0" { "0" } else { piece })
            .collect();
        let plain: Value = serde_json::from_str(&zeros).unwrap();
        check(event, fields, &text, (!twice).then_some(&plain))
    });
}

#[test]
fn a_damaged_record_reads_as_its_json_says() {
    run("a damaged record reads as its JSON says", 4_000, |rng| {
        let (event, fields) = *rng.pick(&RECORDS);
        let mut json = Json {
            rng,
            pieces: Vec::new(),
            twice: false,
        };
        json.value(fields, 3);
        let mut text = json.pieces.concat().into_bytes();
        mutate(rng, &mut text);
        let text = String::from_utf8_lossy(&text);
        let plain = serde_json::from_str::<Value>(&text).ok();
        if plain.as_ref().is_some_and(|plain| hides(&text, plain)) {
            return false;
        }
        check(event, fields, &text, plain.as_ref())
    });
}

#[test]
fn an_id_reads_as_the_key_it_shows() {
    run("an id round-trips", 2_000, |rng| {
        let key = Key::new((rng.number() >> rng.below(64)).clamp(1, Key::MAX)).unwrap();
        let mut text = key.to_string();
        assert_eq!(text.parse(), Ok(key));
        text.push_str(&rng.text(&["-", "a", "é"], 3));
        let mut text = text.into_bytes();
        if rng.one_in(2) {
            mutate(rng, &mut text);
        }
        // An id has one spelling: what reads as a key starts with its id.
        let text = String::from_utf8_lossy(&text);
        let Ok(key) = text.parse::<Key>() else {
            return false;
        };
        let rest = text.strip_prefix(&key.to_string());
        assert!(
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('-')),
            "{text:?} is {key}"
        );
        true
    });
}

#[test]
fn a_time_reads_as_the_instant_it_shows() {
    run("a time round-trips", 4_000, |rng| {
        // From the year 0000 to 9999.
        let secs = i64::try_from(rng.number() % 315_569_520_000).unwrap() - 62_167_219_200;
        let nanos = u32::try_from(rng.below(1_000_000_000)).unwrap();
        let nanos = nanos - nanos % 10_u32.pow(u32::try_from(rng.below(10)).unwrap());
        let time = Time::from_unix(secs, nanos).unwrap();
        let shown = time.to_string();
        assert_eq!(shown.parse::<Time>().ok(), Some(time), "{shown}");
        // Or a day near the end of a month, which may not have it.
        let mut text = if rng.one_in(2) {
            let year = rng.below(25) * 100 + rng.below(5);
            let month = rng.pick(&[0, 1, 2, 2, 4, 12, 13]);
            let (day, hour) = (28 + rng.below(5), rng.below(25));
            format!(
                "{year:04}-{month:02}-{day:02}T{hour:02}:59:{:02}Z",
                rng.below(61)
            )
        } else {
            shown
        }
        .into_bytes();
        if rng.one_in(2) {
            mutate(rng, &mut text);
        }
        let text = String::from_utf8_lossy(&text);
        let Ok(time) = text.parse::<Time>() else {
            return false;
        };
        let shown = time.to_string();
        assert_eq!(shown.parse::<Time>().ok(), Some(time), "{text:?}");
        // In UTC, it shows the date and the clock it was given.
        if text.ends_with(['Z', 'z']) {
            assert_eq!(shown[..19], text[..19].to_uppercase(), "{text:?}");
        }
        true
    });
}
