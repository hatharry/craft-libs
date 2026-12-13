//! Reading a record list, the way Insta360's trailers write one.
//!
//! A record list is a run of entries, each an unsigned LEB128 tag holding `(number << 3) | kind`
//! followed by its value:
//!
//! | kind | the value is |
//! |---|---|
//! | 0 | an unsigned LEB128 number |
//! | 1 | eight bytes, little-endian |
//! | 2 | an LEB128 count, then that many bytes, holding either data or another record list |
//! | 5 | four bytes, little-endian |
//!
//! Nothing counts a trailer's record list, because the camera writes something else right after it. So
//! a walk takes entry after entry, in the number order a writer keeps, and stops at the first thing that
//! is not an entry: a number of zero, a kind these files never use, an entry numbered no higher than the
//! one before, or a counted value reaching past the end. What is left over belongs to the next structure
//! in the file, and [`Record::read`] hands it back so the caller can read it another way. Inside a counted
//! value the length is known, so [`Record::read_all`] is strict and lets no nonsense stand.
//!
//! Entries are named by number, not by name: what a number holds is settled in
//! [`crate::insta360::manifest`], where each read number carries the evidence behind it.

use super::error::{Error, Result};

/// A step that stopped, and why, where the outcome this module's callers want is a `Result`.
type Stopped<T> = std::result::Result<T, Stop>;

/// One entry of a record list.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    number: u32,
    value: Value,
}

/// The value an entry carries, as the file wrote it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Number(u64),
    Fixed32(u32),
    Fixed64(u64),
    Bytes(Vec<u8>),
}

/// A record list, and how far into the bytes it was read from it reaches.
#[derive(Clone, Debug, Default)]
pub(crate) struct Record {
    entries: Vec<Entry>,
    taken: usize,
}

impl Record {
    /// Read the record list at the front of `bytes`, charging `budget` for every entry taken.
    ///
    /// The walk stops at the end of `bytes` or at the first thing that is not an entry, and gives back
    /// what it read with the count of bytes it took. Only a spent budget fails.
    pub(crate) fn read(bytes: &[u8], budget: &mut Budget) -> Result<Record> {
        walk(bytes, budget, false)
    }

    /// Read a record list that must fill `bytes` exactly, as a counted value promises.
    ///
    /// An entry that breaks the shape, or bytes the list leaves over, is a broken file: the length was
    /// stated, so there is nothing else the remainder could be.
    pub(crate) fn read_all(bytes: &[u8], budget: &mut Budget) -> Result<Record> {
        let record = walk(bytes, budget, true)?;
        if record.taken != bytes.len() {
            return Err(Error::Truncated(budget.what));
        }
        Ok(record)
    }

    /// The values the list files, in order, each with the number it was filed under.
    pub(crate) fn entries(&self) -> impl Iterator<Item = (u32, &Value)> {
        self.entries.iter().map(|entry| (entry.number, &entry.value))
    }

    /// Every value filed under `number`, in listing order. A number used twice is a file the camera wrote
    /// over; all the entries come back and the caller picks.
    pub(crate) fn values(&self, number: u32) -> impl Iterator<Item = &Value> {
        self.entries.iter().filter(move |entry| entry.number == number).map(|entry| &entry.value)
    }

    /// The first value filed under `number`.
    pub(crate) fn field(&self, number: u32) -> Option<&Value> {
        self.values(number).next()
    }

    /// The nested record list held by the entry at `number`, when there is one and it is whole.
    pub(crate) fn nested(&self, number: u32, budget: &mut Budget) -> Option<Result<Record>> {
        self.field(number).and_then(Value::as_bytes).map(|bytes| Record::read_all(bytes, budget))
    }

    /// How many entries the list holds.
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the list holds no entries at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// How many bytes of what was handed to [`Record::read`] the list took. What came after belongs to
    /// whatever the camera wrote next.
    pub(crate) fn bytes_read(&self) -> usize {
        self.taken
    }
}

/// How far a walk may go: entries left to take, and record lists left to open.
///
/// Both count down as a walk runs and back as it returns, so one budget covers a whole tree read from one
/// file — which is what stops a file that nests a list a thousand deep from spending a caller's time.
pub(crate) struct Budget {
    entries: usize,
    depth: usize,
    pub what: &'static str,
}

impl Budget {
    /// A budget of `entries` entries with lists nested `depth` deep at most, naming its data `what` in the
    /// errors that come out of it.
    pub(crate) fn new(entries: usize, depth: usize, what: &'static str) -> Budget {
        Budget { entries, depth, what }
    }
}

/// Why a walk came to a stop.
enum Stop {
    /// The bytes here are not an entry: at the front of a record list this ends the list, and inside a
    /// counted value it means the value is broken.
    NotAnEntry,
    /// The entry needs bytes that are not there.
    OutOfData,
}

fn walk(bytes: &[u8], budget: &mut Budget, strict: bool) -> Result<Record> {
    if budget.depth == 0 {
        return Err(Error::TooLarge(budget.what));
    }
    budget.depth -= 1;
    let out = entries(bytes, budget, strict);
    budget.depth += 1;
    out
}

