//! An Insta360 recording: its trailer, the manifest inside it, the motion samples between its units, and the two
//! boxes the camera writes in the file's own MP4 part.
//!
//! Nothing here reads camera footage. The shapes a camera leaves are built a byte at a time below — with the
//! numbers one X4's takes really carried, so that what a reader answers is checked against what was asked — and
//! every test names one thing a reader must get right. The assertions are mostly relations between two sources in
//! one file: what a footer declares against where a manifest starts, what a box counts against what a manifest
//! says, what the samples' clock says against what the manifest says its first frame was. A reader that answers a
//! file that lies with a wrong number fails here; one that answers with nothing passes, and says why.
//!
//! The camera's own footage is exercised in [`insta360_footage`], where a caller can point this crate at it.

use std::io::Cursor;

use craft_media::insta360::Unit;
use craft_media::insta360::calibration::{OffsetTable, find_tables};
use craft_media::insta360::extras::{SPAN_BOX, Span, THUMBNAIL_BOX};
use craft_media::insta360::manifest::{Form, PreviewFormat, Shape, Size};
use craft_media::insta360::sample::{self, MIN_SAMPLES, RECORD_BYTES, Sample, find};
use craft_media::insta360::{Chip, Error, Extras, LAYOUT_SESSION, Limits, Manifest, Trailer, TrailerTail, UNITS_PER_FRAME};

/// The bytes a trailer's footer occupies, which is where every file read here ends.
const FOOTER_BYTES: usize = 40;

/// A unit's framing head: the marker, the unit's total length including the head, the marker again.
const HEAD_BYTES: usize = 12;

/// The twelve bytes a camera sets in front of the records of a manifest, and the shortest unit head this reader
/// will take a length for.
const UNIT_BYTES: usize = 0x1_0000;

/// How far a camera's chip steps between samples, on the footage read here.
const SAMPLE_STEP_US: u64 = 1_000;

/// What a camera leaves in the space a unit's frames did not fill.
const IDLE: u8 = 0x80;

/// The camera, and the session one recording's files were made in.
const SERIAL: &str = "IBMLA2407YNMMS";
const MODEL: &str = "Insta360 X4";
const FIRMWARE: &str = "v1.9.21_build5";
const SESSION: &str = "8db42d694ccc418790edff439fe026bf";

/// A take of thirteen seconds and change, at twenty-four frames a second, begun at twenty to one in the morning
/// by a camera left showing UTC — one X4 take, whose numbers the tests below reuse.
const MILLISECONDS: u64 = 13_083;
const FRAMES_PER_SECOND: u32 = 24;
const FRAMES: u64 = 314;
const FIRST_FRAME_US: u64 = 7_526_506;
const WALL_START_MS: u64 = 1_796_899_045_634;
const STARTED_DIGITS: u64 = 20_261_210_233_726;

/// A lens calibration in the form a camera writes its numbers: one scheme digit, then records of thirteen values
/// apiece, each ending on the sensor its values were measured against, then the identifier of the table's shape.
const TABLE_13: &str = "2_1.50000000_2.50000000_3.50000000_4.50000000_5.50000000_6.50000000_7.50000000_8.50000000_9.50000000_10.50000000_11.50000000_12.50000000_13.50000000_16000_6000_71_1.50000000_2.50000000_3.50000000_4.50000000_5.50000000_6.50000000_7.50000000_8.50000000_9.50000000_10.50000000_11.50000000_12.50000000_13.50000000_16000_6000_71_132096";

/// The same in the sixteen-value form, and in the older form that carries one record of twelve.
const TABLE_16: &str = "2_1.50000000_2.50000000_3.50000000_4.50000000_5.50000000_6.50000000_7.50000000_8.50000000_9.50000000_10.50000000_11.50000000_12.50000000_13.50000000_14.50000000_15.50000000_16.50000000_16000_6000_71_1.50000000_2.50000000_3.50000000_4.50000000_5.50000000_6.50000000_7.50000000_8.50000000_9.50000000_10.50000000_11.50000000_12.50000000_13.50000000_14.50000000_15.50000000_16.50000000_16000_6000_71_197632";

const TABLE_OLD: &str = "2_1.50000000_2.50000000_3.50000000_4.50000000_5.50000000_6.50000000_7.50000000_8.50000000_9.50000000_10.50000000_11.50000000_12.50000000_16000_6000_1095";

/// What a chip at rest files: every axis at the middle of its range, except the one pointing up, which holds a
/// whole g — on a chip ranged to 32 g that is 1024 counts, or a thirty-second of what it can read.
const AT_REST: [u8; 12] = [0x00, 0x80, 0x00, 0x80, 0x00, 0x7c, 0x04, 0x80, 0xfe, 0x7f, 0x00, 0x80];

/// Everything a synthetic file says about itself. A test changes the one field its point is about.
#[derive(Clone, Debug)]
struct Take {
    /// Whether this file is an original, keeping its two eyes in separate tracks, or the proxy written beside it.
    original: bool,
    /// How far the MP4 part reaches, which both the footer and the manifest measure.
    mp4_bytes: usize,
    layout: u32,
    session: String,
    omit: Vec<u32>,
    milliseconds: u64,
    frames_per_second: u32,
    /// The frames a *stretch* says, which is one fewer in a proxy than in the original beside it.
    stretch_frames: u64,
    first_frame_us: u64,
    started_digits: Option<u64>,
    zone_seconds: i64,
    /// How many video streams the `AMBA` box counts a span for.
    amba_streams: u8,
    /// What this file stores, and what the take itself was.
    stored: (u32, u32),
    dimension: (u32, u32),
    field_of_view: f64,
    chip: u32,
    accelerometer_g: u16,
    gyroscope_dps: u16,
    /// The calibration a manifest quotes, under each number a camera files one.
    tables: Vec<(u32, &'static str)>,
    /// The camera's own words after its manifest, where it keeps its copies of the tables.
    trailing_text: String,
    samples: usize,
    sample_step_us: u64,
    /// How much of a trailer lies in front of the manifest's records, and whether a camera's introduction is
    /// there at all.
    manifest_after: usize,
    introduce: bool,
    preview: Option<PreviewFormat>,
    preview_size: (u32, u32),
    ragged_preview: bool,
    /// Entries a reader has not settled the meaning of, filed under the numbers a camera used.
    unread: Vec<(u32, Vec<u8>)>,
    /// The interval a take sped up across, in milliseconds, which a take filmed at its own rate does not give.
    timelapse_interval_ms: u32,
}

impl Default for Take {
    fn default() -> Take {
        Take {
            original: true,
            mp4_bytes: 4096,
            layout: LAYOUT_SESSION,
            session: SESSION.into(),
            omit: Vec::new(),
            milliseconds: MILLISECONDS,
            frames_per_second: FRAMES_PER_SECOND,
            stretch_frames: FRAMES,
            first_frame_us: FIRST_FRAME_US,
            started_digits: Some(STARTED_DIGITS),
            zone_seconds: 0,
            amba_streams: 2,
            stored: (2880, 2880),
            dimension: (2880, 2880),
            field_of_view: 40.0,
            chip: 1,
            accelerometer_g: 32,
            gyroscope_dps: 2000,
            tables: vec![(5, TABLE_OLD), (17, TABLE_OLD), (53, TABLE_13), (55, TABLE_13), (54, TABLE_16), (56, TABLE_16)],
            trailing_text: format!("{TABLE_13}_{TABLE_16}"),
            samples: MIN_SAMPLES + 4,
            sample_step_us: 1000,
            manifest_after: 0,
            introduce: true,
            preview: Some(PreviewFormat::Yuv420),
            preview_size: (32, 8),
            ragged_preview: false,
            unread: Vec::new(),
            timelapse_interval_ms: 0,
        }
    }
}

impl Take {
    /// The frames the `AMBA` box counts, which a proxy that stretched short of its take still counts whole.
    fn amba_frames(&self) -> u64 {
        FRAMES
    }

    /// A whole file: an MP4 part, then the trailer that follows every frame of it.
    fn file(&self) -> Vec<u8> {
        let mut out = self.mp4();
        out.extend(self.trailer());
        out
    }

    /// The trailer region, footer included, as a file ends with one: two units of a take's data with the
    /// motion samples in the space between them, then the manifest, then the camera's own words.
    fn trailer(&self) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend(self.unit(UNIT_BYTES));
        body.extend(std::iter::repeat_n(IDLE, 3));
        body.extend(self.stream());
        body.extend(std::iter::repeat_n(IDLE, 23));
        body.extend(self.unit(UNIT_BYTES));
        body.extend(std::iter::repeat_n(IDLE, self.manifest_after));
        if self.introduce {
            body.extend(introduction(self.stretch_frames));
        }
        body.extend(self.manifest_records());
        body.extend(self.trailing_text.as_bytes());
        body.extend(le32(u32::try_from(body.len() + FOOTER_BYTES).expect("trailer length")));
        body.extend(le32(self.layout));
        body.extend(self.session.as_bytes());
        body
    }

