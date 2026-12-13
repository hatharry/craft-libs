//! The trailer a recording ends with, and how it is read.
//!
//! A `.insv` or `.lrv` file is an ordinary MP4 that the camera does not finish. After its last box the camera
//! appends a trailer recording what the frames in front of it were, and the last 40 bytes of the file say how
//! long that trailer is — which puts the trailer's start exactly where the MP4 part ends, and is the same
//! distance the manifest records under the name `file_size`:
//!
//! ```text
//! … mp4 … [ trailer: chunk | chunk | … | data … | manifest | text | 40-byte footer ]
//! ```
//!
//! The trailer is read from what it declares rather than from where it is expected: its length is taken on
//! faith, and everything inside it is then recognised by its shape. Two structures are worth naming:
//!
//! - *Chunks* — the camera frames the data that belongs with its frames in length-declared units, each opening
//!   with a twelve-byte head of `01 00 00 00`, the unit's total length including the head, and the same four
//!   marker bytes again. Their lengths are constant for a given camera setup — the footage read here holds one
//!   unit of 8 MB and one of 1.2 MB in every file — but where they sit varies from file to file, so
//!   [`Trailer::units`] looks for the heads and follows each declared length instead of counting from the
//!   trailer's start.
//! - *The manifest* — a record list, read in [`crate::insta360::manifest`]: the one structure in a trailer that
//!   says what the recording was. Which camera and firmware made it, what sizes and rate it was shot at, how long
//!   it ran, what its lenses and motion sensors were calibrated and ranged to. Where it sits varies with what was
//!   recorded: a video writes one near the end of its trailer, just before the calibration text, while a photo
//!   leaves some eighty kilobytes of its own samples in front of its records. So [`Trailer::manifest`] looks for
//!   what a manifest begins with — the camera's serial, then its model name, each an entry of printable text —
//!   and takes the last match, because the records a trailer ends with are the manifest's, while a shape that
//!   merely looks like one inside compressed picture comes earlier.
//!
//! What a chunk holds, and what lies between chunks, is the camera's own packing and is not modelled here
//! beyond the motion samples, which [recognise themselves](crate::insta360::sample) by the shape of their
//! timestamps. The camera's directory of section names is likewise unread: a take's files name each other
//! through its manifest instead ([`crate::insta360::manifest::Files::name`]).

use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};

use super::calibration::{OffsetTable, find_tables};
use super::error::{Error, Result, invalid, too_large};
use super::limits::Limits;
use super::manifest::Manifest;
use super::sample::{Run, Sample, find as find_samples};
use super::wire::{Budget, Record};

/// Bytes in the footer at the end of a file.
pub(crate) const FOOTER_BYTES: usize = 40;

/// The layout in which every file read here was recorded: a session's worth of metadata, in one trailer.
pub const LAYOUT_SESSION: u32 = 3;

/// The shortest chunk this reader takes a length-declared unit for. The chunks in the footage here are
/// measured in megabytes; anything shorter is a coincidence of compressed bytes, not a unit of the trailer.
const MIN_UNIT_BYTES: usize = 0x1_0000;

/// Bytes in a chunk head: the marker, the length it declares, and the marker again.
const HEAD_BYTES: usize = 12;

/// Fewer entries than this, and the bytes that parse as records are a coincidence rather than the manifest a
/// camera wrote: every manifest read here files over forty.
const MIN_MANIFEST_ENTRIES: usize = 8;

/// Bytes in the introduction a camera sets before a manifest: two leading counts, a length, and one again. The
/// length counts what precedes the manifest's records and is not the same number in a video as in a photo, so a
/// candidate places its records where the introduction ends rather than by what that length says.
const INTRODUCTION_BYTES: usize = 12;

/// The shortest serial a manifest may open with, and the longest this reader will accept. The camera read here
/// uses 14 characters.
const MIN_SERIAL_BYTES: usize = 8;
const MAX_SERIAL_BYTES: usize = 32;

/// What a file says about its trailer, in the last 40 bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrailerTail {
    /// Trailer length in bytes: everything from the trailer's start to the end of the file.
    pub trailer_len: u64,
    /// Which layout the camera followed. Every file read here says [`LAYOUT_SESSION`], and
    /// [`TrailerTail::read`] refuses any other rather than reading it as though it were that one.
    pub layout: u32,
    /// The recording session.
    pub session: Session,
}

/// The 32 hex digits naming one recording session, as a file's footer carries them.
///
/// Every file the camera made in one sitting carries the same session — both eyes of a take's video, the
/// previews beside them, the photos — so it names the making rather than the file, and a caller can group a
/// day's footage by it without opening each file's manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Session([u8; 16]);

