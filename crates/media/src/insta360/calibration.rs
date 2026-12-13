//! The lens calibration a recording carries, as the camera writes it: numbers joined by `_`.
//!
//! An offset table is one run of decimal numbers:
//!
//! ```text
//! <scheme> _ <values…> <width> <height> <code> [ _ <values…> <width> <height> <code> ] … [ _ <shape> ]
//! ```
//!
//! The leading digit names the scheme the rest follows. Every record ends with the sensor its values were
//! measured against — a width and a height in sensor pixels, and the number the camera keeps beside them, `71`
//! where a table holds two records and `1095` or `10958` where it holds one — and every record of one table
//! names the same sensor. A table with two records carries the two ends of one rig's optics; one with a single
//! record carries the older, symmetric form. A number after the last record identifies the table's shape, and
//! the footage agrees with itself here: every 13-value table read says `132096` and every 16-value one `197632`,
//! which is how the two kinds of table are told apart without the text saying how many numbers a record holds.
//!
//! Because nothing in the text says that last thing, [`OffsetTable::parse`] works it out. Of the readings that
//! split the numbers into equal records ending on one sensor, it takes the one holding the most records, and the
//! longest records within that. On the footage this reader was written against the reading is unique; where a
//! camera stored numbers a reader could split two ways, parse says so rather than guess.
//!
//! Tables reach a reader two ways: a recording's manifest quotes each one in full
//! ([`crate::insta360::manifest::Calibration`]), and the trailer keeps copies of its own in the plain text after
//! the manifest, which [`find_tables`] collects.

use super::error::{Error, Result, invalid};

/// The sensor an offset table's values were measured against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SensorSize {
    /// Width in sensor pixels.
    pub width: u32,
    /// Height in sensor pixels.
    pub height: u32,
}

/// One offset table, read from the text a camera wrote.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct OffsetTable {
    /// The scheme the numbers follow: the table's leading digit.
    pub scheme: u32,
    /// The sensor every record of this table was measured against.
    pub sensor: SensorSize,
    /// The number the camera keeps with the sensor. Every two-record table checked here says `71`; the
    /// single-record tables say `1095` and `10958`. What the number is for is not fixed by anything read, so it
    /// is carried rather than interpreted.
    pub code: u64,
    /// The numbers of each record, in the order the table lists them, without the sensor and its code. What each
    /// position means depends on the scheme, and is not claimed here.
    pub values: Vec<Vec<f64>>,
    /// The number identifying the table's shape, when the text carries one after its last record.
    pub shape: Option<u64>,
}

impl OffsetTable {
    /// Read one table from `_`-joined numbers, as a manifest field or a trailer's text holds one.
    ///
    /// Fails when the text is not numbers in that shape, when no reading splits it into equal records ending on
    /// one sensor, or when two readings tie and the reader would be guessing.
    pub fn parse(text: &str) -> Result<OffsetTable> {
        let mut pieces = text.split('_');
        let scheme = pieces.next().and_then(scheme_digit).ok_or_else(|| Error::Invalid("offset table must open with one scheme digit".into()))?;
        let numbers = numbers(pieces)?;
        let best = best_reading(&numbers)
            .ok_or_else(|| Error::Invalid(format!("offset table of {} numbers lays out as no equal records ending on one sensor", numbers.len())))?;
        let mut values = Vec::with_capacity(best.records);
        for record in 0..best.records {
            let body = record * best.record_len;
            values.push(numbers[body..body + best.record_len - 3].iter().map(|number| number.value()).collect());
        }
        Ok(OffsetTable { scheme, sensor: best.sensor, code: best.code, values, shape: best.shape })
    }

    /// How many records the table holds, which is how many optical units it was measured for: two for the
    /// cameras whose footage this reader was written against, one for the older form.
    pub fn records(&self) -> usize {
        self.values.len()
    }

    /// How many values each record holds, which parsing established is the same in every record.
    pub fn values_per_record(&self) -> Option<usize> {
        self.values.first().filter(|first| self.values.iter().all(|record| record.len() == first.len())).map(Vec::len)
    }