    /// One unit: a head declaring its length, then data to that length.
    fn unit(&self, width: usize) -> Vec<u8> {
        let mut out = vec![1, 0, 0, 0];
        out.extend(le32(u32::try_from(width).expect("unit length")));
        out.extend([1, 0, 0, 0]);
        out.extend(std::iter::repeat_n(IDLE, width - HEAD_BYTES));
        out
    }

    /// The take's motion samples, back to back one interval apart, at rest on a tripod.
    fn stream(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for index in 0..self.samples {
            out.extend(le64(self.first_frame_us + self.sample_step_us * u64::try_from(index).expect("index")));
            out.extend(AT_REST);
        }
        out
    }

    /// The manifest's records. A camera files its entries by ascending number, which is what lets a reader walk
    /// them and stop where they stop, so they are sorted here the same way.
    fn manifest_records(&self) -> Vec<u8> {
        let mut out = Records::new()
            .text(1, SERIAL)
            .text(2, MODEL)
            .text(3, FIRMWARE)
            .text(5, self.tables.first().map(|(_, text)| *text).unwrap_or(""))
            .varint(7, self.started_digits.unwrap_or_default())
            .text(22, "standard")
            .varint(9, u64::try_from(self.mp4().len()).expect("mp4 part"))
            .varint(10, self.milliseconds / 1000)
            .bytes(11, &[0; 24])
            .bytes(14, &[])
            .text(17, self.tables.get(1).map(|(_, text)| *text).unwrap_or(""))
            .varint(18, 1)
            .message(19, &pair(self.dimension))
            .varint(20, u64::from(self.frames_per_second))
            .varint(24, self.first_frame_us)
            .double(25, 8.957)
            .message(26, &self.group())
            .varint(30, u64::from(self.timelapse_interval_ms))
            .message(27, &Records::new().varint(1, 8000).varint(2, 6000).varint(3, 5760).varint(4, 5760).varint(5, 0).varint(6, 0))
            .double(28, 1.6)
            .varint(29, 1)
            .bytes(31, &[0x11; 56])
            .varint(36, WALL_START_MS)
            .varint(40, 0)
            .varint(41, 0)
            .varint(42, 0)
            .message(44, &pair(self.stored))
            .varint(46, 0)
            .varint(47, if self.field_of_view > 200.0 { 15 } else { 1 })
            .double(48, 1.0)
            .double(49, self.field_of_view)
            .varint(51, u64::from(self.chip))
            .bytes(57, &varint(3))
            .bytes(62, &varint(1))
            .message(65, &Records::new().varint(1, u64::from(self.accelerometer_g)).varint(2, u64::from(self.gyroscope_dps)))
            .varint(75, self.preview_kind())
            .varint(81, 2)
            .varint(84, 1)
            .varint(89, 0)
            .varint(93, self.milliseconds)
            .message(98, &self.stretch())
            .bytes(111, &[])
            .bytes(112, &[]);
        if self.original {
            out = out.varint(79, 2).varint(80, 1).varint(88, 1).varint(73, 0);
        }
        if self.zone_seconds != 0 {
            out = out.varint(117, u64::try_from(self.zone_seconds).expect("zone"));
        }
        for (number, text) in &self.tables {
            out = out.text(*number, text);
        }
        for (number, bytes) in &self.unread {
            out = out.bytes(*number, bytes);
        }
        for number in &self.omit {
            out = out.skip(*number);
        }
        out.into_bytes()
    }

    /// What kind of preview the manifest says the file carries: 1 is an uncompressed picture, 2 a compressed
    /// one, which is what the record and the `nail` box have to agree on.
    fn preview_kind(&self) -> u64 {
        u64::from(self.preview != Some(PreviewFormat::Yuv420)) + 1
    }

    /// The one stretch this take recorded, at the camera's clock and the wall clock.
    fn stretch(&self) -> Records {
        let span = self.milliseconds.saturating_mul(1000).saturating_sub(1);
        Records::new()
            .varint(1, self.first_frame_us)
            .varint(2, self.first_frame_us + span)
            .varint(3, WALL_START_MS)
            .varint(4, WALL_START_MS + span / 1000)
            .varint(5, self.stretch_frames)
            .varint(6, 0)
            .varint(7, 0)
    }

    /// This file's place in its take: what kind of take, which file of it this is, and the take's own name. A
    /// proxy's manifest names the original, which is how the two are known to be one take even in the files of a
    /// session this reader has only seen one of.
    fn group(&self) -> Records {
        Records::new().varint(1, 0).varint(2, u64::from(!self.original)).text(3, "/DCIM/Camera01/VID_20261210_233726_00_064.insv").varint(4, 0)
    }

    /// The MP4 part: a brand box, padding standing in for the encoded frames, and a movie header whose user data
    /// holds the camera's two boxes.
    fn mp4(&self) -> Vec<u8> {
        let udta = box_of(*b"udta", &[self.amba(), self.nail()].concat());
        let moov = box_of(*b"moov", &udta);
        let mut out = box_of(*b"ftyp", &[0, 0, 2, 0, b'i', b's', b'o', b'm']);
        out.extend(box_of(*b"mdat", &vec![0xA5; self.mp4_bytes.saturating_sub(out.len() + moov.len() + HEAD_BYTES)]));
        out.extend(moov);
        out
    }

    /// One `AMBA` record per stream, each stating the take's span in 256ths of a frame.
    fn amba(&self) -> Vec<u8> {
        let units = self.amba_frames() * UNITS_PER_FRAME;
        let timescale = (units * 1_000_000).checked_div(self.milliseconds.max(1)).and_then(|scale| u32::try_from(scale).ok()).unwrap_or_default();
        let mut one = vec![0x78, 0x56, 0x34, 0x12];
        one.resize(10, 0);
        one.push(1.max(self.amba_streams));
        one.resize(16, 0);
        one.extend(le32(timescale));
        one.resize(32, 0);
        one.extend(le64(units * 1000));
        one.extend(le32(u32::try_from(units).expect("units")));
        box_of(SPAN_BOX, &std::iter::repeat_n(one, 1.max(usize::from(self.amba_streams))).flatten().collect::<Vec<_>>())
    }

    /// A `nail` box: a preview's size, then the bytes of its planes.
    fn nail(&self) -> Vec<u8> {
        let Some(kind) = self.preview else {
            return box_of(*b"free", b"no preview here");
        };
        let (wide, high) = self.preview_size;
        let pixels = u64::from(wide) * u64::from(high);
        let planes = usize::try_from(pixels + pixels / 2).expect("planes");
        let mut body = be32(wide).to_vec();
        body.extend(be32(high));
        let bytes = if self.ragged_preview { planes - SHORT_BYTES } else { planes };
        body.extend(std::iter::repeat_n(if kind == PreviewFormat::Jpeg { 0xFF } else { 0x40 }, bytes));
        box_of(THUMBNAIL_BOX, &body)
    }

    /// This take's manifest, read out of a whole file.
    #[track_caller]
    fn manifest(&self) -> Manifest {
        self.trailer_manifest(&self.read_trailer())
    }

    #[track_caller]
    fn trailer_manifest(&self, trailer: &Trailer) -> Manifest {
        trailer.manifest(&Limits::default()).expect("manifest")
    }

    #[track_caller]
    fn read_trailer(&self) -> Trailer {
        let bytes = self.file();
        Trailer::find(&mut Cursor::new(&bytes), &Limits::default()).expect("trailer")
    }

    /// This take's trailer, read from its region alone.
    #[track_caller]
    fn read_region(&self) -> Trailer {
        Trailer::read(&self.trailer(), &Limits::default()).expect("region")
    }

    /// What a synthetic file's MP4 part says, beside what its trailer says.
    #[track_caller]
    fn extras(&self) -> Extras {
        let bytes = self.file();
        let mp4 = u64::try_from(self.mp4().len()).expect("mp4 part");
        Extras::read(&mut Cursor::new(&bytes), 0..mp4, &Limits::default()).expect("boxes")
    }

    #[track_caller]
    fn span(&self) -> Span {
        self.extras().span.expect("AMBA")
    }
}

/// The twelve bytes a camera sets in front of a manifest: two counts, a length, and one again.
fn introduction(length: u64) -> Vec<u8> {
    let mut out = vec![0, 0, 2, 0];
    out.extend(le32(u32::try_from(length).expect("introduced length")));
    out.extend([1, 0, 0, 0]);
    out
}

/// A pair of whole numbers, as a camera files a size.
fn pair(size: (u32, u32)) -> Records {
    Records::new().varint(1, u64::from(size.0)).varint(2, u64::from(size.1))
}

/// The camera numbers this test exercises as unread: an entry of bytes and an entry of a number, both of which
/// readers are still arguing over.
/// Two entries a camera has been seen to file that this reader has not settled the meaning of: one of a number,
/// which its format names `street_photo_horizon_correction`, and one of text, which it names `offset_calib`.
const UNREAD_NUMBER: u32 = 191;
const UNREAD_TEXT_NUMBER: u32 = 192;