impl Session {
    /// The digits, rejecting anything else: a footer whose name is not 32 hex digits is not a trailer this
    /// reader knows.
    fn from_hex(bytes: &[u8]) -> Result<Session> {
        if bytes.len() != 32 || !bytes.iter().all(u8::is_ascii_hexdigit) {
            return Err(Error::Invalid(format!("session name {:?} is not 32 hex digits", String::from_utf8_lossy(bytes))));
        }
        // Every byte is a hex digit by the check above, so its value is read without a failure to report.
        let value = |byte: u8| match byte {
            b'0'..=b'9' => byte - b'0',
            _ => byte.to_ascii_lowercase() - b'a' + 10,
        };
        let mut digits = [0u8; 16];
        for (byte, pair) in digits.iter_mut().zip(bytes.as_chunks::<2>().0) {
            *byte = value(pair[0]) << 4 | value(pair[1]);
        }
        Ok(Session(digits))
    }

    /// The digits as a camera writes them: lower case, 32 of them.
    pub fn hex(&self) -> String {
        let mut out = String::with_capacity(32);
        for byte in self.0 {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
        }
        out
    }
}

impl fmt::Display for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

impl TrailerTail {
    /// Read the last bytes of a file as a trailer tail.
    pub fn read(footer: &[u8]) -> Result<TrailerTail> {
        let bytes = footer
            .len()
            .checked_sub(FOOTER_BYTES)
            .map(|at| &footer[at..at + FOOTER_BYTES])
            .ok_or(Error::Truncated("file, which is shorter than the 40 bytes every trailer ends with"))?;
        let tail = TrailerTail {
            trailer_len: u64::from(le32(bytes, 0).ok_or(Error::Truncated("trailer length"))?),
            layout: le32(bytes, 4).ok_or(Error::Truncated("trailer layout"))?,
            session: Session::from_hex(&bytes[8..])?,
        };

        Ok(tail)
    }
}

/// One length-framed chunk of a trailer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unit {
    /// Where the unit's head starts, in the trailer region.
    pub start: usize,
    /// Where it ends: [`Unit::start`] plus the length its head declares.
    pub end: usize,
}

impl Unit {
    /// How many bytes the unit holds, head included.
    pub fn len(&self) -> usize {
        self.end - self.start
    }

    /// Whether the unit holds no bytes, which a unit taken from a file never does.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A recording's trailer: what its footer declared, and the bytes that declaration covers.
#[derive(Clone, Debug)]
pub struct Trailer {
    tail: TrailerTail,
    region: Vec<u8>,
}

impl Trailer {
    /// Read a trailer whole, from the bytes of a trailer with its footer last.
    ///
    /// The bytes must be the whole trailer: the length the footer states has to equal how many were handed
    /// over, because everything inside is found by shape rather than by position, and a shape read from part of
    /// a trailer is not the same file.
    pub fn read(region: &[u8], limits: &Limits) -> Result<Trailer> {
        let tail = TrailerTail::read(&region[region.len().saturating_sub(FOOTER_BYTES)..])?;
        check_layout(&tail)?;
        if usize::try_from(tail.trailer_len).ok() != Some(region.len()) {
            return invalid("trailer whose stated length is not the number of bytes read from it");
        }
        if region.len() > limits.max_trailer_bytes {
            return too_large("trailer of a recording");
        }
        Ok(Trailer { tail, region: region.to_vec() })
    }

    /// Read the trailer of a file, leaving `reader` where it was before.
    ///
    /// Costs two reads: the footer, then the region the footer's length describes. That region is held in
    /// memory, since everything in it is found by shape rather than by position, and [`Limits`] is what stops a
    /// file that states an enormous trailer from asking for more memory than a caller will give.
    pub fn find<R: Read + Seek>(reader: &mut R, limits: &Limits) -> Result<Trailer> {
        let here = reader.stream_position().map_err(|e| io_error("finding the end of", e))?;
        let end = reader.seek(SeekFrom::End(0)).map_err(|e| io_error("measuring", e))?;
        let footer = read_at(reader, end.saturating_sub(FOOTER_BYTES as u64), FOOTER_BYTES, limits.max_trailer_bytes)?;
        let tail = TrailerTail::read(&footer)?;
        if tail.trailer_len > end || tail.trailer_len > limits.max_trailer_bytes as u64 {
            return too_large("trailer of a recording");
        }
        check_layout(&tail)?;
        let region = read_at(reader, end - tail.trailer_len, tail.trailer_len as usize, limits.max_trailer_bytes)?;
        reader.seek(SeekFrom::Start(here)).map_err(|e| io_error("restoring the read position of", e))?;
        Ok(Trailer { tail, region })
    }