    /// Whether `other` is the same table: the same scheme, the same sensor, the same shape, and the same numbers
    /// throughout — so a caller comparing what a manifest quotes with what a trailer kept can ask, rather than
    /// assume the two copies agree.
    pub fn same_as(&self, other: &OffsetTable) -> bool {
        self.scheme == other.scheme && self.sensor == other.sensor && self.shape == other.shape && self.values == other.values
    }
}

/// One number of a table, keeping how it was written. Whole numbers are where a sensor's size, its code and a
/// table's shape sit; everything else is a value.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Number {
    Whole(u64),
    Value(f64),
}

impl Number {
    fn value(self) -> f64 {
        match self {
            Number::Whole(number) => number as f64,
            Number::Value(value) => value,
        }
    }

    fn whole(self) -> Option<u64> {
        match self {
            Number::Whole(number) => Some(number),
            Number::Value(_) => None,
        }
    }
}

/// The most records, and the most numbers in a record, that a table is ever split into here. Wider than this
/// says the numbers are not a table.
const MAX_RECORDS: usize = 16;
const MAX_RECORD_NUMBERS: usize = 64;

/// A reading of a table's numbers.
#[derive(Clone, Copy, Debug)]
struct Reading {
    records: usize,
    record_len: usize,
    sensor: SensorSize,
    code: u64,
    shape: Option<u64>,
}

/// The reading with the most records, then the longest records, then an identifier over none — or `None` when
/// none fits, or when two fit and a reader would have to choose between them.
fn best_reading(numbers: &[Number]) -> Option<Reading> {
    let mut found: Option<Reading> = None;
    for reading in readings(numbers) {
        match found {
            None => found = Some(reading),
            Some(best) if rank(&reading) == rank(&best) => return None,
            Some(best) if rank(&reading) > rank(&best) => found = Some(reading),
            Some(_) => {}
        }
    }
    found
}

fn rank(reading: &Reading) -> (usize, usize, u8) {
    (reading.records, reading.record_len, u8::from(reading.shape.is_some()))
}

/// Every reading that splits `numbers` into equal records ending on one sensor: with and without a trailing
/// shape identifier, and from one record to [`MAX_RECORDS`] of them.
fn readings(numbers: &[Number]) -> impl Iterator<Item = Reading> {
    (0..=1).flat_map(move |tail| (1..=MAX_RECORDS).filter_map(move |count| reading_of(numbers, count, tail)))
}

/// The reading of `count` records with `tail` numbers left out of them at the end, if the numbers split that way
/// and every record ends on the same sensor and code.
fn reading_of(numbers: &[Number], count: usize, tail: usize) -> Option<Reading> {
    let body = numbers.len().checked_sub(tail)?;
    if tail > 1 || body < 4 || body % count != 0 {
        return None;
    }
    let record_len = body / count;
    // A record is the sensor's three numbers plus at least one value.
    if !(4..=MAX_RECORD_NUMBERS).contains(&record_len) {
        return None;
    }
    // A trailing identifier is a whole number, not one of the values. A record's last number is its code.
    let shape = match tail {
        0 => None,
        _ => numbers.last()?.whole(),
    };
    let sensor = sensor_at(numbers, record_len - 3)?;
    let code = numbers.get(record_len - 1).and_then(|number| number.whole())?;
    let same = (1..count).all(|record| {
        sensor_at(numbers, record * record_len + record_len - 3) == Some(sensor)
            && numbers.get(record * record_len + record_len - 1).and_then(|number| number.whole()) == Some(code)
    });
    same.then_some(Reading { records: count, record_len, sensor, code, shape })
}

/// The sensor named at `at`: two whole pixel counts. Its code is the next number, read separately.
fn sensor_at(numbers: &[Number], at: usize) -> Option<SensorSize> {
    let width = u32::try_from(numbers.get(at)?.whole()?).ok()?;
    let height = u32::try_from(numbers.get(at + 1)?.whole()?).ok()?;
    Some(SensorSize { width, height })
}

/// The scheme digit a table opens with, and nothing else.
fn scheme_digit(piece: &str) -> Option<u32> {
    let [byte] = piece.as_bytes() else { return None };
    byte.is_ascii_digit().then(|| u32::from(byte - b'0'))
}