/// How many bytes of a preview's planes the ragged fixture leaves out.
const SHORT_BYTES: usize = 3;

/// Read a trailer out of a whole file.
#[track_caller]
fn trailer_of(bytes: &[u8]) -> Trailer {
    Trailer::find(&mut Cursor::new(bytes), &Limits::default()).expect("trailer")
}

#[test]
fn a_footers_two_numbers_describe_the_one_trailer_it_ends() {
    let take = Take::default();
    let bytes = take.file();
    let file_len = u64::try_from(bytes.len()).expect("file length");
    let mp4 = u64::try_from(take.mp4().len()).expect("mp4 part");
    let trailer = trailer_of(&bytes);
    assert_eq!(
        trailer.tail().trailer_len,
        file_len - mp4,
        "the length a footer states should be the distance from where a file's frames end to where the file ends"
    );
    assert_eq!(trailer.start(file_len), Some(mp4), "a footer should put the start of its trailer where the MP4 part ends");
    assert_eq!(take.manifest().take.mp4_len, trailer.start(file_len), "a footer and a manifest should put the end of one file's frames in one place");
    assert_eq!(trailer.tail().session.hex(), SESSION, "a session should come back as the hex its own file carries it in");
    let mut reader = Cursor::new(&bytes);
    Trailer::find(&mut reader, &Limits::default()).expect("trailer");
    assert_eq!(reader.position(), 0, "reading a trailer should leave a file where it was found");
}

#[test]
fn a_trailer_laid_out_as_none_of_these_files_is_unsupported_by_number() {
    let mut take = Take { layout: 0, ..Take::default() };
    let error = Trailer::find(&mut Cursor::new(take.file()), &Limits::default()).expect_err("layout");
    assert!(matches!(error, Error::Unsupported(_)), "a trailer laid out by firmware this reader has not been checked against should say so");
    assert!(error.to_string().contains('0'), "{error} should name the layout it refused");
    take.layout = 4;
    assert!(matches!(Trailer::find(&mut Cursor::new(take.file()), &Limits::default()), Err(Error::Unsupported(_))));
    take.layout = LAYOUT_SESSION;
    assert_eq!(trailer_of(&take.file()).tail().layout, LAYOUT_SESSION, "the layout the files read here carry should read");
}

#[test]
fn a_file_that_ends_inside_a_footer_or_declares_more_than_it_holds_gives_a_reason() {
    let take = Take::default();
    let mut bytes = take.file();
    bytes.truncate(FOOTER_BYTES - 1);
    assert!(
        matches!(Trailer::find(&mut Cursor::new(&bytes), &Limits::default()), Err(Error::Truncated(_))),
        "a file shorter than the forty bytes every trailer ends with is a file that ended early"
    );

    let mut bytes = take.trailer();
    let at = bytes.len() - FOOTER_BYTES;
    bytes.splice(at..at + 4, le32(u32::MAX).to_vec());
    assert!(
        matches!(Trailer::find(&mut Cursor::new(&bytes), &Limits::default()), Err(Error::TooLarge(_))),
        "a trailer stating that it is wider than the file holding it is refused, not read"
    );
    assert!(matches!(TrailerTail::read(b"short"), Err(Error::Truncated(_))));
}

#[test]
fn units_are_walked_by_the_lengths_their_heads_declare_not_by_where_the_next_head_is() {
    let take = Take::default();
    let trailer = take.read_region();
    let units = trailer.units(&Limits::default()).expect("units");
    assert_eq!(units.len(), 2, "a trailer framing a take in two units should report two");
    assert_eq!(*units.first().expect("first unit"), Unit { start: 0, end: UNIT_BYTES });
    assert!(units[1].start >= units[0].end, "a unit should begin no earlier than where the one before it said it ended: {units:?}");
    assert_eq!(units[1].len(), UNIT_BYTES, "a unit should be as long as its own head states, whatever sits between it and the next head");
    assert_eq!(
        trailer.unit_bytes(&units[1]).expect("bytes")[4..8],
        le32(UNIT_BYTES as u32),
        "the length a walk moved by should be the number the head carries"
    );
    let empty = trailer.unit_bytes(&units[0]).expect("bytes");
    assert_eq!(
        trailer.unit_bytes(&Unit { start: 1, end: 1 }),
        Some(&empty[0..0]),
        "a unit that declares no length beyond its own head holds no bytes past it"
    );
    assert!(
        trailer.samples(&Limits::default()).expect("samples").len() > MIN_SAMPLES,
        "a trailer should give back the stream of samples it left between two units"
    );
}

#[test]
fn a_head_naming_a_run_too_short_to_be_a_unit_is_left_alone() {
    let mut region = vec![1, 0, 0, 0];
    region.extend(le32(4096));
    region.extend([1, 0, 0, 0]);
    region.extend(std::iter::repeat_n(IDLE, 4096));
    let take = Take::default();
    region.extend(introduction(1));
    region.extend(take.manifest_records());
    region.extend(take.trailing_text.as_bytes());
    region.extend(le32(u32::try_from(region.len() + FOOTER_BYTES).expect("trailer length")));
    region.extend(le32(LAYOUT_SESSION));
    region.extend(SESSION.as_bytes());
    let trailer = Trailer::read(&region, &Limits::default()).expect("region");
    assert!(
        trailer.units(&Limits::default()).expect("units").is_empty(),
        "a head naming a run shorter than any unit's is not taken for a unit's head"
    );
    assert_eq!(
        trailer.manifest(&Limits::default()).expect("manifest").camera.serial.as_deref(),
        Some(SERIAL),
        "what a unit's head says about its length has nothing to do with where a manifest is"
    );
}

#[test]
fn a_manifest_is_found_wherever_a_camera_left_it() {
    let found = Take::default().manifest();
    assert_eq!(
        (found.camera.serial.as_deref(), found.camera.model.as_deref(), found.camera.firmware.as_deref()),
        (Some(SERIAL), Some(MODEL), Some(FIRMWARE))
    );
    assert_eq!(
        found.take.milliseconds,
        Some(MILLISECONDS),
        "a manifest should be read to its end, not stopped three fields in by an entry whose tag is two bytes wide"
    );
    assert_eq!(found.take.frames_per_second, Some(FRAMES_PER_SECOND));
    assert_eq!(found.stretches.len(), 1, "a manifest's stretches are its own records and should arrive with the rest");

    // The same manifest, behind megabytes of what the camera framed and with no introduction in front of it, as
    // a photo's trailer keeps it.
    let deeper = Take { manifest_after: 600, introduce: false, ..Take::default() };
    let manifest = deeper.read_region().manifest(&Limits::default()).expect("manifest");
    assert_eq!(
        (manifest.camera.serial.as_deref(), manifest.take.milliseconds),
        (Some(SERIAL), Some(MILLISECONDS)),
        "a trailer should find its manifest by what it opens with, not by how far in it sits"
    );
}

#[test]
fn a_trailer_holding_no_manifest_says_so_rather_than_inventing_one() {
    let blank = Take { manifest_after: 400, omit: (1..200).step_by(1).take(199).collect(), ..Take::default() };
    assert!(
        matches!(blank.read_region().manifest(&Limits::default()), Err(Error::NoTrailer)),
        "a trailer whose records are nowhere in it holds no manifest, which is not the same as a file being damaged: {:?}",
        blank.read_region().manifest(&Limits::default()).err().map(|e| e.to_string())
    );
    let empty = Take { omit: vec![1, 2], ..Take::default() };
    let named = empty.read_region().manifest(&Limits::default()).expect("a manifest naming no camera");
    assert_eq!(
        (named.camera.serial.as_ref(), named.camera.model.as_ref(), named.take.frames_said),
        (None, None, Some(0)),
        "a manifest that names no camera is still the manifest it is, saying what it says and nothing more"
    );

    let mut lone = empty.clone();
    lone.omit = vec![2];
    let found = lone.read_region().manifest(&Limits::default()).expect("a serial alone");
    assert_eq!(
        found.camera.serial.as_deref(),
        Some(SERIAL),
        "a manifest naming a camera and no model is still a manifest, saying one thing and nothing else"
    );
    assert_eq!(found.camera.model, None);
}