    /// What the file's last 40 bytes said.
    pub fn tail(&self) -> &TrailerTail {
        &self.tail
    }

    /// Where the trailer starts in a file of `file_len` bytes, which is where the MP4 part of a video ends: the
    /// footer's own distance, counted from the end. A file's manifest states the same place, its number 9, and a
    /// still's puts a little further in because its trailer opens with samples rather than with records.
    pub fn start(&self, file_len: u64) -> Option<u64> {
        file_len.checked_sub(self.tail.trailer_len)
    }

    /// The length-framed chunks of the trailer, in the order they start.
    ///
    /// A head is accepted when its two markers agree, its length reaches at least the shortest chunk this
    /// reader takes for one, and the bytes it claims are there. The search then resumes at the end of that
    /// chunk, so chunks that sit side by side are each found once, and a length that turns out not to describe
    /// a chunk is passed over rather than taken for one — which is what a run of compressed frames is.
    pub fn units(&self, limits: &Limits) -> Result<Vec<Unit>> {
        let mut units = Vec::new();
        let mut at = 0;
        while at + HEAD_BYTES <= self.region.len() {
            let Some(length) = head_length(&self.region[at..]) else {
                at += 1;
                continue;
            };
            let Some(end) = at.checked_add(length) else { break };
            if end > self.region.len() {
                break;
            }
            if units.len() >= limits.max_units {
                return too_large("units in a trailer");
            }
            units.push(Unit { start: at, end });
            at = end;
        }
        Ok(units)
    }

    /// The bytes of a chunk, head included.
    pub fn unit_bytes(&self, unit: &Unit) -> Option<&[u8]> {
        self.region.get(unit.start..unit.end)
    }

    /// The manifest of the recording.
    pub fn manifest(&self, limits: &Limits) -> Result<Manifest> {
        Manifest::read(self.manifest_bytes(limits)?, limits)
    }

    /// The manifest's bytes, which is what an app that wants a field this crate has not named reads itself.
    ///
    /// Records are read until the bytes stop being records, because the camera writes its own plain text right
    /// after a manifest without counting either. Fails with [`Error::NoTrailer`] when the trailer holds nothing
    /// that opens like a manifest, which is what a recording interrupted before the manifest was written says.
    pub fn manifest_bytes(&self, limits: &Limits) -> Result<&[u8]> {
        let (start, length) = self.manifest_at(limits)?;
        self.region.get(start..start + length).ok_or(Error::NoTrailer)
    }

    /// Where the manifest's records begin in the trailer region.
    pub fn manifest_start(&self, limits: &Limits) -> Result<usize> {
        Ok(self.manifest_at(limits)?.0)
    }

    /// What trails the manifest: the lens calibration in the camera's own words, and the directories of section
    /// lengths and offsets that keep the camera's own. At most [`Limits::max_text_bytes`] of it is handed over,
    /// since what follows a manifest is not counted anywhere and a photo leaves bytes of its own there.
    pub fn text(&self, limits: &Limits) -> Result<&[u8]> {
        let (start, length) = self.manifest_at(limits)?;
        let after = start + length;
        let end = self.region.len().saturating_sub(FOOTER_BYTES);
        if after >= end {
            return Err(Error::NoTrailer);
        }
        let text = &self.region[after..end];
        if text.len() > limits.max_text_bytes {
            return too_large("text zone of a trailer");
        }
        Ok(text)
    }

    /// The calibration tables the camera kept in its own words, in the order they appear, without repeats.
    ///
    /// These are the tables a manifest quotes ([`crate::insta360::manifest::Calibration`]), written again after
    /// it — usually twice or four times over, as copies that agree — and they are the only calibration a file
    /// holds once its manifest is lost, which is why reading a trailer does not stop at the manifest. As much of
    /// what follows the manifest as [`Limits::max_text_bytes`] covers is searched; a camera counts neither its
    /// records nor its text, so where one stops and the other begins is worked out by shape, and a file that ends
    /// its records early leaves its tables beyond the search.
    pub fn calibration(&self, limits: &Limits) -> Result<Vec<OffsetTable>> {
        let after = self.manifest_at(limits)?;
        let end = self.region.len().saturating_sub(FOOTER_BYTES);
        let after = after.0 + after.1;
        let room = end.saturating_sub(after).min(limits.max_text_bytes);
        Ok(find_tables(&self.region[after..after + room], limits.max_tables))
    }

