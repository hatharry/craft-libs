//! What a camera writes in a recording's own MP4, beside the trailer.
//!
//! Before the trailer, in the movie header's user-data box, an Insta360 recording keeps two things of its own:
//!
//! - `AMBA` — a frame count at a fine scale, how many video streams the file holds, and the timebase the count
//!   is reckoned in. Every file of one recording carries one, each saying how many frames *that* file holds, so
//!   this is the second place a frame count is written down. It agrees with the stretches of the recording's
//!   manifest ([`crate::insta360::manifest::Stretch`]) on every file checked here, which is how a caller tells a
//!   reading that worked from a file that lies.
//! - `nail` — one preview of the recording's finished picture: two big-endian dimensions, then the planes of a
//!   YUV 4:2:0 image. The original and its proxy of one recording hold the same preview byte for byte, so a
//!   caller holding either file holds the picture.
//!
//! Neither box is something ISO BMFF defines. Both are read here for what they say, against the footage named in
//! this crate's provenance note, and the file is walked by box header rather than by any knowledge of what a
//! camera's movie header should hold: box headers are read in place and only the two payloads named above are
//! copied out, so the cost is what a movie header costs rather than what a file of hundreds of megabytes costs.
//! A recording whose boxes are missing, or made in a shape this reader does not know, says so by giving `None`
//! — and says nothing else, because a caller that came for the trailer should still get what the trailer said.

use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

use super::error::{Error, Result, too_large};
use super::limits::Limits;
use super::trailer::{Trailer, le32, read_at};
use crate::isobmff::boxes::BoxHeader;

/// The four bytes naming the box that holds a recording's media time.
pub const SPAN_BOX: [u8; 4] = *b"AMBA";

/// The four bytes naming the box that holds a recording's thumbnail.
pub const THUMBNAIL_BOX: [u8; 4] = *b"nail";

/// Units of media time the camera counts to a frame: 256, which is what every span read here divides by evenly.
pub const UNITS_PER_FRAME: u64 = 256;

/// The four bytes an `AMBA` box of the shape read here begins with. An `AMBA` box of another shape says nothing
/// this reader can use, and is reported as no span rather than as a wrong one.
const SPAN_MARK: [u8; 4] = [0x78, 0x56, 0x34, 0x12];

/// The box a recording's movie header keeps these two boxes in.
const USER_DATA_BOX: [u8; 4] = *b"udta";

/// The box that keeps a recording's timeline.
const MOVIE_BOX: [u8; 4] = *b"moov";

/// What a recording says about its own timeline, in the boxes before its trailer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Extras {
    /// How long the file's frames span, at the camera's own timebase.
    pub span: Option<Span>,
    /// The recording's thumbnail of itself.
    pub thumbnail: Option<Thumbnail>,
}

/// What an `AMBA` box says about how long a file's frames span.
///
/// The box repeats this record once per video stream the file carries, so a two-eyed original states it twice
/// and a proxy once. The repetitions say the same span — the take's own — and this reader keeps the first of
/// them, which is what makes [`Span::frames`] and [`Span::milliseconds`] agree with the manifest's
/// ([`crate::insta360::manifest::Take::frames`]). [`Span::streams`] says how many the box actually holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Span {
    /// Media time of what the file holds, in the camera's units: 80,384 for the 314 frames of a thirteen-second
    /// take, which is 256 units to a frame.
    pub units: u64,
    /// The media timescale the units are counted in, units a second, thousandpled so its fraction survives:
    /// 6,144,042 says 6144.042 units a second. [`Span::milliseconds`] divides by this; a caller turning units
    /// into a time should follow it rather than the round frame rate, which drifts a frame over a few minutes
    /// where this does not.
    pub timescale: u64,
    /// How many video streams the file carries, which is how many times the box repeats the span: one for a
    /// proxy, which puts every lens in one frame, and one per fisheye lens for an original, which keeps its
    /// lenses apart. Where a manifest says a take's eyes are kept in separate tracks
    /// ([`crate::insta360::manifest::Take::keeps_eyes_apart`]) the two agree on every file checked.
    pub streams: u8,
}