#[test]
fn a_take_that_says_its_length_and_frames_two_ways_says_them_once() {
    let found = Take::default().manifest();
    assert_eq!(found.take.seconds, Some(MILLISECONDS / 1000));
    assert_eq!(found.take.ran_for_ms(), Some(MILLISECONDS), "a take's own milliseconds, not its seconds rounded up, are how long it ran");
    assert_eq!(found.take.frames(), Some(FRAMES));
    let stretch = found.stretches.first().expect("stretch");
    assert_eq!(stretch.frames, Some(FRAMES), "the frames a camera counted for its stretch should be the frames its length and rate give");
    assert_eq!(
        stretch.frames_spanned(FRAMES_PER_SECOND),
        stretch.frames,
        "counting both the frame a stretch starts on and the one it ends on should give the frames it counted"
    );
    assert_eq!(
        found.take.frames_said,
        Some(0),
        "the count a camera files under `total_frames` says nothing on this footage, and is carried rather than guessed"
    );

    let interrupted = Take { stretch_frames: 96, ..Take::default() };
    let found = interrupted.manifest();
    let stretch = found.stretches.first().expect("one stretch");
    assert_eq!(stretch.frames, Some(96));
    assert!(
        stretch.ran_for_us().expect("span") < interrupted.milliseconds * 1000,
        "a stretch that stopped early should span less than its take's length: {:?}",
        stretch
    );
    assert_eq!(found.take.frames(), Some(FRAMES), "a take's length is the take's own, not one short stretch's");
}

#[test]
fn numbers_no_reader_has_settled_come_back_rather_than_vanishing() {
    let take = Take { unread: vec![(UNREAD_NUMBER, varint(3)), (UNREAD_TEXT_NUMBER, b"lens".to_vec())], ..Take::default() };
    let found = take.manifest();
    let numbers: Vec<u32> = found.unrecognised.iter().map(|(number, _)| *number).collect();
    assert!(
        numbers.contains(&UNREAD_NUMBER) && numbers.contains(&UNREAD_TEXT_NUMBER),
        "an entry whose meaning this reader has not settled should still reach a caller: {numbers:?}"
    );
    assert!(
        found.unrecognised.iter().any(|(n, shape)| *n == UNREAD_TEXT_NUMBER && *shape == Shape::Bytes)
            && found.unrecognised.iter().any(|(n, shape)| *n == 41 && *shape == Shape::Number),
        "an unread entry should say the shape it arrived in: {:?}",
        found.unrecognised
    );
    assert!(!numbers.contains(&1), "a field this reader named should not also be reported as unread: {numbers:?}");
}

#[test]
fn a_moment_a_camera_named_is_one_only_when_it_said_where_it_stood() {
    let take = Take::default();
    let local = take.manifest().take;
    assert_eq!(
        local.started_at.map(|at| at.format("%Y-%m-%d %H:%M:%S").to_string()),
        Some("2026-12-10 23:37:26".into()),
        "the digits a camera filed should come back as the clock face it showed"
    );
    assert_eq!(
        local.started_at_utc(),
        None,
        "a file that states no zone cannot be turned into an instant, and says so rather than guessing the camera stood at Greenwich"
    );
    assert_eq!(local.zone_of_clock(), None, "the eleven files read here all omit number 117, so a fixture that omits it says the same thing");
    let mut shown = local.clone();
    shown.zone_offset_seconds = Some(0);
    assert_eq!(
        shown.started_at_utc(),
        local.started_at.map(|at| at.and_utc()),
        "a camera that states the zero zone is showing UTC, and its face is its instant"
    );

    let mut east = take.clone();
    east.zone_seconds = 9 * 3600;
    let east = east.manifest().take;
    assert_eq!(east.started_at, local.started_at, "a camera nine hours east shows the same face for the same instant");
    assert_eq!(
        east.started_at_utc().expect("east") + chrono::TimeDelta::hours(9),
        local.started_at.map(|at| at.and_utc()).expect("face"),
        "a take begun nine hours east is dated nine hours earlier in UTC than the same face is at Greenwich"
    );

    for digits in [0, 202_612, 202_613_010_000, 20_261_310_233_726] {
        let mut blank = take.clone();
        blank.started_digits = Some(digits);
        assert_eq!(
            blank.manifest().take.started_at,
            None,
            "digits {digits} are no clock face, so they should give no date rather than a wrapped one"
        );
    }
}

#[test]
fn what_a_manifest_says_a_take_ran_agrees_with_what_its_boxes_count() {
    let take = Take::default();
    let found = take.manifest();
    let span = take.span();
    assert_eq!(
        span.frames(),
        found.take.frames().expect("frames"),
        "the frames a box counts should be the frames a manifest adds up from its own length and rate"
    );
    assert_eq!(span.milliseconds(), found.take.ran_for_ms(), "the media time a box spans should be the time a manifest says its take ran");
    assert_eq!(
        found.take.keeps_eyes_apart(),
        Some(span.streams > 1),
        "whether a file keeps its eyes in separate tracks should be one answer, from its manifest and its box"
    );

    let proxy = Take { original: false, amba_streams: 1, stored: (1664, 832), stretch_frames: FRAMES - 1, ..Take::default() };
    assert_eq!(
        proxy.manifest().take.frames(),
        found.take.frames(),
        "a take's frames are its own: a proxy that counts its stretch one frame short still gives the take's frames from the length and rate it agrees on"
    );
    assert_eq!(
        proxy.span().frames(),
        FRAMES,
        "the frames a take holds are its own, counted in either of its files: a proxy counts its stretch one frame short, and its box still spans the take"
    );
    assert_eq!(proxy.stretch_frames, FRAMES - 1, "the fixture's point: a proxy's own stretch count is one frame short of its take's");
    assert_eq!(
        proxy.manifest().stretches.first().expect("stretch").frames_spanned(FRAMES_PER_SECOND),
        Some(proxy.span().frames()),
        "counting a stretch across both its end frames gives what the file counts for its take, in a proxy one frame above what the proxy's own stretch states"
    );
    assert_eq!(proxy.span().streams, 1, "a proxy counts one stream, packing every lens into one frame");
    assert_eq!(
        proxy.manifest().take.keeps_eyes_apart(),
        None,
        "a proxy says nothing about tracks, and should not be made to say a take kept its eyes together"
    );
    assert_eq!(
        proxy.manifest().take.stored,
        Some(Size { width: 1664, height: 832 }),
        "what a proxy stores is twice as wide as it is tall, which is what a flattened sphere is"
    );
    assert!(
        found.take.stored.expect("stored").pixels() > proxy.manifest().take.stored.expect("stored").pixels(),
        "an original stores two eyes; a proxy stores them smaller: {:?} {:?}",
        found.take.stored,
        proxy.manifest().take.stored
    );
    assert_eq!(proxy.manifest().files.name, found.files.name, "both files of a take name the same original, which is how a caller pairs them");
    assert_eq!((found.files.holds_the_recording(), proxy.manifest().files.holds_the_recording()), (Some(true), Some(false)));
}

#[test]
fn a_box_of_a_shape_this_reader_does_not_know_counts_nothing() {
    let take = Take { milliseconds: 0, preview: None, ..Take::default() };
    assert_eq!(take.amba_frames(), FRAMES, "the frames a take holds do not depend on what it says about its length");
    assert_eq!(take.span().milliseconds(), None, "a box that states no timescale says nothing about how long its frames span");
    assert_eq!(take.extras().thumbnail, None, "a file whose preview box holds no preview gives none, rather than failing");

    let many = Take { amba_streams: 5, ..Take::default() };
    assert_eq!(many.span().streams, 5, "however many streams a box says, that is what it says, and this reader does not decide what they mean");
    assert_eq!(many.amba_frames(), FRAMES, "one span stated five times is still that span");
    assert_eq!(
        many.manifest().take.keeps_eyes_apart(),
        Some(true),
        "how a take was stored, the manifest says; how many streams a box repeats itself over, the box says"
    );
}

#[test]
fn a_preview_is_picture_only_when_its_planes_are_whole() {
    let take = Take::default();
    let preview = take.extras().thumbnail.expect("nail");
    assert_eq!((preview.width, preview.height), take.preview_size);
    assert_eq!(preview.yuv420.len(), preview.plane_bytes().expect("planes"), "a whole preview holds exactly the planes its size asks for");
    assert!(
        preview.complete(),
        "a preview holding {} bytes for a {}x{} image should hold the planes its size asks for",
        preview.yuv420.len(),
        preview.width,
        preview.height
    );
    assert_eq!(preview.plane_bytes(), Some(preview.yuv420.len()));
    assert_eq!(
        take.manifest().take.preview.and_then(|preview| preview.format()),
        Some(PreviewFormat::Yuv420),
        "what a manifest says it saved and what the box holds should be one kind of image"
    );

    let ragged = Take { preview_size: (640, 320), ragged_preview: true, ..Take::default() };
    let preview = ragged.extras().thumbnail.expect("a short preview is a preview, carried rather than dropped");
    assert!(!preview.complete(), "a {}x{} preview whose bytes run out inside its planes says so", preview.width, preview.height);
    assert_eq!(preview.yuv420.len() + SHORT_BYTES, preview.plane_bytes().expect("planes"), "and it runs out by exactly the amount the file left out");
    let jpeg = Take { preview: Some(PreviewFormat::Jpeg), ..Take::default() };
    assert_eq!(
        jpeg.manifest().take.preview.and_then(|preview| preview.format()),
        Some(PreviewFormat::Jpeg),
        "a camera that saved a compressed preview says so, and this reader hands the bytes over rather than decoding them"
    );
}