    /// Where the streams of motion samples are, in the order they start and without overlaps.
    ///
    /// Every file read here holds one stream, taking a sample a millisecond for as long as its take ran and a
    /// little before the first frame besides, so the times are the wider set than a caller's frame times.
    /// Where a camera leaves it is not fixed: it sits in the room between two of a recording's length-framed
    /// chunks and inside what a head declares too, so a reader cannot take it from one place. Therefore the
    /// whole trailer is searched, up to
    /// [`Limits::max_sample_scan_bytes`] of it — bytes a stream cannot fill without being found, since a stream
    /// is looked for a byte at a time. A take whose chip went idle would break its stream into runs, which is
    /// why this hands back a list; [`Trailer::samples`] takes the long one, which is the take's own.
    pub fn sample_runs(&self, limits: &Limits) -> Result<Vec<Run>> {
        let mut runs = find_samples(&self.region, limits)?;
        runs.sort_unstable_by_key(|run| run.start);
        runs.dedup();
        Ok(runs)
    }

    /// The take's motion samples: the longest stream the trailer holds.
    ///
    /// Empty when the trailer holds none, which is what a take recorded with the sensors off says. A caller
    /// that wants every stream, including the short ones an idling chip leaves behind, asks for
    /// [`Trailer::sample_runs`].
    pub fn samples(&self, limits: &Limits) -> Result<Vec<Sample>> {
        let runs = self.sample_runs(limits)?;
        match runs.iter().max_by_key(|run| run.samples) {
            Some(run) => run.read(&self.region),
            None => Ok(Vec::new()),
        }
    }