impl Span {
    /// How many frames the file holds: [`Span::units`] at [`UNITS_PER_FRAME`] units to a frame. Every file
    /// checked counts whole frames, which is what makes the division exact; one that did not would count its
    /// last frame down.
    pub fn frames(&self) -> u64 {
        self.units / UNITS_PER_FRAME
    }

    /// What those frames span, in milliseconds: the units, at the timescale this span carries. Every file
    /// checked says the same as its manifest says its take ran for.
    pub fn milliseconds(&self) -> Option<u64> {
        if self.timescale == 0 {
            return None;
        }
        self.units.checked_mul(1_000_000)?.checked_div(self.timescale)
    }
}

/// The thumbnail image a recording keeps of its own finished picture.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Thumbnail {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The planes of a YUV 4:2:0 image — luma at full size, then the two chroma planes at half the width and
    /// half the height — as the camera wrote them. A caller that wants red, green and blue converts them where
    /// it does that for decoded frames; these are the bytes the file holds.
    pub yuv420: Vec<u8>,
}

impl Thumbnail {
    /// How many bytes the planes of a 4:2:0 image of this size need.
    pub fn plane_bytes(&self) -> Option<usize> {
        let pixels = u64::from(self.width).checked_mul(u64::from(self.height))?;
        usize::try_from(pixels + pixels / 2).ok()
    }

    /// Whether the planes hold what the stated size needs. A thumbnail short of that came out of a file the
    /// camera did not finish writing.
    pub fn complete(&self) -> bool {
        self.plane_bytes().is_some_and(|need| self.yuv420.len() == need)
    }
}

impl Trailer {
    /// What this recording's MP4 boxes say, beside what its trailer says.
    ///
    /// Nothing is reported as an error: a box that is absent, or is not of a shape this reader knows, leaves
    /// the field it would have filled as `None`. Use [`Trailer::extras_report`] where a caller wants to tell a
    /// broken box from no box at all.
    pub fn extras<R: Read + Seek>(&self, reader: &mut R, limits: &Limits) -> Extras {
        self.extras_report(reader, limits).unwrap_or_default()
    }

    /// The same, with the reason a reading gave nothing.
    pub fn extras_report<R: Read + Seek>(&self, reader: &mut R, limits: &Limits) -> Result<Extras> {
        let file_len = reader.seek(SeekFrom::End(0)).map_err(Error::Io)?;
        let end = self.start(file_len).ok_or_else(|| Error::Invalid("recording whose stated trailer is wider than its file".into()))?;
        Extras::read(reader, 0..end, limits)
    }
}

impl Extras {
    /// Read what the boxes of an MP4 say, from a file open at any position outside `range`.
    pub fn read<R: Read + Seek>(reader: &mut R, range: Range<u64>, limits: &Limits) -> Result<Extras> {
        let mut extras = Extras::default();
        let Some(movie) = sibling_payloads(reader, range, limits)?.into_iter().find(|walked| walked.kind == MOVIE_BOX).map(|walked| walked.payload)
        else {
            return Ok(extras);
        };
        let Some(data) =
            sibling_payloads(reader, movie, limits)?.into_iter().find(|walked| walked.kind == USER_DATA_BOX).map(|walked| walked.payload)
        else {
            return Ok(extras);
        };
        for walked in sibling_payloads(reader, data, limits)? {
            if walked.kind == SPAN_BOX {
                extras.span = span_of(reader, walked.payload, limits)?;
            } else if walked.kind == THUMBNAIL_BOX {
                extras.thumbnail = thumbnail_of(reader, walked.payload, limits)?;
            }
        }
        Ok(extras)
    }
}

/// One walked box: its four type bytes, and where in the file its payload is.
#[derive(Clone, Debug)]
struct Walked {
    kind: [u8; 4],
    payload: Range<u64>,
}