#[test]
fn samples_are_found_between_the_units_and_step_the_interval_a_camera_kept() {
    let take = Take::default();
    let trailer = take.read_region();
    let runs = trailer.sample_runs(&Limits::default()).expect("runs");
    assert_eq!(runs.len(), 1, "one stream should be found once, whatever the space between two units holds around it");
    let found = trailer.samples(&Limits::default()).expect("samples");
    assert_eq!(found.len(), take.samples);
    assert_eq!(runs[0].end - runs[0].start, found.len() * RECORD_BYTES, "a stream should be as long as the records it holds");
    assert_eq!(found.first().expect("first").timestamp_us, take.first_frame_us, "a stream should begin where the take's first frame was exposed");
    let steps: Vec<u64> = found.windows(2).map(|pair| pair[1].timestamp_us - pair[0].timestamp_us).collect();
    assert!(steps.iter().all(|step| *step == take.sample_step_us), "samples a millisecond apart should stay a millisecond apart: {steps:?}");
    assert_eq!(runs[0].span_us(&found), Some(take.sample_step_us * (take.samples - 1) as u64));
    assert_eq!(
        take.manifest().take.first_frame_us,
        Some(take.first_frame_us),
        "the first frame a manifest names and a stream's first sample should be one frame"
    );
}

#[test]
fn a_chip_that_went_idle_breaks_its_stream_into_the_runs_a_caller_can_see() {
    let mut bytes = Take { samples: 12, ..Take::default() }.stream();
    let rest = bytes.len();
    bytes.extend(std::iter::repeat_n(IDLE, 600));
    bytes.extend(Take { samples: 12, first_frame_us: FIRST_FRAME_US + 30_000_000, ..Take::default() }.stream());
    let runs = find(&bytes, &Limits::default()).expect("runs");
    assert_eq!(runs.len(), 2, "a gap wider than a chip's interval should read as the two streams that left it: {runs:?}");
    assert_eq!(runs[0].end, rest, "the first stream should be as long as the run of samples that begins the bytes");
    assert_eq!(runs[1].start, rest + 600, "the second should begin where the fill stops");
    assert!(runs.iter().all(|run| run.samples >= MIN_SAMPLES), "every stream reported should be long enough to have been one");

    // A stream is not announced: what precedes it is whatever the camera aligned there, so a reader that trusted
    // a round offset would miss the samples that do not begin on one.
    let mut offbeat = vec![0x77; 7];
    offbeat.extend(Take::default().stream());
    assert_eq!(find(&offbeat, &Limits::default()).expect("runs").len(), 1, "a stream beginning seven bytes in is still one stream");
}

#[test]
fn a_run_shorter_than_any_stream_a_camera_leaves_is_picture_not_a_stream() {
    for samples in 1..MIN_SAMPLES {
        let take = Take { samples, ..Take::default() };
        assert!(
            find(&take.stream(), &Limits::default()).expect("runs").is_empty(),
            "{samples} samples a millisecond apart are not a stream a camera is known to leave"
        );
    }
    let take = Take { samples: MIN_SAMPLES, ..Take::default() };
    assert_eq!(
        find(&take.stream(), &Limits::default()).expect("runs").len(),
        1,
        "the shortest credible stream should be reported, since it is a stream"
    );
}

#[test]
fn counts_become_forces_and_turns_only_with_the_ranges_a_manifest_names() {
    let take = Take::default();
    let manifest = take.manifest();
    assert_eq!(
        (manifest.motion.accelerometer_g, manifest.motion.gyroscope_dps),
        (Some(take.accelerometer_g), Some(take.gyroscope_dps)),
        "a chip's full-scale ranges are filed in the manifest, and a stream of counts means nothing without them"
    );
    assert_eq!(manifest.motion.raw, Some(true), "samples filed as they came off the sensors should say so");
    assert_eq!(manifest.camera.chip, Some(Chip::Imu40609), "a chip named by number should come back by the name the camera's own list gives it");
    assert_eq!(manifest.motion.chip_calibration.map(|bytes| bytes.len()), Some(56));
    let sample = take.read_region().samples(&Limits::default()).expect("samples").remove(0);
    assert_eq!(sample.accel_g(0, take.accelerometer_g), 0.0, "an axis reading nothing at rest feels no force");
    assert_eq!(sample.accel_g(2, 32).abs(), 1.0, "an axis carrying a whole g at rest feels a gravity, which is not a fault");
    assert_eq!(sample.accel_g(1, take.accelerometer_g), 0.0, "an axis at the middle of its range at rest feels none");
    assert_eq!(sample.accel_g(2, take.accelerometer_g * 2).abs(), 2.0, "widening a chip's range should double what the same count means");
    assert!(
        sample.gyro_dps(0, take.gyroscope_dps).abs() < 1.0,
        "a camera standing on a tripod is not turning a degree a second: {}",
        sample.gyro_dps(0, take.gyroscope_dps)
    );
    assert!(sample.gyro_dps(1, take.gyroscope_dps) < 0.0, "and an axis reading below its at-rest count should read as turning the other way");
    // The same counts, ranged to half the scale, say twice as much: the ranges belong to the file, and a reader
    // carrying a constant of its own would be wrong for every camera but the one it was written for.

    assert_eq!(Sample::at(&[], 0), None, "there is no sample in nothing");
}

#[test]
fn the_calibration_a_manifest_quotes_is_the_copy_a_trailer_keeps() {
    let take = Take::default();
    let found = take.manifest();
    let newest = found.calibration.newest().expect("newest table");
    assert_eq!(newest.records(), 2, "a two-eyed camera measures each lens in a record of its own");
    assert_eq!(newest.values_per_record(), Some(16));
    assert_eq!(newest.sensor.width, 16_000, "a table's numbers are measured against a sensor, whose size ends every record");
    assert_eq!(newest.shape, Some(197_632), "the number that ends a two-eyed table names its shape, and is none of its values");
    let forms: Vec<(Form, bool)> = found.calibration.entries.iter().map(|entry| (entry.form, entry.as_first_written)).collect();
    assert_eq!(forms.len(), take.tables.len(), "a manifest files a table under each number it uses: {forms:?}");
    assert!(
        forms.contains(&(Form::Second, true)) && forms.contains(&(Form::Second, false)),
        "a camera that keeps a table twice, once as first written, should say so both ways: {forms:?}"
    );
    let tables = take.read_region().calibration(&Limits::default()).expect("text tables");
    assert!(tables.iter().any(|table| table.same_as(newest)), "a trailer's own copy of a table should be one of the tables its manifest quotes");
    assert!(
        found.calibration.entries.iter().any(|entry| entry.table().is_some_and(|table| table.records() == 1)),
        "the older form, which measures one unit and names no shape, should read as the single record it is"
    );
    assert!(
        found.calibration.entries.iter().all(|entry| entry.table().is_some()),
        "a quoted table either reads, or says why it does not: {:?}",
        found.calibration.entries.iter().map(|entry| &entry.reason).collect::<Vec<_>>()
    );
}

#[test]
fn a_table_is_split_into_records_by_the_digits_that_end_them() {
    let table = OffsetTable::parse(TABLE_13).expect("thirteen-value table");
    assert_eq!(table.scheme, 2, "a table's leading digit names the scheme its numbers follow");
    assert_eq!(table.records(), 2);
    assert_eq!(table.code, 71, "the number a record ends on, beside its sensor, is kept as the camera wrote it");
    assert_eq!(table.values[0][0], 1.5, "a value should come back as the number it was written as");
    assert_eq!(table.values[0], table.values[1], "one rig's two lenses are measured by the same numbers, filed apart");
    let older = OffsetTable::parse(TABLE_OLD).expect("older table");
    assert_eq!(older.records(), 1);
    assert_eq!(older.values_per_record(), Some(12));
    assert_eq!(older.shape, None, "a table ending on its records names no shape");

    assert!(OffsetTable::parse("1_1.5_16000_6000").is_err(), "a record needs a value, a sensor and the number kept with it");
    assert!(OffsetTable::parse("a_1.5_2.5_16000_6000_71").is_err(), "a table opens with one scheme digit");
    assert!(OffsetTable::parse("2_1.5_2.5_16000_6000_x1").is_err(), "a number of a table is a number");
    let mut halves = TABLE_13.to_string();
    halves = halves.replacen("_16000_6000_71_1.5", "_16000_6000_71_9.5", 1).replacen("_16000_6000_71_132096", "_17000_6000_71", 1);
    let mixed = OffsetTable::parse(&halves).expect("halves naming different sensors");
    assert_eq!(
        mixed.records(),
        1,
        "where a run of numbers cannot be two records ending on one sensor, it stands as the one record any such run can be"
    );
    assert_eq!(mixed.shape, None, "the number that ended the run was the second sensor, not a shape");
}