/// A table's numbers, after its scheme digit.
fn numbers<'a>(pieces: impl Iterator<Item = &'a str>) -> Result<Vec<Number>> {
    let mut out = Vec::with_capacity(64);
    for piece in pieces {
        out.push(number(piece)?);
        if out.len() > MAX_RECORDS * MAX_RECORD_NUMBERS {
            return invalid("offset table holds more numbers than any layout of records uses");
        }
    }
    if out.len() < 4 {
        return invalid("offset table needs at least four numbers after its scheme");
    }
    Ok(out)
}

/// One number as written: `132096`, `-0.525`, `1.00000000`. A number with a dot is a value; one without is a
/// whole number, which is what lets a sensor's size and a table's shape be told apart from the values around
/// them, and so lets a table be split into records at all.
fn number(piece: &str) -> Result<Number> {
    let digits = piece.strip_prefix(['-', '+']).unwrap_or(piece);
    let (int, frac) = match digits.split_once('.') {
        Some((int, frac)) => (int, Some(frac)),
        None => (digits, None),
    };
    let decimal = frac.unwrap_or("");
    if int.is_empty() && decimal.is_empty() || !int.bytes().all(|byte| byte.is_ascii_digit()) || !decimal.bytes().all(|byte| byte.is_ascii_digit()) {
        return invalid("offset table number holds something other than digits and at most one dot");
    }
    match frac {
        None => piece.parse::<u64>().map(Number::Whole).map_err(|_| Error::Invalid(format!("offset table whole number {piece} is out of range"))),
        Some(_) => piece
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .map(Number::Value)
            .ok_or_else(|| Error::Invalid(format!("offset table number {piece} is out of range"))),
    }
}

/// Every offset table in `bytes`, in the order their numbers start, without repeats.
///
/// A table is a scheme digit, an underscore, and then a run of numbers and separators at least
/// [`MIN_TABLE_CHARS`] characters wide, which is what keeps the short digit runs that fill ordinary data from
/// being taken for tables. Such a run can have swallowed more than one table — a camera writes the next one's
/// scheme digit with nothing between but an underscore — so each run is split where a table begins again
/// ([`table_starts`]) and each piece parsed on its own. A piece that no layout of records fits is passed by
/// rather than half-read.
// The floor is 60 because every table read here runs to over 100 characters, and the shortest record shape
// needs 40; anything lower picks up decimal noise in the compressed parts of a trailer.
const MIN_TABLE_CHARS: usize = 60;

pub fn find_tables(bytes: &[u8], max: usize) -> Vec<OffsetTable> {
    let mut found = Vec::new();
    let mut at = 0;
    while at + 2 <= bytes.len() && found.len() < max {
        if !bytes[at].is_ascii_digit() || bytes[at + 1] != b'_' {
            at += 1;
            continue;
        }
        let mut end = at + 1;
        while bytes.get(end).is_some_and(|byte| byte.is_ascii_digit() || matches!(byte, b'_' | b'.' | b'-')) {
            end += 1;
        }
        for piece in split_tables(&bytes[at..end]) {
            // Every character of the run is ASCII, so the slice is text by construction.
            let kept = std::str::from_utf8(piece).ok().filter(|_| piece.len() >= MIN_TABLE_CHARS).and_then(|text| OffsetTable::parse(text).ok());
            if let Some(table) = kept.filter(|table| !found.iter().any(|found: &OffsetTable| found.same_as(table))) {
                found.push(table);
                if found.len() >= max {
                    break;
                }
            }
        }
        at = end.max(at + 1);
    }
    found
}

/// Where the tables inside one run of digits begin: at its start, and again at every underscore that is
/// followed by a scheme digit, an underscore, and a number written with a dot — which is how a table opens and
/// its sensor's sizes, written whole, do not. Each table runs up to the separator before the next.
fn split_tables(run: &[u8]) -> Vec<&[u8]> {
    let mut starts = vec![0usize];
    for at in 1..run.len().saturating_sub(4) {
        if run[at] == b'_' && run[at + 1].is_ascii_digit() && run[at + 2] == b'_' && run[at + 3].is_ascii_digit() && run[at + 4] == b'.' {
            starts.push(at + 1);
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(index, start)| {
            let end = starts.get(index + 1).map_or(run.len(), |next| next - 1);
            &run[*start..end]
        })
        .collect()
}