    /// Where the manifest starts in the region, and how far its records reach.
    ///
    /// Candidates are tried latest first, and the first whose bytes read as a record list of any length wins:
    /// a camera leaves its manifest at the end of what it framed, so the latest match is the manifest and
    /// anything earlier is a coincidence inside compressed picture.
    fn manifest_at(&self, limits: &Limits) -> Result<(usize, usize)> {
        let end = self.region.len().saturating_sub(FOOTER_BYTES);
        for start in manifest_starts(&self.region[..end]) {
            // What follows a candidate is read as records until it stops being records, without regard to how
            // wide that turns out: the walk costs a check per entry, [`Limits::max_fields`] bounds its work, and
            // the width the manifest turns out to have is what the caller's own limit is then asked about. A
            // walk that runs out of entries or nesting is a record list talking, not a coincidence falling
            // apart, so its refusal is handed back rather than the next candidate tried.
            let room = self.region.get(start..end).ok_or(Error::NoTrailer)?;
            let mut budget = Budget::new(limits.max_fields, limits.max_nesting, "manifest of a recording");
            match Record::read(room, &mut budget) {
                Ok(record) if record.len() >= MIN_MANIFEST_ENTRIES => {
                    let records = record.bytes_read();
                    if records > limits.max_manifest_bytes {
                        return too_large("manifest of a recording");
                    }
                    return Ok((start, records));
                }
                Err(error @ Error::TooLarge(_)) => return Err(error),
                _ => {}
            }
        }
        Err(Error::NoTrailer)
    }
}

/// The length a chunk head at the front of `bytes` declares, when it is a head and the length is a size this
/// reader will take for a chunk.
fn head_length(bytes: &[u8]) -> Option<usize> {
    let head = bytes.get(..HEAD_BYTES)?;
    let length = usize::try_from(le32(head, 4)?).ok()?;
    (head.starts_with(&[1, 0, 0, 0]) && head[8..] == [1, 0, 0, 0] && length >= MIN_UNIT_BYTES).then_some(length)
}

/// Where a manifest may start in `bytes`, latest first.
///
/// A manifest follows a twelve-byte introduction — `00 00 02 00`, a `u32` counting what precedes it, `01 00 00 00`
/// — and its records then open with a serial and a model name. Where a camera has laid its trailer out that way,
/// the introduction places the manifest exactly. Because the introduction's counting field varies and both
/// videos and photos in the footage read here carry one, candidates are also taken from the records' own shape
/// alone, which is what lets one reader find a manifest in a video's trailer and in a photo's, where the camera
/// put it a few megabytes from its footer.
fn manifest_starts(bytes: &[u8]) -> impl Iterator<Item = usize> {
    let framed =
        (0..=bytes.len().saturating_sub(INTRODUCTION_BYTES)).filter(move |&at| is_introduction(bytes, at)).map(|at| at + INTRODUCTION_BYTES).rev();
    let shaped = (0..bytes.len()).filter(move |&at| opens_with_serial(bytes, at) && follows_with_text(bytes, at)).rev();
    framed.chain(shaped)
}

/// Refuse a trailer laid out by firmware this reader has not been checked against, naming the number it found.
fn check_layout(tail: &TrailerTail) -> Result<()> {
    if tail.layout == LAYOUT_SESSION {
        return Ok(());
    }
    Err(Error::Unsupported(format!("trailer layout {} is not the one this reader was checked against", tail.layout)))
}

/// Whether `at` begins the twelve bytes a camera sets before a manifest's records. What sits between them is a
/// length, which a candidate search does not check.
fn is_introduction(bytes: &[u8], at: usize) -> bool {
    bytes.get(at..at + INTRODUCTION_BYTES).is_some_and(|w| w[..4] == [0, 0, 2, 0] && w[8..] == [1, 0, 0, 0])
        && bytes.get(at + INTRODUCTION_BYTES..at + INTRODUCTION_BYTES + 2).is_some_and(|pair| pair[0] & 7 == 2)
}

/// Whether a manifest starts at `at`: its first entry is the camera's serial, filed under number 1, which is the
/// one number a manifest cannot do without.
fn opens_with_serial(bytes: &[u8], at: usize) -> bool {
    bytes.get(at).is_some_and(|tag| tag >> 3 == 1) && opens_with_text(bytes, at, MIN_SERIAL_BYTES, MAX_SERIAL_BYTES)
}

/// Whether a counted entry of `min..=max` printable bytes starts at `at`.
fn opens_with_text(bytes: &[u8], at: usize, min: usize, max: usize) -> bool {
    let Some(tag) = bytes.get(at).copied() else { return false };
    if tag & 7 != 2 {
        return false;
    }
    let Some(count) = bytes.get(at + 1).copied() else { return false };
    let long = usize::from(count);
    if long < min || long > max {
        return false;
    }
    bytes.get(at + 2..at + 2 + long).is_some_and(|body| body.iter().all(|byte| byte.is_ascii_graphic() || *byte == b' '))
}

/// Whether the entry after the one at `at` is counted printable bytes too, which is how a manifest's serial and
/// model name sit together and nothing else in a trailer does.
fn follows_with_text(bytes: &[u8], at: usize) -> bool {
    let Some(count) = bytes.get(at + 1).copied() else { return false };
    opens_with_text(bytes, at + 2 + usize::from(count), 2, MAX_SERIAL_BYTES)
}

/// The little-endian `u32` at `at`.
pub(crate) fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    let end = at.checked_add(size_of::<u32>())?;
    (end <= bytes.len()).then(|| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]))
}

/// The little-endian `u64` at `at`.
pub(crate) fn le64(bytes: &[u8], at: usize) -> Option<u64> {
    let end = at.checked_add(size_of::<u64>())?;
    (end <= bytes.len()).then(|| {
        u64::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3], bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]])
    })
}

/// The little-endian `u16` at `at`.
pub(crate) fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    let end = at.checked_add(size_of::<u16>())?;
    (end <= bytes.len()).then(|| u16::from_le_bytes([bytes[at], bytes[at + 1]]))
}

/// Read `len` bytes of a file from `offset`, refusing anything a caller's limits will not hold.
pub(crate) fn read_at<R: Read + Seek>(reader: &mut R, offset: u64, len: usize, widest: usize) -> Result<Vec<u8>> {
    if len > widest {
        return too_large("bytes of a file asked for at once, which a caller's limit will not hold");
    }
    let here = reader.stream_position().map_err(|e| io_error("locating", e))?;
    reader.seek(SeekFrom::Start(offset)).map_err(|e| io_error("reading", e))?;
    let mut bytes = vec![0u8; len];
    let read = reader.read(&mut bytes).map_err(|e| io_error("reading", e))?;
    reader.seek(SeekFrom::Start(here)).map_err(|e| io_error("restoring the read position of", e))?;
    if read != len {
        return Err(Error::Truncated("file, which ends within the bytes asked for"));
    }
    Ok(bytes)
}

/// Why a read failed: the file's own trouble, or a file that ended sooner than its numbers said it would.
fn io_error(what: &'static str, error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::UnexpectedEof => Error::Truncated("file, which ends within the bytes asked for"),
        _ => Error::Io(io::Error::other(format!("error {what} the file: {error}"))),
    }
}