/// The boxes of a container, as their headers say, without copying a payload.
///
/// A box that declares itself reaching past its container ends the walk, as [`crate::isobmff::boxes::boxes`]
/// does with a slice: what
/// follows a lying size field cannot be trusted to be a box.
fn sibling_payloads<R: Read + Seek>(reader: &mut R, range: Range<u64>, limits: &Limits) -> Result<Vec<Walked>> {
    let mut out = Vec::new();
    let mut at = range.start;
    while at + 8 <= range.end {
        if out.len() >= limits.max_fields {
            return too_large("more boxes in a container than the limit allows");
        }
        let width = usize::try_from((range.end - at).min(BoxHeader::MAX_LEN as u64)).unwrap_or(BoxHeader::MAX_LEN);
        let head = read_at(reader, at, width, limits.max_box_bytes)?;
        let Ok(header) = BoxHeader::parse(&head) else { break };
        let Some(total) = header.size else { break };
        if total < header.header_len {
            return Err(Error::Invalid("box narrower than its own header".into()));
        }
        let Some(end) = at.checked_add(total) else { break };
        if end > range.end {
            break;
        }
        out.push(Walked { kind: header.kind.0, payload: at + header.header_len..end });
        at = end;
    }
    Ok(out)
}

/// The span and stream count from an `AMBA` box. A payload that is not the shape checked here tells nothing, so
/// it gives `None`.
fn span_of<R: Read + Seek>(reader: &mut R, payload: Range<u64>, limits: &Limits) -> Result<Option<Span>> {
    let Some(bytes) = payload_bytes(reader, payload, 44, limits.max_box_bytes)? else {
        return Ok(None);
    };
    if !bytes.starts_with(&SPAN_MARK) {
        return Ok(None);
    }
    let (Some(timescale), Some(units), Some(streams)) = (le32(&bytes, 16), le32(&bytes, 40), bytes.get(10).copied()) else {
        return Ok(None);
    };
    Ok(Some(Span { units: u64::from(units), timescale: u64::from(timescale), streams }))
}

/// The size and planes from a `nail` box: two big-endian dimensions, then the picture.
fn thumbnail_of<R: Read + Seek>(reader: &mut R, payload: Range<u64>, limits: &Limits) -> Result<Option<Thumbnail>> {
    let Some(head) = payload_bytes(reader, payload.clone(), 8, limits.max_box_bytes)? else {
        return Ok(None);
    };
    let (width, height) = (be32(&head, 0), be32(&head, 4));
    let preview = Thumbnail { width, height, yuv420: Vec::new() };
    let Some(planes) = preview.plane_bytes() else {
        return Ok(None);
    };
    if planes > limits.max_thumbnail_bytes {
        return too_large("recording thumbnail larger than the limit allows");
    }
    let hand = planes.min(usize::try_from(payload.end.saturating_sub(payload.start + 8)).unwrap_or(planes));
    let body = payload_bytes(reader, payload.start + 8..payload.end, hand, limits.max_thumbnail_bytes)?;
    // A file that ends inside a picture still holds a picture up to where it ends, so what arrived is handed
    // over with its size, rather than dropped: `Thumbnail::complete` says whether it is whole.
    Ok(body.map(|yuv420| Thumbnail { width, height, yuv420 }))
}

/// A payload's bytes, when it is at least `need` bytes wide: `None` when the box is thinner than that, so a
/// caller reports the box as saying nothing rather than reading past it.
fn payload_bytes<R: Read + Seek>(reader: &mut R, payload: Range<u64>, need: usize, widest: usize) -> Result<Option<Vec<u8>>> {
    let width =
        usize::try_from(payload.end.saturating_sub(payload.start)).map_err(|_| Error::TooLarge("box payload wider than this build can hold"))?;
    (width >= need).then(|| read_at(reader, payload.start, need, widest)).transpose()
}

/// The big-endian `u32` at `at`.
fn be32(bytes: &[u8], at: usize) -> u32 {
    bytes.get(at..at + size_of::<u32>()).and_then(|four| <[u8; 4]>::try_from(four).ok()).map_or(0, u32::from_be_bytes)
}