fn entries(bytes: &[u8], budget: &mut Budget, strict: bool) -> Result<Record> {
    let mut record = Record::default();
    let mut at = 0;
    let mut last = 0;
    while at < bytes.len() {
        let found = match entry(bytes, at) {
            Err(Stop::NotAnEntry) if strict => return Err(Error::Invalid(format!("{} holds an entry that is not one", budget.what))),
            Err(_) if strict => return Err(Error::Truncated(budget.what)),
            Err(_) => break,
            Ok(found) => found,
        };
        // A file repeats a number for its repeated fields but does not go back to a smaller one: the camera
        // files its entries in order, so a number lower than the last is where a record list ends and whatever
        // follows begins. In a counted body, whose bytes are all of one record, it is a broken file.
        if found.0.number < last {
            if strict {
                return Err(Error::Invalid(format!("{} files entries out of order", budget.what)));
            }
            break;
        }
        if budget.entries == 0 {
            return Err(Error::TooLarge(budget.what));
        }
        budget.entries -= 1;
        last = found.0.number;
        at = found.1;
        record.entries.push(found.0);
    }
    record.taken = at;
    Ok(record)
}

/// Read the entry at `at`, with the offset just past it.
fn entry(bytes: &[u8], at: usize) -> Stopped<(Entry, usize)> {
    let (tag, next) = number(bytes, at)?;
    let kind = u8::try_from(tag & 7).map_err(|_| Stop::NotAnEntry)?;
    let field = u32::try_from(tag >> 3).map_err(|_| Stop::NotAnEntry)?;
    if field == 0 {
        return Err(Stop::NotAnEntry);
    }
    let (value, next) = match kind {
        0 => {
            let (value, after) = number(bytes, next)?;
            (Value::Number(value), after)
        }
        1 => (Value::Fixed64(u64::from_le_bytes(eight(bytes, next)?)), next + 8),
        2 => {
            let (count, after) = number(bytes, next)?;
            let size = usize::try_from(count).map_err(|_| Stop::NotAnEntry)?;
            let data = bytes.get(after..after.checked_add(size).ok_or(Stop::NotAnEntry)?).ok_or(Stop::OutOfData)?;
            (Value::Bytes(data.to_vec()), after + size)
        }
        5 => (Value::Fixed32(u32::from_le_bytes(four(bytes, next)?)), next + 4),
        _ => return Err(Stop::NotAnEntry),
    };
    Ok((Entry { number: field, value }, next))
}

/// An unsigned LEB128 number at `at`, with the offset just past it. Ten bytes of seven bits each fill a
/// `u64`, so an eleventh byte, or a tenth still carrying its continuation bit, or a tenth holding more
/// than its lowest bit is refused rather than folded into a wrong number.
fn number(bytes: &[u8], at: usize) -> Stopped<(u64, usize)> {
    let mut value = 0u64;
    let mut pos = at;
    for shift in (0..64).step_by(7) {
        let byte = *bytes.get(pos).ok_or(Stop::OutOfData)?;
        pos += 1;
        let bits = u64::from(byte & 0x7f);
        if shift == 63 && bits > 1 {
            return Err(Stop::NotAnEntry);
        }
        value |= bits << shift;
        if byte & 0x80 == 0 {
            return Ok((value, pos));
        }
    }
    Err(Stop::NotAnEntry)
}

fn eight(bytes: &[u8], at: usize) -> Stopped<[u8; 8]> {
    bytes.get(at..at + 8).ok_or(Stop::OutOfData).map(|b| [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn four(bytes: &[u8], at: usize) -> Stopped<[u8; 4]> {
    bytes.get(at..at + 4).ok_or(Stop::OutOfData).map(|b| [b[0], b[1], b[2], b[3]])
}

impl Value {
    /// The value as a number — written as one, as the four or eight bytes of one, or as a count holding
    /// nothing but the number. Cameras mix these shapes across firmware for the same field, so a reader
    /// that took only one would miss recordings it could otherwise read.
    pub(crate) fn as_number(&self) -> Option<u64> {
        match self {
            Value::Number(value) => Some(*value),
            Value::Fixed32(value) => Some(u64::from(*value)),
            Value::Fixed64(value) => Some(*value),
            Value::Bytes(bytes) => single_number(bytes),
        }
    }

    /// The value as an `f64` carried in eight little-endian bytes.
    pub(crate) fn as_double(&self) -> Option<f64> {
        match self {
            Value::Fixed64(bits) => Some(f64::from_bits(*bits)),
            _ => None,
        }
    }

    /// The value as a flag: set when the number it carries is not zero.
    pub(crate) fn as_flag(&self) -> Option<bool> {
        self.as_number().map(|value| value != 0)
    }

    /// The value as the bytes a counted entry holds.
    pub(crate) fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Bytes(bytes) => Some(bytes),
            _ => None,
        }
    }

    /// The value as text, with anything that is not UTF-8 replaced: a name written by other firmware
    /// should show as something rather than fail the whole manifest.
    pub(crate) fn as_text(&self) -> Option<String> {
        self.as_bytes().map(|bytes| String::from_utf8_lossy(bytes).into_owned())
    }
}

/// The one number a counted value holds, when it holds a number and nothing else.
fn single_number(bytes: &[u8]) -> Option<u64> {
    let (value, taken) = number(bytes, 0).ok()?;
    (taken == bytes.len()).then_some(value)
}