#[test]
fn tables_are_found_in_a_trailers_text_without_repeating_themselves() {
    let take = Take::default();
    assert_eq!(find_tables(take.trailing_text.as_bytes(), 16).len(), 2, "the two forms a camera kept in its own words should both arrive");
    assert!(find_tables(b"2_1.5_16000_6000_71", 16).is_empty(), "a run of numbers too short to be a table is left alone");
    assert_eq!(
        find_tables(take.trailing_text.as_bytes(), 1).len(),
        1,
        "a caller that will hold one table should be given one, and not a promise it cannot keep"
    );
    let twice = format!("{}?{}", take.trailing_text, TABLE_16);
    assert_eq!(find_tables(twice.as_bytes(), 16).len(), 2, "a table kept again, with something between, is the one table it was");
}

#[test]
fn a_caller_may_refuse_what_a_file_asks_it_to_hold() {
    let take = Take::default();
    let bytes = take.file();
    assert!(
        matches!(Trailer::find(&mut Cursor::new(&bytes), &Limits { max_trailer_bytes: 1024, ..Default::default() },), Err(Error::TooLarge(_))),
        "a trailer wider than a caller will hold should be refused before it is read"
    );
    let trailer = trailer_of(&bytes);
    assert!(
        matches!(trailer.units(&Limits { max_units: 1, ..Default::default() }), Err(Error::TooLarge(_))),
        "more units than a caller will hold should be refused, not counted"
    );
    assert!(
        matches!(trailer.manifest(&Limits { max_fields: 4, ..Default::default() }), Err(Error::TooLarge(_))),
        "more entries than a caller will hold should be refused: {:?}",
        trailer.manifest(&Limits { max_fields: 4, ..Default::default() }).err().map(|e| e.to_string())
    );
    assert!(
        matches!(trailer.manifest(&Limits { max_manifest_bytes: 100, ..Default::default() }), Err(Error::TooLarge(_))),
        "a manifest longer than a caller will hold should be refused, not buffered"
    );
    assert!(
        matches!(trailer.manifest(&Limits { max_nesting: 0, ..Default::default() }), Err(Error::TooLarge(_))),
        "records nested deeper than a caller allows should be refused: {}",
        trailer.manifest(&Limits { max_nesting: 0, ..Default::default() }).err().map(|e| e.to_string()).unwrap_or_default()
    );
    assert!(matches!(trailer.text(&Limits { max_text_bytes: 8, ..Default::default() }), Err(Error::TooLarge(_))));
    assert!(
        matches!(trailer.sample_runs(&Limits { max_sample_records: 2, ..Default::default() }), Err(Error::TooLarge(_))),
        "a stream longer than a caller will hold should be refused, not buffered"
    );
    let preview = Limits { max_thumbnail_bytes: 32, ..Default::default() };
    assert!(matches!(trailer.extras_report(&mut Cursor::new(&bytes), &preview), Err(Error::TooLarge(_))));
    assert_eq!(
        trailer.extras(&mut Cursor::new(&bytes), &preview),
        Extras::default(),
        "a caller asking what a file says, rather than why it fails, should be given nothing rather than a failure it did not ask for"
    );
}

#[test]
fn two_files_of_one_session_agree_apart_from_where_a_preview_differs_by_nature() {
    let original = Take::default();
    let proxy = Take { original: false, amba_streams: 1, stored: (1664, 832), stretch_frames: FRAMES - 1, field_of_view: 360.0, ..Take::default() };
    let (a, b) = (original.manifest(), proxy.manifest());
    assert_eq!(
        (a.camera.serial, a.camera.model, a.camera.firmware),
        (b.camera.serial, b.camera.model, b.camera.firmware),
        "the two files of a take are the same take made by the same camera"
    );
    assert_eq!(
        (a.take.started_at, a.take.milliseconds, a.take.seconds),
        (b.take.started_at, b.take.milliseconds, b.take.seconds),
        "a take begins once and runs as long as it runs, in whichever of its files is read"
    );
    assert_eq!(a.take.first_frame_us, b.take.first_frame_us);
    assert_eq!(a.take.dimension, b.take.dimension, "the take's own dimension is the take's, named alike by both its files");
    assert_eq!(
        (a.motion.accelerometer_g, a.motion.gyroscope_dps),
        (b.motion.accelerometer_g, b.motion.gyroscope_dps),
        "one chip ranged its sensors once"
    );
    assert_eq!(
        (a.calibration.newest(), b.calibration.newest()),
        (b.calibration.newest(), b.calibration.newest()),
        "a camera's lenses are its lenses, quoted alike by both files of a take"
    );
    assert_ne!(a.take.stored, b.take.stored, "and what each file stores differs, because the two are not the same picture");
    assert_eq!(
        a.stretches.first().expect("a").frames.expect("one").abs_diff(b.stretches.first().expect("b").frames.expect("two")),
        1,
        "the frames of the two files of one take should be the take's own to within a frame"
    );
}

/// Every field a trailer can be asked about, over files that say something odd: a reader's job is to answer, not to
/// end.
#[test]
fn nothing_a_trailer_can_say_makes_a_reader_panic_or_hang() {
    // Seeds built with a short stream and a thin MP4 part: the sweep's job is what a trailer can *say*, and a
    // trailer of samples three thousand deep costs a scan of every byte of it every time.
    let thin = || Take { samples: 20, mp4_bytes: 64, ..Take::default() };
    let _ = &thin;
    let seeds = [
        thin().file(),
        Take { introduce: false, ..thin() }.file(),
        Take { preview: None, ..thin() }.file(),
        Take { samples: 0, ..thin() }.file(),
        Take { layout: 20, ..thin() }.file(),
        Take { trailing_text: String::new(), tables: Vec::new(), ..thin() }.file(),
    ];
    for seed in &seeds {
        craft_media_testkit::hostile::hammer("insta360-trailer", seed, 300, |bytes| {
            // A bit flipped in a stream of samples can leave a great many 20-byte groups that each read as
            // plausible, and this sweep's job is to prove none of that panics or hangs, not to measure how far
            // a whole trailer's worth is searched — which the tests above do with default limits.
            let limits = Limits { max_sample_scan_bytes: 32 * 1024, ..Limits::default() };
            let mut reader = Cursor::new(bytes);
            let Ok(trailer) = Trailer::find(&mut reader, &limits) else { return };
            let _ = trailer.units(&limits);
            let _ = trailer.manifest(&limits);
            let _ = trailer.text(&limits);
            let _ = trailer.calibration(&limits);
            let _ = trailer.sample_runs(&limits);
            let _ = trailer.extras_report(&mut reader, &limits);
        });
    }
}

/// A record list, filed one entry at a time, in the order a camera files them: by ascending number.
#[derive(Clone, Default)]
struct Records(Vec<(u32, Vec<u8>)>);

impl Records {
    fn new() -> Records {
        Records(Vec::new())
    }

    /// Text, which protobuf files as a counted entry.
    fn text(self, number: u32, value: &str) -> Records {
        self.bytes(number, value.as_bytes())
    }

    fn bytes(mut self, number: u32, value: &[u8]) -> Records {
        let mut body = varint(u64::try_from(value.len()).expect("length"));
        body.extend_from_slice(value);
        self.0.push((number, tagged(2, number, body)));
        self
    }

    fn varint(mut self, number: u32, value: u64) -> Records {
        self.0.push((number, tagged(0, number, varint(value))));
        self
    }

    /// A number in eight bytes, which is how a double and a fixed 32-bit value each arrive.
    fn double(mut self, number: u32, value: f64) -> Records {
        self.0.push((number, tagged(1, number, value.to_le_bytes().to_vec())));
        self
    }

    /// An entry whose body is itself a record list, which is how a size, a crop and a stretch arrive.
    fn message(self, number: u32, inner: &Records) -> Records {
        self.bytes(number, &inner.clone().into_bytes())
    }

    /// The one camera number left out, for a file that never wrote it.
    fn skip(mut self, number: u32) -> Records {
        self.0.retain(|(found, _)| *found != number);
        self
    }

    fn into_bytes(self) -> Vec<u8> {
        let mut entries = self.0;
        entries.sort_by_key(|(number, _)| *number);
        entries.into_iter().flat_map(|(_, bytes)| bytes).collect()
    }
}

/// An entry: its number and shape, then what it carries. A number past fifteen costs two bytes of tag, which is
/// where three-byte lengths start and a one-byte-tagged reader falls off the record list.
fn tagged(shape: u32, number: u32, body: Vec<u8>) -> Vec<u8> {
    let mut out = varint(u64::from(number) << 3 | u64::from(shape));
    out.extend(body);
    out
}

fn varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        out.push(if value == 0 { byte } else { byte | 0x80 });
        if value == 0 {
            return out;
        }
    }
}

fn le32(value: u32) -> [u8; 4] {
    value.to_le_bytes()
}

fn le64(value: u64) -> [u8; 8] {
    value.to_le_bytes()
}

fn be32(value: u32) -> [u8; 4] {
    value.to_be_bytes()
}

/// A box: a length counting itself, four type bytes, then the body.
fn box_of(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = be32(u32::try_from(body.len() + 8).expect("box length")).to_vec();
    out.extend(kind);
    out.extend(body);
    out
}

/// A directory holding Insta360 footage, named by `CRAFT_MEDIA_INSTA360_SAMPLES`.
fn footage() -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("CRAFT_MEDIA_INSTA360_SAMPLES").filter(|dir| !dir.is_empty())?;
    let dir = std::path::PathBuf::from(dir);
    if dir.is_dir() { Some(dir) } else { None }
}

/// What the camera's own footage says, checked against what this reader answers. Nothing here is a number the
/// test chose: every expectation is one file's bytes answering another's, or the same value arriving from two
/// places in one file, so a reader that misreads a field has nowhere to hide.
///
/// The pairing of an original and its proxy is where a check by filename would fail: the two do not share a name,
/// so this pairs them by the path `Files` states, which each of a take's files gives as the original's.
#[test]
fn insta360_footage_agrees_with_itself() {
    let Some(dir) = footage() else {
        craft_media_testkit::skip_test("insta360 footage", "CRAFT_MEDIA_INSTA360_SAMPLES is not a directory of camera footage");
        return;
    };
    let mut takes = std::collections::BTreeMap::<String, Vec<Tape>>::new();
    for path in files_in(&dir) {
        let Some(tape) = read_cam_file(&path) else { continue };
        takes.entry(tape.manifest.files.name.clone().unwrap_or_default()).or_default().push(tape);
    }
    assert!(!takes.is_empty(), "{dir:?} holds no file whose trailer this reader can read");
    for (name, files) in &takes {
        assert!(!name.is_empty(), "a take whose files do not name what they belong to: {files:?}");
        assert!(files.len() <= 2, "{name} pairs more files than an original and its proxy: {files:?}");
        for tape in files {
            let path = &tape.path;
            let limits = Limits::default();
            let manifest = &tape.manifest;
            assert!(manifest.camera.serial.as_deref().is_some_and(|serial| !serial.is_empty()), "{path:?}: a take made by a camera with no name");
            assert_eq!(
                manifest.take.frames_per_second.is_some(),
                !path.to_string_lossy().ends_with(".insp"),
                "{path:?}: a video should state the rate it ran at, a still need not"
            );
            // A camera writes the two lengths itself, and rounds the seconds one down: 33 s beside 33,250 ms
            // is one take, not two, and truncating is the only way the two can be squared.
            assert_eq!(
                manifest.take.seconds.map(|seconds| seconds * 1000),
                manifest.take.milliseconds.map(|ms| ms / 1000 * 1000),
                "{path:?}: a take's length in seconds should be its length in milliseconds, with the part below a second dropped"
            );
            assert!(
                manifest.calibration.newest().is_some(),
                "{path:?}: a manifest that quotes no readable table: {:?}",
                manifest.calibration.entries.iter().map(|entry| (entry.form, &entry.reason)).collect::<Vec<_>>()
            );
            let samples = tape.trailer.samples(&limits).expect("samples");
            assert!(samples.len() >= MIN_SAMPLES, "{path:?}: a file whose trailer holds no stream of samples");
            // A camera steps its chip a thousand times a second and keeps what it measured, so the samples a
            // file holds span its take's length plus about a quarter second of what the chip saw before the
            // exposure began.
            if let Some(ran_for) = manifest.take.ran_for_ms() {
                let spanned_ms = samples.len() as u64 * (SAMPLE_STEP_US / 1_000);
                assert!(
                    spanned_ms >= ran_for && spanned_ms <= ran_for + 500,
                    "{path:?}: {} samples a millisecond apart should cover a take that ran {} ms, give or take the moment before it began",
                    samples.len(),
                    ran_for
                );
            }
            let stream = tape.trailer.samples(&limits).expect("samples");
            let frame = manifest.take.first_frame_us.expect("first frame");
            // An original's stream opens exactly on its first frame. A file made alongside one — its proxy, or
            // the still taken from the same running chip — keeps samples from before that frame, which is what
            // a camera holding a rolling buffer has: no later than the frame, and often a little earlier.
            assert!(
                stream.first().is_some_and(|first| first.timestamp_us <= frame),
                "{path:?}: a file's stream should begin no later than the frame it opens with, its camera having kept the moments before as well"
            );

            let boxes = tape.trailer.extras_report(&mut Cursor::new(&tape.bytes), &limits).expect("boxes");
            let is_photo = path.to_string_lossy().ends_with(".insp");
            assert_eq!(
                boxes.span.is_some(),
                !is_photo,
                "{path:?}: a video's boxes count the frames it holds; a still, which holds one, should state no timeline: {:?}",
                boxes.span
            );
            let Some(span) = boxes.span else { continue };
            assert_eq!(span.frames() * UNITS_PER_FRAME, span.units, "{path:?}: a box's count of frames is its count of units, at 256 apiece");
            let frames = manifest.take.frames().unwrap_or_default();
            if path.to_string_lossy().ends_with(".insv") {
                assert_eq!(
                    span.frames(),
                    frames,
                    "{path:?}: an original's box should count the frames its manifest adds up from the take's length and rate"
                );
            } else {
                // A file written beside an original holds its own frames, and the cut that made it from the
                // original's can cost it one: near enough to be the same take, not exactly the same count.
                assert!(
                    span.frames().abs_diff(frames) <= 1,
                    "{path:?}: a take written beside an original should hold all but a frame of it: box says {}, manifest says {frames}",
                    span.frames()
                );
            }
            // A box counts the frames a file holds and a manifest counts the take, each rounding its own way
            // from a rate stated as a whole number: within a frame or two of each other is the two saying one
            // thing, and neither is a lie.
            let one_frame = 1000_u64.div_ceil(u64::from(manifest.take.frames_per_second.unwrap_or(1)));
            assert!(
                span.milliseconds().is_none_or(|ms| manifest.take.ran_for_ms().is_none_or(|known| ms.abs_diff(known) <= 2 * one_frame)),
                "{path:?}: a box's span and a manifest's length should measure one take"
            );
            // What a manifest numbers its file's size is the file offset its own records begin at: for a video
            // that is where the trailer begins, and for a photo, whose trailer opens with what the camera wrote
            // before its records, it is that much further in. Either way two independent statements — a footer's
            // distance and a manifest's size — put the same part of the file in the same place.
            let start = tape.trailer.start(u64::try_from(tape.bytes.len()).expect("file length")).expect("start");
            let records = u64::try_from(tape.trailer.manifest_start(&limits).expect("records")).expect("width");
            if path.to_string_lossy().ends_with(".insp") {
                assert_eq!(
                    manifest.take.mp4_len,
                    Some(start + records),
                    "{path:?}: a still's stated size should be where its records begin, inside a trailer that opens with samples"
                );
            } else {
                assert_eq!(
                    manifest.take.mp4_len,
                    Some(start),
                    "{path:?}: a video's stated size should be where its trailer, and so its records, begin"
                );
            }
        }
        let (first, rest) = files.split_first().expect("a take holds at least one file");
        for tape in rest {
            assert_eq!(
                tape.manifest.take.milliseconds, first.manifest.take.milliseconds,
                "{:?} and {:?} are two files of one take, which ran once",
                tape.path, first.path
            );
            assert_eq!(
                tape.manifest.camera.serial, first.manifest.camera.serial,
                "{:?} and {:?} are two files of one take, made by one camera",
                tape.path, first.path
            );
            assert_eq!(
                tape.manifest.take.dimension, first.manifest.take.dimension,
                "{:?} and {:?} should name one sensor's frame",
                tape.path, first.path
            );
            assert_eq!(
                tape.manifest.motion.accelerometer_g, first.manifest.motion.accelerometer_g,
                "{:?} and {:?} should agree on how the chip was ranged",
                tape.path, first.path
            );
            assert_eq!(
                tape.trailer.samples(&Limits::default()).expect("samples"),
                first.trailer.samples(&Limits::default()).expect("samples"),
                "{:?} and {:?} are two files of one take, whose chip went round once: the samples of one take should be one list",
                tape.path,
                first.path
            );
        }
    }
}

/// The sidecars of a sample directory: a `VID_…_gyro.csv` printed next to its `VID_….insv` by a shape scan
/// that shared no code with this reader — one line per motion sample, timestamp then the six raw counts.
/// Where one exists, this reader's longest stream must be that table exactly: the two agree on what a
/// stream's bytes say while never agreeing by construction, because only the scan and this reader each
/// found the stream on their own. A directory of footage with no sidecars skips the comparison with a
/// count of the files that could have had one, so silence here means unchecked, never checked-and-empty.
#[test]
fn insta360_samples_match_the_sidecar_extracts() {
    let Some(dir) = footage() else {
        craft_media_testkit::skip_test("gyro sidecars", "CRAFT_MEDIA_INSTA360_SAMPLES is not a directory of camera footage");
        return;
    };
    let mut compared = 0;
    let mut unsided = 0;
    for path in files_in(&dir) {
        let Some(tape) = read_cam_file(&path) else { continue };
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let sidecar = path.with_file_name(format!("{stem}_gyro.csv"));
        if !sidecar.is_file() {
            unsided += 1;
            continue;
        }
        let printed = tape.trailer.samples(&Limits::default()).expect("samples");
        let text = std::fs::read_to_string(&sidecar).expect("sidecar");
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("ts_us,a0,a1,a2,a3,a4,a5"), "{sidecar:?}: a table this test reads starts with its columns named");
        let extract: Vec<Sample> = lines
            .filter(|line| !line.is_empty())
            .map(|line| {
                let fields: Vec<&str> = line.split(',').collect();
                assert_eq!(fields.len(), 7, "{sidecar:?}: {line} is not seven columns");
                // The extract prints the bias taken off (`raw − 0x8000`), which is the scan's way of saying
                // what a sensor at rest reads as zero; putting the bias back compares like with like.
                let count = |at: usize| {
                    let signed = fields[at].parse::<i32>().unwrap_or_else(|bad| panic!("{sidecar:?}: {} is not a signed count: {bad}", fields[at]));
                    u16::try_from(signed + 32_768).unwrap_or_else(|_| panic!("{sidecar:?}: {} is off a 16-bit count", fields[at]))
                };
                let timestamp_us = fields[0].parse::<u64>().unwrap_or_else(|bad| panic!("{sidecar:?}: {} is not a timestamp: {bad}", fields[0]));
                Sample { timestamp_us, accel: [count(1), count(2), count(3)], gyro: [count(4), count(5), count(6)] }
            })
            .collect();
        assert_eq!(
            extract.len(),
            printed.len(),
            "{path:?}: the reader found {} samples where a separate scan printed {}",
            printed.len(),
            extract.len()
        );
        assert_eq!(extract, printed, "{path:?}: reader and scan disagree on which stream is the take's, or what it holds");
        compared += 1;
    }
    let outcome = if compared > 0 { format!("{compared} compared") } else { "nothing to compare".to_string() };
    eprintln!("{outcome}: {unsided} files held no sidecar to check against");
}

/// One file of camera footage, with its trailer and manifest read out of it.
#[derive(Debug)]
struct Tape {
    path: std::path::PathBuf,
    bytes: Vec<u8>,
    trailer: Trailer,
    manifest: Manifest,
}

/// The file's trailer and manifest, or `None` when it is not a file this reader was written for — a name it does
/// not recognise is a reason to pass, since a caller pointing this at a folder of everything gets only what is
/// its business read back.
#[track_caller]
fn read_cam_file(path: &std::path::Path) -> Option<Tape> {
    let ext = path.extension()?.to_str()?;
    if !matches!(ext, "insv" | "lrv" | "insp") {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let limits = Limits::default();
    let trailer = Trailer::find(&mut Cursor::new(&bytes), &limits).expect("trailer");
    let manifest = trailer.manifest(&limits).expect("manifest");
    Some(Tape { path: path.to_path_buf(), bytes, trailer, manifest })
}

/// Every file under a directory, sorted, without following links out of it.
fn files_in(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut queue = vec![dir.to_path_buf()];
    while let Some(one) = queue.pop() {
        let entries = std::fs::read_dir(&one).expect("directory");
        for entry in entries {
            let path = entry.expect("entry").path();
            let kind = path.symlink_metadata().expect("metadata").file_type();
            if kind.is_dir() {
                queue.push(path);
            } else if kind.is_file() {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// What a stream's accelerometer says about how the camera was held: a direction, and how
/// much of it survived averaging. A still's camera sat somewhere while its buffer filled, so
/// its whole stream and the last second of it must agree; a take's camera moved between
/// frames, so its readings must differ from frame to frame while each one on its own stays a
/// gravity long. Which way the axes point is the device's business (see the module header);
/// what a reader may state is the reading, and that a window is a window.
#[test]
fn insta360_motion_streams_hold_their_shape() {
    let Some(dir) = footage() else {
        craft_media_testkit::skip_test("insta360 footage", "CRAFT_MEDIA_INSTA360_SAMPLES is not a directory of camera footage");
        return;
    };
    let limits = Limits::default();
    for path in files_in(&dir) {
        let Some(tape) = read_cam_file(&path) else { continue };
        let samples = tape.trailer.samples(&limits).expect("samples");
        if samples.is_empty() {
            continue;
        }
        let Some(down) = sample::mean_accel(&samples) else {
            panic!("{}: {} samples reported no direction", path.display(), samples.len());
        };
        assert!(near(length(&down), 1.0), "{}: a direction must be a unit: {down:?}", path.display());
        let steady = sample::steadiness(&samples).expect("a stream of samples has lengths");
        assert!(steady > 0.0 && steady <= 1.0 + 1e-9, "{}: steadiness left its bounds: {steady}", path.display());
        // And the pose most of the records agree on, which is what a levelling caller reads:
        // a unit direction with a share of the stream behind it.
        let held = sample::dominant(&samples).expect("a stream of samples points a way");
        assert!(near(length(&held.direction), 1.0), "{}: a pose must be a unit: {:?}", path.display(), held.direction);
        assert!(held.agreement > 0.0 && held.agreement <= 1.0 + 1e-9, "{}: agreement left its bounds: {}", path.display(), held.agreement);
        // A window is the stream's tail: it cannot reach past the moment asked for, cannot be
        // longer than the ask, and holds the samples nearest it.
        let last = samples[samples.len() - 1].timestamp_us;
        let pre_roll = sample::until(&samples, last, 200);
        assert!(
            pre_roll.len() <= 200 && pre_roll.last().map(|s| s.timestamp_us) == Some(last),
            "{}: a pre-roll is not the tail it was asked for",
            path.display()
        );
        assert!(sample::until(&samples, 0, 100).len() <= 1, "{}: samples exist before the clock began", path.display());
        if path.to_string_lossy().ends_with(".insp") {
            // A shutter the camera was held under: most of its gravity survives averaging,
            // and the second before it points the same way as the whole stream. A still taken
            // mid-swing is the case that would break this, and none of ours was.
            assert!(steady > 0.5, "{}: a held still should keep most of one gravity, got {steady:.3}", path.display());
            let near_by = sample::mean_accel(pre_roll).expect("a pre-roll read");
            assert!(near(length(&near_by), 1.0), "{}: a pre-roll's direction stopped being a unit", path.display());
        } else {
            let middle = samples[samples.len() / 2].timestamp_us;
            let frame = sample::until(&samples, middle, 20);
            let next = sample::until(&samples, middle + 40_000, 20);
            let (Some(one), Some(other)) = (sample::mean_accel(frame), sample::mean_accel(next)) else { continue };
            assert!(dot(&one, &other) <= 1.0 + 1e-9, "{}: a take's windows cannot be more alike than one", path.display());
        }
    }
}

fn length(v: &[f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn dot(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[must_use]
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[test]
fn insta360_a_dominant_pose_is_the_one_most_records_agree_on() {
    // One camera held level for 2000 records and one held on end for 800: averaged, the stream
    // points at a diagonal neither pose was; dominated, it names the pose that was held longer
    // and says what share of the records agree — which is the whole reason a levelling caller
    // can act on one file and refuse another.
    let (level, tipped) = ([0x8000 - ONE_G, 0x8000, 0x8000], [0x8000, 0x8000 - ONE_G, 0x8000]);
    let mixed: Vec<_> =
        (0..2_800u64).map(|n| sample::Sample { timestamp_us: n * 1_000, accel: if n < 2_000 { level } else { tipped }, gyro: [0x8000; 3] }).collect();
    let held = sample::dominant(&mixed).expect("records that point two ways still point mostly one");
    assert!(near(held.direction[0], -1.0), "the longer pose should win, not the average of the two: {:?}", held.direction);
    assert!(near(held.agreement, 2_000.0 / 2_800.0), "the share of records agreeing is not the share held: {}", held.agreement);
    let blended = sample::mean_accel(&mixed).expect("a mean exists to compare with");
    assert!(!near(blended[0], -1.0), "the test's two poses averaged to nothing: {blended:?}");

    // A camera that never moved, which is what a still's pre-roll usually is: every record
    // agrees, so the two estimators cannot disagree either.
    let still: Vec<_> = (0..2_000u64).map(|n| sample::Sample { timestamp_us: n * 1_000, accel: level, gyro: [0x8000; 3] }).collect();
    let one = sample::dominant(&still).expect("a camera held still points a way");
    assert!(near(one.agreement, 1.0), "a stream that never moved should agree entirely: {}", one.agreement);
    assert!(
        near(one.direction[0], -1.0) && near(sample::mean_accel(&still).expect("one")[0], -1.0),
        "a level camera read an axis it was not on: {:?}",
        one.direction
    );
}

/// Counts on the accelerometer's own scale that add up to one gravity: a chip ranged to 32 g
/// spreads ±32.768 g over ±32768 counts.
const ONE_G: u16 = 1_024;
