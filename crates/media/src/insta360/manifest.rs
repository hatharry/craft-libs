//! What one recording says about itself.
//!
//! A trailer keeps one manifest: a record list, read here without the camera's schema, naming the camera and the
//! firmware that wrote the file and saying what was shot, how big, how fast, for how long, with what lens
//! calibration and with what motion sensors ranged to what. Entries are named by number, not by name. What every
//! number read here means was settled on the footage in this crate's provenance note — five takes' `.insv`
//! originals and the five `.lrv` proxies written beside them, from one X4 — and a number that no reading of ours
//! has settled is left in [`Manifest::unrecognised`] with the shape its value came in, rather than guessed at.
//!
//! ```text
//!    1  the camera's serial number        29  whether the chip's stamps reached the file
//!    2  the camera's model name           31  the motion chip's own calibration
//!    3  the firmware that wrote it        36  where the take started, by the wall clock
//!    5  lens calibration, as text         40  how many frames the camera counted
//!    7  when the take started            44  the size this file stores
//!    9  how far the MP4 part reaches      47  what view the lens was set to
//!   10  the take's length in seconds      48  what the camera thought the subject distance was
//!   11  where the camera was, if it knew  49  the angle the picture covers, in degrees
//!   17  calibration as first written      51  which motion chip was fitted
//!   18  how the take was started          53  lens calibration, in its second form
//!   19  the size the sensor made          54  lens calibration, in its third form
//!   20  whole frames a second             55  the second form as first written
//!   24  the first frame's timestamp       56  the third form as first written
//!   25  how long a frame was open         62  whether sensor samples were filtered
//!   26  this file's place in the take     65  what the motion sensors were ranged to
//!   27  what was cropped off the capture  73  how fast the take plays back
//!   28  the rate the chip stamped at      75  what kind of preview image the file carries
//!                                         81  whether that preview was stitched before saving
//!                                         84  whether a preview was cut short
//!                                         88  whether a take was split across files
//!                                         93  the take's length in milliseconds
//!                                         98  one entry per stretch the camera recorded
//!                                        111  lens calibration, in a later form
//!                                        112  that form as first written
//!                                        117  the zone the camera's clock was set to
//!                                        197 lens calibration, in the newest form
//! ```
//!
//! A manifest is not the only place a file says these things. A trailer's footer names its session
//! ([`crate::insta360::TrailerTail`]), and the MP4 boxes in front of the trailer state how long the frames span
//! and carry a preview image ([`crate::insta360::extras`]). Where two sources speak of one quantity they agree on
//! every file checked — which is what this crate's tests lean on, and what lets a caller tell a reading that
//! worked from a file that lies.
//!
//! # Numbers the camera names that this reader does not model
//!
//! The camera's own list of manifest entries names more numbers than the footage above was recorded with, and
//! some that appear in it are left to [`Manifest::unrecognised`] because nothing read here settles what they are
//! for: 4 (`file_type`), 6 (`ip`), 8 (`export_time`), 14 (`gyro`), 15 (`hdr_state`), 35 (`gps_sources`), 37
//! (`orientation_calib`), 45 (`battery_type`), 46 (`cam_posture`), 52 (`media_data_rotate_angel`), 57
//! (`focusSensor`), 58 (`expectOutputType`), 61 (`audio_mode`), 63 (`raw_capture_type`), 64 (`pts_type`), 66 and
//! 67 (`lens_283M_type1` and `2`), 68 (`offset_states`), 74, 76, 82, 83, 85, 86, 89, 90, 92, 97, 102, 104, 105,
//! 106, 107, 110, 113, 114, 115, 116, 118, 119, 121, 122, 123, 124, 126, 129, 130, 131, 132, 136, 149 to 152,
//! 154 to 157, 159, 161, 163, 164, 175, 179, 182, 186, 188 to 192, 194, 196, 199, and 203 to 218 — settings,
//! modes and housekeeping of the camera, whose meaning for a reader of the file is not fixed by anything in the
//! footage. A later reader that needs one has the number, the shape, and the note of where this one stopped.

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, Utc};

use super::calibration::OffsetTable;
use super::error::{Error, Result};
use super::limits::Limits;
use super::wire::{Budget, Record, Value};

/// The numbers a manifest files its entries under, and how the footage settled each one.
mod number {
    /// Text: the camera's serial, 13 characters on every file read, and the same string the camera's own photo
    /// files carry.
    pub(super) const SERIAL: u32 = 1;
    /// Text: the camera's model name, which says what its photo files say.
    pub(super) const MODEL: u32 = 2;
    /// Text: the firmware build that wrote the recording, matching the `Software` tag of the camera's photos.
    pub(super) const FIRMWARE: u32 = 3;
    /// Text: lens calibration, in the oldest form a reader still takes.
    pub(super) const CALIBRATION: u32 = 5;
    /// The digits `YYYYMMDDHHMMSS` of the camera's own clock, filed as a number: `20261210233726` for ten minutes
    /// to one at night on the tenth of December. What the camera's screen said at the time, with no zone in it,
    /// and a camera that was never told the time says digits that are no date. Read with
    /// [`ZONE`](self::ZONE) to name a moment.
    pub(super) const STARTED: u32 = 7;
    /// A whole number: how far the MP4 part of the file reaches, which is where the trailer begins. The camera's
    /// own name for the entry says the size of a file, and the files read agree that it is the size of everything
    /// but the trailer — the same distance a footer measures back from the end.
    pub(super) const MP4_LEN: u32 = 9;
    /// A whole number: the take's length in whole seconds, which is its length in milliseconds
    /// ([`MILLISECONDS`](self::MILLISECONDS)) rounded down.
    pub(super) const SECONDS: u32 = 10;
    /// Bytes: where the camera was, sampled a quarter of a second apart. Twenty-four bytes on every file read,
    /// all of them zero, from takes shot with no receiver attached. [`Location`] says what a reader may conclude.
    pub(super) const LOCATION: u32 = 11;
    /// A number naming how the take was started: by a finger on the camera, by a remote, over a cable. The names
    /// are the camera's own; see [`Trigger`](super::Trigger).
    pub(super) const TRIGGER: u32 = 18;
    /// A pair of whole numbers the camera calls the take's dimension, and files the same in an original and in
    /// the proxy written beside it — which is one way the two are known to be one take. The footage files
    /// 2880×2880 for a video whose crop speaks of an 8000×6000 frame, and 5888×2944 for a photo, so what the
    /// number is measured against is the camera's and is not claimed here; [`STORED`](self::STORED) is the size
    /// the file's own frames carry.
    pub(super) const DIMENSION: u32 = 19;
    /// Whole frames a second. Every file read says 24, and its frame counts and timestamps agree with it.
    /// The frames the take holds, stated by the manifest. A camera says 0 of every file read here, so this
    /// reader counts frames from the length and rate instead. The camera's descriptor names 20 `frame_rate`,
    /// which is 24 in these files; the count is 40 `total_frames`, which is 0. See [`Take::frames`].
    pub(super) const FRAMES_PER_SECOND: u32 = 20;
    /// The first frame's timestamp in microseconds of camera uptime, agreeing with the first stretch's
    /// ([`STRETCHES`](self::STRETCHES)) and with the first value of the take's sampled clock.
    pub(super) const FIRST_FRAME: u32 = 24;
    /// Milliseconds a frame was open, which is where a rolling shutter's skew comes from: a tenth of a
    /// millisecond short of nine on every file read, which is what a 24 fps readout of this sensor costs.
    pub(super) const SHUTTER: u32 = 25;
    /// A record: the take's name as a path inside the camera, what kind of take it is, and which file of it this
    /// one is.
    pub(super) const GROUP: u32 = 26;
    /// A record: the frame the sensor made, what was kept of it, and how far the kept part sits inside it.
    pub(super) const CROP: u32 = 27;
    /// A number the camera names after its stamps, filed with the flag that says whether the stamps were kept.
    /// What it measures is not settled by anything read here, so [`Motion::stamp_rate`] carries it.
    pub(super) const STAMP_RATE: u32 = 28;
    /// A flag: whether the chip's own stamps reached the file. Set on every file read, where the samples' stamps
    /// run in the clock of [`FIRST_FRAME`](self::FIRST_FRAME) and the stretches.
    pub(super) const STAMPS_KEPT: u32 = 29;
    /// Bytes: the motion chip's own calibration, 56 of them on the files read here and 75 on older firmware. The
    /// layout is the chip's, so the bytes are carried rather than read.
    pub(super) const CHIP_CALIBRATION: u32 = 31;
    /// Milliseconds since the Unix epoch, at the take's first frame: the wall clock the camera had, whose
    /// relation to [`STARTED`](self::STARTED) the zone settles. Every file read puts the two a couple of tens of
    /// milliseconds apart, and puts the two ends of one stretch a take's length apart, which is what a live
    /// preview and its recorded frame being the same exposure would mean.
    pub(super) const WALL_START: u32 = 36;
    /// A whole number: how many frames the camera counted in the take. It says zero on every file read, where
    /// the spans of the stretches and the MP4's own box state the count, so [`Take::frames_said`] carries it and
    /// a caller that needs a number reads [`Take::frames`] or the box.
    pub(super) const FRAMES_SAID: u32 = 40;
    /// A pair of whole numbers: the size *this* file stores. A proxy's is the flat twice-as-wide-as-tall layout
    /// its frames carry; an original's is the size of one fisheye circle, because an original keeps its circles
    /// apart.
    pub(super) const STORED: u32 = 44;
    /// A number naming the angle of view the take was shot with, of the kinds the camera lists: 1 for the videos
    /// read here and 15 for its photos. See [`Take::field_of_view_type`].
    pub(super) const FOV_TYPE: u32 = 47;
    /// Text: the tone curve the camera says it applied, filed under the camera's own name for it. `standard` on
    /// every file read here, which is the only value this reader has seen.
    pub(super) const GAMMA: u32 = 22;
    /// Metres, of what the camera thought the nearest thing in view was, for the purpose of choosing which
    /// calibration to apply. One point zero on every file read.
    pub(super) const SUBJECT_DISTANCE: u32 = 48;
    /// Degrees, of the angle the picture covers: 40 on an original, where a fisheye circle's radius in pixels and
    /// the angle it stands for agree with what the calibration's shape says, and nothing at all on a proxy, which
    /// carries a whole-world view instead.
    pub(super) const FIELD_OF_VIEW: u32 = 49;
    /// A number naming which motion chip was fitted, from the two the camera lists; see [`Chip`](super::Chip).
    pub(super) const CHIP: u32 = 51;
    /// Text: the calibration in its second and third forms, as used now and as first written.
    pub(super) const CALIBRATION_SECOND: u32 = 53;
    pub(super) const CALIBRATION_THIRD: u32 = 54;
    pub(super) const CALIBRATION_SECOND_WRITTEN: u32 = 55;
    pub(super) const CALIBRATION_THIRD_WRITTEN: u32 = 56;
    /// The same calibration as it stood when the take was written. Every file read writes the two the same, twice
    /// over, rather than keeping an older copy; the pair is still kept apart, because nothing read says they must
    /// agree.
    pub(super) const CALIBRATION_WRITTEN: u32 = 17;
    /// A flag: whether the inertial samples in this file are what the sensors produced before any filtering. Set
    /// on every file read, which is why [`crate::insta360::sample`] warns about scales.
    pub(super) const RAW: u32 = 62;
    /// A record of two numbers: the full-scale range each motion sensor was set to.
    pub(super) const RANGES: u32 = 65;
    /// A number naming how fast the take is played back, of the scales the camera lists; see
    /// [`Take::played_back_at`](super::Take::played_back_at).
    pub(super) const TIME_SCALE: u32 = 73;
    /// A number naming what kind of image the preview box holds, of the kinds the camera lists; see
    /// [`Preview::format`](super::Preview::format).
    pub(super) const PREVIEW_KIND: u32 = 75;
    /// A flag naming whether the preview was stitched from the eyes before it was saved.
    pub(super) const PREVIEW_STITCH: u32 = 81;
    /// A flag: whether the camera cut the preview short.
    pub(super) const PREVIEW_CUT: u32 = 84;
    /// A number naming how a panoramic take was stored across its files and tracks; see
    /// [`Files::stored_as`](super::Files::stored_as).
    pub(super) const PANO_STORED: u32 = 79;
    /// A number naming which of a panoramic take's tracks holds which eye: the camera numbers the two orders its
    /// streams can be put in, and files 1 for the takes read here. See [`Take::eyes_reversed`].
    pub(super) const PANO_ORDER: u32 = 80;
    /// A number naming whether a take went on into another file; see [`Splitting`](super::Splitting).
    pub(super) const SPLIT: u32 = 88;
    /// A whole number: the take's length in milliseconds. It agrees with the last timestamp of the last stretch
    /// less the first timestamp of the first, with the span an `AMBA` box states, and with the wall-clock pair
    /// ([`WALL_START`](self::WALL_START) and the stretches) on every file read.
    /// The milliseconds the take ran to, which the descriptor names `total_time_ms`. Number 10 states the same
    /// length in whole seconds, and agrees once the remainder is dropped.
    pub(super) const MILLISECONDS: u32 = 93;
    /// One entry per stretch the camera recorded, each saying when it began and ended by the camera's clock, when
    /// it began and ended by the wall clock, and how many frames it holds.
    pub(super) const STRETCHES: u32 = 98;
    /// Text: the calibration in a later form, with the copy as first written. Empty on every file read.
    pub(super) const CALIBRATION_SIXTH: u32 = 111;
    pub(super) const CALIBRATION_SIXTH_WRITTEN: u32 = 112;
    /// The seconds the camera's clock stood away from UTC when the take started, which is what lets
    /// [`STARTED`](self::STARTED) name a moment rather than a local time. Zero on every file read, where the
    /// camera had been left showing UTC.
    pub(super) const ZONE: u32 = 117;
    /// Text: the calibration in the newest form, which no file read carries at all.
    pub(super) const CALIBRATION_EIGHTH: u32 = 197;
}

/// What a recording says about itself.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Manifest {
    /// The camera that made the recording.
    pub camera: Camera,
    /// The take: when it started, how long and how fast it ran, and what its frames were made of.
    pub take: Take,
    /// This file's place within the take, and what the take is called.
    pub files: Files,
    /// Where the camera was, when it was told.
    pub location: Location,
    /// The lens calibration, in every form the manifest quotes.
    pub calibration: Calibration,
    /// The motion sensors and what they were ranged to.
    pub motion: Motion,
    /// The stretches of time the camera recorded. A take it paused and started again describes more than one,
    /// which is why a recording's length cannot be had from its first and last timestamps alone.
    pub stretches: Vec<Stretch>,
    /// Numbers the file carries that no reading of ours has settled, with the shape each value came in, so a
    /// caller can tell its user that a recording said more than this reader understood rather than seem to have
    /// read everything.
    pub unrecognised: Vec<(u32, Shape)>,
    /// How much of the bytes given to [`Manifest::read`] the record list took, which is where the trailer's next
    /// structure begins.
    pub(crate) bytes_taken: usize,
}

impl Manifest {
    /// Read the manifest at the front of `bytes`, bounded by `limits`.
    ///
    /// A manifest is a record list with no length around it: the camera writes its plain text immediately after,
    /// so the list ends where its entries stop being entries. An empty list, or one that stops before it says who
    /// made the recording, is [`Error::NoTrailer`].
    pub fn read(bytes: &[u8], limits: &Limits) -> Result<Manifest> {
        let mut budget = Budget::new(limits.max_fields, limits.max_nesting, "manifest");
        let record = Record::read(bytes, &mut budget)?;
        if record.is_empty() {
            return Err(Error::NoTrailer);
        }
        let manifest = Manifest {
            camera: Camera {
                serial: text(&record, number::SERIAL),
                model: text(&record, number::MODEL),
                firmware: text(&record, number::FIRMWARE),
                chip: whole(&record, number::CHIP).and_then(Chip::from_number),
            },
            take: Take {
                started_at: whole(&record, number::STARTED).and_then(clock_time),
                zone_offset_seconds: whole(&record, number::ZONE).map(|seconds| seconds.cast_signed()),
                mp4_len: whole(&record, number::MP4_LEN).filter(|len| *len != 0),
                seconds: whole(&record, number::SECONDS),
                milliseconds: whole(&record, number::MILLISECONDS),
                first_frame_us: whole(&record, number::FIRST_FRAME),
                frames_per_second: whole(&record, number::FRAMES_PER_SECOND).and_then(|rate| u32::try_from(rate).ok()),
                frames_said: whole(&record, number::FRAMES_SAID),
                dimension: size(&record, number::DIMENSION, &mut budget),
                gamma: text(&record, number::GAMMA),
                stored: size(&record, number::STORED, &mut budget),
                crop: crop(&record, number::CROP, &mut budget),
                shutter_ms: real(&record, number::SHUTTER),
                subject_distance_m: real(&record, number::SUBJECT_DISTANCE),
                field_of_view_deg: real(&record, number::FIELD_OF_VIEW),
                field_of_view_type: Setting::from_number(whole(&record, number::FOV_TYPE)),
                time_scale: Setting::from_number(whole(&record, number::TIME_SCALE)),
                trigger: Setting::from_number(whole(&record, number::TRIGGER)),
                preview: preview(&record, &mut budget),
                pano: Setting::from_number(whole(&record, number::PANO_STORED)),
                track_order: Setting::from_number(whole(&record, number::PANO_ORDER)),
            },
            files: files(&record, &mut budget)?,
            location: location(&record, &mut budget),
            calibration: calibration(&record),
            motion: motion(&record, &mut budget)?,
            stretches: stretches(&record, &mut budget)?,
            unrecognised: unrecognised(&record),
            bytes_taken: record.bytes_read(),
        };
        Ok(manifest)
    }
}

/// The camera that wrote a recording.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Camera {
    /// Its serial number, as the file writes it.
    pub serial: Option<String>,
    /// Its model name, as the file writes it.
    pub model: Option<String>,
    /// The firmware build that wrote the recording.
    pub firmware: Option<String>,
    /// Which motion chip is fitted, of the ones this reader knows; a chip it does not know is carried as its
    /// number so a caller can still tell two cameras apart.
    pub chip: Option<Chip>,
}

/// A chip the camera lists, at the number a manifest files its name under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Chip {
    /// The chip the camera calls `20948`, whose samples this reader has not read.
    Imu20948,
    /// The chip the camera calls `40609`, which is what every file read carries.
    Imu40609,
    /// A chip this reader has not read, at the number the camera files it under.
    Other(u32),
}

impl Chip {
    /// The chip a manifest numbered `number`, as far as the numbers read here reach.
    fn from_number(number: u64) -> Option<Chip> {
        match u32::try_from(number).ok()? {
            0 => Some(Chip::Imu20948),
            1 => Some(Chip::Imu40609),
            other => Some(Chip::Other(other)),
        }
    }
}

/// The take: when it started, how long it ran, and what its frames were made of.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Take {
    /// When the take started on the camera's clock, which carries no zone of its own: what the camera's screen
    /// said at the time. `None` when the digits the camera wrote are no date and time, which an unset clock says.
    pub started_at: Option<NaiveDateTime>,
    /// Seconds the camera's clock stood from UTC when it wrote [`Take::started_at`], which the camera files as
    /// `time_zone_seconds_from_GMT`. None of the files read here files it at all: a camera whose zone was left
    /// unset writes its face as though it stood at UTC, and its two stamps agree with each other, so the
    /// absence is the camera's setting rather than this reader losing it. Where a file does say it,
    /// [`Take::started_at_utc`] uses it.
    pub zone_offset_seconds: Option<i64>,
    /// How long the file's MP4 part is, as the camera records it under the name `file_size`.
    ///
    /// For a video this is exactly where the trailer begins, and agrees with the distance the trailer's footer
    /// measures back from the end of the file. A photo's trailer opens with motion samples before its records,
    /// so there the same number points at the manifest *inside* the trailer instead: still short of the file's
    /// end by the trailer's length plus that opening run.
    pub mp4_len: Option<u64>,
    /// How long the take ran, in whole seconds. See [`Take::ran_for_ms`], which prefers the exact length.
    pub seconds: Option<u64>,
    /// How long the take ran, in milliseconds.
    pub milliseconds: Option<u64>,
    /// The first frame's timestamp, in microseconds of camera uptime.
    pub first_frame_us: Option<u64>,
    /// Whole frames a second.
    pub frames_per_second: Option<u32>,
    /// How many frames the camera counted in the take, which the footage here leaves at zero: a caller that needs
    /// a count uses [`Take::frames`], or the span the MP4's own box states
    /// ([`crate::insta360::extras::Span::frames`]).
    pub frames_said: Option<u64>,
    /// The take's own dimension, as the camera names it, which is shared by an original and its proxy. See
    /// [`Take::stored`] for what one file holds.
    pub dimension: Option<Size>,
    /// The tone curve the camera says it applied, by the camera's own name for it.
    pub gamma: Option<String>,
    /// The size of the picture *this* file stores, which differs between an original and its proxy.
    pub stored: Option<Size>,
    /// What was kept of the sensor's frame, and how far it sits inside it. `None` when the file says nothing
    /// about it, which is what a file that kept the whole frame may.
    pub crop: Option<Crop>,
    /// How long a frame was open, in milliseconds — the readout time a rolling shutter's skew comes from.
    pub shutter_ms: Option<f64>,
    /// Metres, of what the camera thought the nearest thing in view was when it chose its calibration.
    pub subject_distance_m: Option<f64>,
    /// Degrees, of the angle the picture covers. `None` on a proxy, which stores a whole-world view where an
    /// angle does not apply.
    pub field_of_view_deg: Option<f64>,
    /// What kind of angle of view the take was shot with, as the camera numbers its kinds. See
    /// [`Take::field_of_view_deg`].
    pub field_of_view_type: Option<Setting>,
    /// How fast the take plays back, of the scales the camera lists. See [`Take::played_back_at`].
    pub time_scale: Option<Setting>,
    /// How the take was started, of the sources the camera names. See [`Take::started_by_operator`].
    pub trigger: Option<Setting>,
    /// The preview image the file carries, and how it was made.
    pub preview: Option<Preview>,
    /// How a panoramic take was stored across files and tracks, of the forms the camera lists. See
    /// [`Take::keeps_eyes_apart`].
    pub pano: Option<Setting>,
    /// Which track of a multi-track take holds which eye, of the orders the camera lists.
    pub track_order: Option<Setting>,
}

impl Take {
    /// When the take started, as a moment: the camera's local time with the zone it was set to applied. `None`
    /// when either is missing, when the digits are no date, or when the two do not add up to a moment.
    pub fn started_at_utc(&self) -> Option<DateTime<Utc>> {
        let offset = TimeDelta::try_seconds(self.zone_offset_seconds?)?;
        self.started_at?.checked_sub_signed(offset).map(|utc| utc.and_utc())
    }

    /// Seconds the camera's clock stood from UTC, if the file stated one. A camera that was left showing UTC
    /// writes no zone, and a caller that has nothing else to go on dates [`Take::started_at`] at its face.
    pub fn zone_of_clock(&self) -> Option<i64> {
        self.zone_offset_seconds
    }

    /// What the take ran for, in milliseconds: the more exact of the two lengths a file gives, and the whole
    /// seconds when it only gave those.
    pub fn ran_for_ms(&self) -> Option<u64> {
        self.milliseconds.or_else(|| self.seconds.map(|seconds| seconds * 1000))
    }

    /// How many frames the take holds, from its length and its rate — the count a caller compares with the one
    /// the MP4's own box gives ([`crate::insta360::extras::Span::frames`]). A take with no length has no count.
    ///
    /// The length a camera files is itself the take rounded down to a millisecond, so multiplying it out lands
    /// within a frame of the exact count rather than a frame under it: a take of 13,083 ms at 24 fps held 314
    /// frames, which a truncating product calls 313. Where a camera counted its own frames, [`Stretch::frames`]
    /// states the number outright.
    pub fn frames(&self) -> Option<u64> {
        Some((self.ran_for_ms()? * u64::from(self.frames_per_second?) + 500) / 1000)
    }

    /// What the take is played back at, times the rate it was recorded at. The camera names its scales; the ones
    /// read here are the round-rate identity and the four speeds a timelapse is made of, and a scale this reader
    /// has not been given the meaning of says so by giving `None`. See [`Take::speeds_up`].
    pub fn played_back_at(&self) -> Option<f64> {
        match self.time_scale.as_ref().map(Setting::number)? {
            TIME_SCALE_ONE => Some(1.0),
            TIME_SCALE_FOUR => Some(4.0),
            TIME_SCALE_EIGHT => Some(8.0),
            TIME_SCALE_QUARTER => Some(0.25),
            TIME_SCALE_EIGHTH => Some(0.125),
            _ => None,
        }
    }

    /// Whether the take was recorded faster than it plays back, which is where a caller should stop comparing
    /// sample timestamps to frame timestamps as though a millisecond were a millisecond.
    pub fn speeds_up(&self) -> Option<bool> {
        Some(self.played_back_at()? > 1.0)
    }

    /// Whether the frame-adjacent data of this take keeps its two eyes in separate tracks: true of the originals
    /// read here, and `None` of the proxies, which store one sphere and say nothing about tracks. Where the
    /// `AMBA` box of the same file counts its streams ([`crate::insta360::extras::Span::streams`]) the number of
    /// streams is the answer the manifest does not give: one where a take is stored as a sphere, two where it is
    /// stored as tracks.
    pub fn keeps_eyes_apart(&self) -> Option<bool> {
        Some(self.pano?.number() == STORED_MULTI_TRACK)
    }

    /// Whether the eye the camera calls the second is in the first track, which decides which track a stitch
    /// reads first. Of the two orders the camera's list holds, the takes read here say the one numbering the
    /// first track after the *second* stream. `None` where the take is not stored as separate eyes, or where a
    /// camera filed an order this list has not seen.
    pub fn eyes_reversed(&self) -> Option<bool> {
        match self.track_order.as_ref().map(Setting::number)? {
            TRACK_ORDER_SECOND_EYE_FIRST => Some(true),
            TRACK_ORDER_FIRST_EYE_FIRST => Some(false),
            _ => None,
        }
    }

    /// Whether a finger was on the camera when the take started, as opposed to a remote, a cable, or nothing the
    /// file will say.
    pub fn started_by_operator(&self) -> Option<bool> {
        Some(self.trigger?.number() == TRIGGER_BUTTON)
    }
}

/// The scales a camera names, at the numbers a manifest files them under. Every take read here says the first.
const TIME_SCALE_ONE: u32 = 0;
const TIME_SCALE_FOUR: u32 = 1;
const TIME_SCALE_EIGHT: u32 = 2;
const TIME_SCALE_QUARTER: u32 = 3;
const TIME_SCALE_EIGHTH: u32 = 4;

/// The form a take's eyes are kept in, at the number the camera files it.
const STORED_MULTI_TRACK: u32 = 2;

/// The two track orders a camera lists for a take stored as separate eyes, at the numbers it files them: which
/// track the eye the camera calls the first is put in.
const TRACK_ORDER_SECOND_EYE_FIRST: u32 = 1;
const TRACK_ORDER_FIRST_EYE_FIRST: u32 = 2;

/// The trigger source that says a person pressed a button on the camera.
const TRIGGER_BUTTON: u32 = 1;

/// A value the camera keeps in its own list of names — a view, a scale, a mode, an order. The number is the
/// camera's, so two files can be compared with it and a caller that needs the meaning asks this crate for it, or
/// reports the number it found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Setting {
    number: u32,
}

impl Setting {
    /// The setting a file numbered `number`, when the entry held a number at all.
    fn from_number(number: Option<u64>) -> Option<Setting> {
        Some(Setting { number: u32::try_from(number?).ok()? })
    }

    /// What a caller can do with a setting that is not this reader's to interpret: show or compare the number.
    pub fn number(&self) -> u32 {
        self.number
    }

    /// Whether the file's setting is the one named `number` in the camera's list.
    pub fn is(&self, number: u32) -> bool {
        self.number == number
    }
}

/// The preview image a recording carries, and how the camera made it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Preview {
    /// What kind of image the file keeps, of the kinds the camera lists. See [`Preview::format`].
    pub kind: Option<Setting>,
    /// Whether the preview was stitched from the eyes before being saved, of the answers the camera lists. See
    /// [`Preview::stitched`].
    pub stitched: Option<Setting>,
    /// Whether the camera cut the preview short.
    pub cut: Option<bool>,
}

impl Preview {
    /// What the preview is stored as, which is what decides whether
    /// [`crate::insta360::extras::Thumbnail`] can read the bytes the file keeps. A preview the camera filed as a
    /// kind this reader has no name for is reported as unknown rather than guessed at.
    pub fn format(&self) -> Option<PreviewFormat> {
        match self.kind.as_ref().map(Setting::number)? {
            PREVIEW_YUV => Some(PreviewFormat::Yuv420),
            PREVIEW_JPEG => Some(PreviewFormat::Jpeg),
            PREVIEW_H264 => Some(PreviewFormat::H264),
            _ => None,
        }
    }

    /// Whether the preview is the whole picture rather than one eye's own frame, which is what tells a caller
    /// that it may be shown as the take stands.
    pub fn stitched(&self) -> Option<bool> {
        Some(self.stitched.as_ref()?.number() == PREVIEW_STITCHED)
    }
}

/// The preview kinds a camera names, at the numbers it files them under. Only the first is in the footage read
/// here, and it is the kind [`crate::insta360::extras::Thumbnail`] reads.
const PREVIEW_YUV: u32 = 1;
const PREVIEW_JPEG: u32 = 2;
const PREVIEW_H264: u32 = 3;

/// The answer that says a preview was stitched from the eyes.
const PREVIEW_STITCHED: u32 = 2;

/// What a preview image is stored as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PreviewFormat {
    /// One raw frame: a luma plane and two chroma planes at half size, which is what
    /// [`crate::insta360::extras::Thumbnail`] reads. Every preview read here is this.
    Yuv420,
    /// A JPEG, which this reader hands over rather than decodes.
    Jpeg,
    /// An H.264 frame, which this reader hands over rather than decodes.
    H264,
}

/// This file's place in its take, and what the take is called inside the camera.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Files {
    /// The take's name, as a path inside the camera. In a proxy this names the original the proxy stands for, so
    /// following it finds the take's full-quality data; in an original it names that original. Checked on every
    /// file read.
    pub name: Option<String>,
    /// Which file of the take this one is: zero where the take's picture is stored in full, one where it is
    /// stored as a stand-in. See [`Files::holds_the_recording`], which is what a caller wants.
    pub member: Option<u32>,
    /// How many files the camera says the take spans, which is zero on this footage even where two files — an
    /// original and its proxy — make one take. A caller grouping a recording's files uses
    /// [`crate::insta360::TrailerTail::session`], which the camera keeps the same across them.
    pub total: Option<u32>,
    /// What kind of take this is — a plain video, a timelapse, a photo — of the kinds the camera lists. See
    /// [`Files::is_timelapse`] and [`Files::kind_number`].
    pub kind: Option<Setting>,
    /// Whether the take went on into another file; see [`Files::continues`].
    pub split: Option<Setting>,
}

impl Files {
    /// Whether this file holds the take's picture in full, rather than as a stand-in for it.
    pub fn holds_the_recording(&self) -> Option<bool> {
        Some(self.member? == 0)
    }

    /// The kind, as the camera numbers its kinds, which is what a caller comparing two files or quoting what a
    /// camera said has. The number naming a plain video take is zero, and the ones naming the timelapses are in
    /// [`Files::is_timelapse`]; the rest of the camera's list is not read here.
    pub fn kind_number(&self) -> Option<u32> {
        self.kind.as_ref().map(Setting::number)
    }

    /// Whether the take is a timelapse of some sort, which is where [`Take::played_back_at`] matters and where a
    /// caller should not expect a millisecond of samples to be a millisecond of take.
    /// Whether the group's kind is one of the sped-up kinds the camera's own list counts.
    pub fn is_timelapse(&self) -> Option<bool> {
        Some(matches!(self.kind_number()?, KIND_TIMELAPSE | KIND_STATIC_TIMELAPSE | KIND_TIMESHIFT))
    }

    /// Whether the take went on into another file. Every file read here says the take it belongs to is whole.
    pub fn continues(&self) -> Option<bool> {
        Some(self.split.as_ref()?.number() == SPLIT_CONTINUES)
    }
}

/// The take kind that is a plain video, in the camera's list.
const KIND_TIMELAPSE: u32 = 2;
const KIND_STATIC_TIMELAPSE: u32 = 8;
const KIND_TIMESHIFT: u32 = 9;

/// The answer that says a take went on into another file.
const SPLIT_CONTINUES: u32 = 2;

/// A width and a height in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl Size {
    /// How many pixels the size holds, or `None` past what a `u64` counts.
    pub fn pixels(&self) -> Option<u64> {
        u64::from(self.width).checked_mul(u64::from(self.height))
    }

    /// What fraction of `other`'s pixels this is: a quarter for half the width and half the height, which is how
    /// far a proxy's frame sits below the capture it stands for. `None` when `other` holds no pixels.
    pub fn fraction_of(&self, other: &Size) -> Option<f64> {
        Some(self.pixels()? as f64 / other.pixels()? as f64)
    }
}

/// The part of a captured frame a recording keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Crop {
    /// The frame as the sensor made it, which is what the camera's own name for the entry calls the source.
    pub captured: Size,
    /// The size kept from it.
    pub kept: Size,
    /// How far the kept frame sits inside the capture, in pixels: `None` when the whole capture was kept, which is
    /// what every file read did.
    pub shift: Option<(i32, i32)>,
}

impl Crop {
    /// Whether the whole capture was kept, which a caller can check before warping anything through the crop.
    pub fn keeps_everything(&self) -> bool {
        self.captured == self.kept && self.shift.is_none()
    }
}

/// Where the camera was, when it was told.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Location {
    /// Where the take's first frame was, by the wall clock, in milliseconds since the Unix epoch. `None` on a
    /// camera with no receiver — which, on this footage, is what every file says in both of the places a fix
    /// would be written. A future camera that knows a route's start would write it here; a caller that needs the
    /// *time* it was shooting should use [`Take::started_at_utc`], which is the camera's own clock and zone.
    pub first_fix_at_ms: Option<i64>,
    /// The camera's location records, 24 bytes apart at a quarter of a second each. Every file read is twenty-four
    /// zero bytes, where no receiver was attached, so what the fields inside them are is not settled by anything
    /// checked and the bytes are carried rather than read.
    pub records: Option<Vec<u8>>,
}

impl Location {
    /// Whether the camera was told where it was at all: no stamp and an all-zero record is a camera that had no
    /// fix, which is what every file read here was.
    pub fn is_unknown(&self) -> bool {
        self.first_fix_at_ms.is_none() && self.records.as_ref().is_none_or(|bytes| bytes.iter().all(|byte| *byte == 0))
    }

    /// The moment of the first fix, as far as a file that gives one means anything. `None` when the file's
    /// wall-clock stamp is missing or says no time.
    pub fn first_fix_at_utc(&self) -> Option<DateTime<Utc>> {
        date_at_ms(self.first_fix_at_ms?)
    }
}

/// What the recording's motion sensors were, and how they were set.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Motion {
    /// The chip's own calibration bytes, which the camera keeps in a layout of numbers this reader has not
    /// resolved. What the sample values of the same take need in order to become physical units are the two
    /// ranges below, and the chip named on the camera; see [`crate::insta360::sample`].
    pub chip_calibration: Option<Vec<u8>>,
    /// Full-scale accelerometer range, in g.
    pub accelerometer_g: Option<u16>,
    /// Full-scale gyroscope range, in degrees a second.
    pub gyroscope_dps: Option<u16>,
    /// Whether the unfiltered samples of the sensors reached this file, which decides what a reader may assume
    /// about [`crate::insta360::sample::Sample`]'s readings.
    pub raw: Option<bool>,
    /// Whether the chip's own stamps reached the file. Set on every file read, where the samples' stamps run in
    /// the same clock as the frames'.
    pub stamps_kept: Option<bool>,
    /// What the camera says its stamps were counted at. Carried rather than applied: what the relation between
    /// its number and the millisecond step of [`crate::insta360::sample`] is, the footage does not say.
    pub stamp_rate: Option<f64>,
}

/// The lens calibration a recording carries, in every form the manifest quotes it.
///
/// A form is named for the manifest entry that quotes it, and each has a second entry holding the same text as it
/// stood when the take was written — which on this footage is the same text, twice, but nothing checked says a
/// camera may not rewrite one and not the other, so the pairs are kept apart.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Calibration {
    /// The texts, in the order of the numbers that carry them, each saying which form it is and whether it is the
    /// copy as first written.
    pub entries: Vec<CalibrationEntry>,
}

impl Calibration {
    /// The newest form the file carries that this reader can lay out as an [`OffsetTable`]: the copy in use
    /// rather than the copy as first written. A stabiliser works from this one, so a caller that does not care
    /// which of the camera's forms a file happened to quote reads it through here rather than by naming a form.
    pub fn newest(&self) -> Option<&OffsetTable> {
        self.entries.iter().rev().find_map(|entry| (!entry.as_first_written).then_some(entry.table.as_ref()).flatten())
    }
}

/// One calibration text a manifest quotes.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct CalibrationEntry {
    /// Which form of the camera's several this text is written in.
    pub form: Form,
    /// Whether this is the copy the camera kept of what was first written, rather than the copy in use.
    pub as_first_written: bool,
    /// The camera's own text, so a caller can show what a file said even where this reader's rules split it into
    /// no table.
    pub text: String,
    /// The text read as a table: `None` when its numbers do not lay out as [`OffsetTable`] requires, which is what
    /// a camera storing calibration in a shape this reader has not seen gives.
    pub table: Option<OffsetTable>,
    /// Why the text did not read, when it did not, in the words the reader of it gave.
    pub reason: Option<String>,
}

impl CalibrationEntry {
    /// The table this text holds, or `None` when this reader's rules split its numbers into no table. See
    /// [`CalibrationEntry::reason`] for what it said when it could not.
    pub fn table(&self) -> Option<&OffsetTable> {
        self.table.as_ref()
    }

    /// The number whose entry this text came from, which is what a caller quoting an unreadable calibration needs
    /// in order to say which of the camera's forms it could not read.
    pub fn number(&self) -> u32 {
        self.form.number(self.as_first_written)
    }
}

/// Which of the camera's calibration forms a text is written in. The names are the camera's, at the entry numbers
/// that carry them; a form's text says nothing about which it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Form {
    /// The form a reader still takes, oldest of those the files read carry.
    Original,
    /// The second form: two records of 13 values, whose shape the text itself names.
    Second,
    /// The third form: two records of 16 values, which is what a stabiliser works from.
    Third,
    /// A later form, empty in the footage read here.
    Sixth,
    /// The newest form, which no file read carries at all.
    Eighth,
}

impl Form {
    /// The number whose entry a form's text is filed under: the form in use, or as first written.
    fn number(self, as_first_written: bool) -> u32 {
        match (self, as_first_written) {
            (Form::Original, false) => number::CALIBRATION,
            (Form::Original, true) => number::CALIBRATION_WRITTEN,
            (Form::Second, false) => number::CALIBRATION_SECOND,
            (Form::Second, true) => number::CALIBRATION_SECOND_WRITTEN,
            (Form::Third, false) => number::CALIBRATION_THIRD,
            (Form::Third, true) => number::CALIBRATION_THIRD_WRITTEN,
            (Form::Sixth, false) => number::CALIBRATION_SIXTH,
            (Form::Sixth, true) => number::CALIBRATION_SIXTH_WRITTEN,
            (Form::Eighth, _) => number::CALIBRATION_EIGHTH,
        }
    }
}

/// One stretch of time the camera recorded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stretch {
    /// The stretch's first frame's timestamp, in microseconds of camera uptime.
    pub first_frame_us: Option<u64>,
    /// Its last frame's.
    pub last_frame_us: Option<u64>,
    /// How many frames the stretch holds, as the camera counted them. The count and the span of the two
    /// timestamps agree to within one frame on every file read, which is what tells a caller a take ran steadily.
    pub frames: Option<u64>,
    /// What the wall clock read at the stretch's start, in milliseconds since the Unix epoch.
    pub started_at_ms: Option<i64>,
    /// The same, at its end.
    pub ended_at_ms: Option<i64>,
    /// How fast the stretch plays back, of the scales the camera lists. A take whose speed changed partway
    /// describes a stretch per speed, which is why this sits here and not only on [`Take`].
    pub time_scale: Option<Setting>,
    /// What kind of media the stretch holds, at the number the camera files its kinds under.
    pub sub_type: Option<u32>,
}

impl Stretch {
    /// How long the stretch ran, from its own two timestamps. `None` when either is missing, or when the stretch
    /// ends before it starts.
    pub fn ran_for_us(&self) -> Option<u64> {
        match (self.first_frame_us, self.last_frame_us) {
            (Some(first), Some(last)) if last >= first => Some(last - first),
            _ => None,
        }
    }

    /// How many frames the stretch's timestamps span at `frames_per_second`: one more than the whole frames
    /// between them, counting both the frame it starts on and the frame it ends on. A camera that dropped frames
    /// mid-take, or that paused, reports fewer in [`Stretch::frames`] — which is how the two counts tell a caller
    /// whether a take ran steadily.
    pub fn frames_spanned(&self, frames_per_second: u32) -> Option<u64> {
        let (span, fps) = (self.ran_for_us()?, u64::from(frames_per_second));
        (fps > 0).then(|| span * fps / 1_000_000 + 1)
    }

    /// When the stretch started, by the wall clock the camera had.
    pub fn started_at_utc(&self) -> Option<DateTime<Utc>> {
        date_at_ms(self.started_at_ms?)
    }

    /// The same, at the stretch's end.
    pub fn ended_at_utc(&self) -> Option<DateTime<Utc>> {
        date_at_ms(self.ended_at_ms?)
    }

    /// How fast this stretch plays back, times the rate it was recorded at. The scales are the same ones
    /// [`Take::played_back_at`] reads, held per stretch because a recording that was speed-changed partway
    /// through has one file for several speeds.
    pub fn played_back_at(&self) -> Option<f64> {
        Take { time_scale: self.time_scale, ..Default::default() }.played_back_at()
    }
}

/// The shape a value a manifest filed came in, for a number this reader has no meaning for. A caller showing
/// what a file said beyond what is modelled has the number and this, and can say which of the two kinds of
/// unknown it is looking at: a number, or bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Shape {
    /// A varint, or one of the fixed-size number shapes.
    Number,
    /// A counted run of bytes, which may hold data or another record.
    Bytes,
}

/// The text filed under `number`.
fn text(record: &Record, number: u32) -> Option<String> {
    record.field(number)?.as_text()
}

/// The whole number filed under `number`, in whichever of the shapes a manifest writes one in.
fn whole(record: &Record, number: u32) -> Option<u64> {
    record.field(number)?.as_number()
}

/// The number filed under `number` as a value, which is the shape a manifest keeps durations and distances in.
fn real(record: &Record, number: u32) -> Option<f64> {
    record.field(number)?.as_double()
}

/// The flag filed under `number`: set when the number it carries is not zero.
fn flag(record: &Record, number: u32) -> Option<bool> {
    record.field(number)?.as_flag()
}

/// The bytes filed under `number`.
fn blob(record: &Record, number: u32) -> Option<Vec<u8>> {
    record.field(number)?.as_bytes().map(<[u8]>::to_vec)
}

/// A pair of pixel counts filed as a record of two numbers, in the order the camera writes them.
fn size(record: &Record, number: u32, budget: &mut Budget) -> Option<Size> {
    let nested = record.nested(number, budget)?.ok()?;
    Some(Size { width: u32::try_from(whole(&nested, 1)?).ok()?, height: u32::try_from(whole(&nested, 2)?).ok()? })
}

/// What was kept of a frame, from the record that pairs the capture with the kept part and its shift. A record
/// whose numbers are missing is no crop at all, which is what a file that kept everything writes.
fn crop(record: &Record, number: u32, budget: &mut Budget) -> Option<Crop> {
    let nested = record.nested(number, budget)?.ok()?;
    let captured = Size { width: u32::try_from(whole(&nested, 1)?).ok()?, height: u32::try_from(whole(&nested, 2)?).ok()? };
    let kept = Size { width: u32::try_from(whole(&nested, 3)?).ok()?, height: u32::try_from(whole(&nested, 4)?).ok()? };
    let shift = (whole(&nested, 5)? as i32, whole(&nested, 6)? as i32);
    Some(Crop { captured, kept, shift: (shift != (0, 0)).then_some(shift) })
}

/// The preview, from the two entries that name its kind and how it was stitched, and the flag that says whether
/// the camera cut it short.
fn preview(record: &Record, _budget: &mut Budget) -> Option<Preview> {
    let kind = Setting::from_number(whole(record, number::PREVIEW_KIND));
    let stitched = Setting::from_number(whole(record, number::PREVIEW_STITCH));
    let cut = flag(record, number::PREVIEW_CUT);
    (kind.is_some() || stitched.is_some() || cut.is_some()).then_some(Preview { kind, stitched, cut })
}

/// This file's place in its take, from the record that pairs the take's name with the file's number in it.
fn files(record: &Record, budget: &mut Budget) -> Result<Files> {
    let Some(nested) = record.nested(number::GROUP, budget) else {
        return Ok(Files::default());
    };
    let nested = nested?;
    Ok(Files {
        name: text(&nested, 3),
        member: whole(&nested, 2).and_then(|member| u32::try_from(member).ok()),
        total: whole(&nested, 4).and_then(|total| u32::try_from(total).ok()),
        kind: Setting::from_number(whole(&nested, 1)),
        split: Setting::from_number(whole(record, number::SPLIT)),
    })
}

/// Where the camera was, from its records and its first wall-clock stamp.
fn location(record: &Record, _budget: &mut Budget) -> Location {
    Location { first_fix_at_ms: whole(record, number::WALL_START).map(|stamp| stamp.cast_signed()), records: blob(record, number::LOCATION) }
}

/// The motion sensors: the chip's calibration bytes, whether its samples and its stamps were kept, and the two
/// full-scale ranges filed together in one record.
fn motion(record: &Record, budget: &mut Budget) -> Result<Motion> {
    let ranges = record.nested(number::RANGES, budget).transpose()?.unwrap_or_default();
    Ok(Motion {
        chip_calibration: blob(record, number::CHIP_CALIBRATION),
        accelerometer_g: whole(&ranges, 1).and_then(|value| u16::try_from(value).ok()),
        gyroscope_dps: whole(&ranges, 2).and_then(|value| u16::try_from(value).ok()),
        raw: flag(record, number::RAW),
        stamps_kept: flag(record, number::STAMPS_KEPT),
        stamp_rate: real(record, number::STAMP_RATE),
    })
}

/// The calibration texts, in the order of the numbers that carry them: each form's copy in use, then the copy as
/// first written.
fn calibration(record: &Record) -> Calibration {
    let mut entries: Vec<CalibrationEntry> = Vec::new();
    for form in [Form::Original, Form::Second, Form::Third, Form::Sixth, Form::Eighth] {
        for as_first_written in [false, true] {
            if let Some(text) = text(record, form.number(as_first_written)).filter(|text| !text.is_empty()) {
                let (table, reason) = match OffsetTable::parse(&text) {
                    Ok(table) => (Some(table), None),
                    Err(error) => (None, Some(error.to_string())),
                };
                entries.push(CalibrationEntry { form, as_first_written, text, table, reason });
            }
        }
    }
    Calibration { entries }
}

/// The stretches the camera recorded, from the records it files them all under the same number. A number used
/// this way is the camera's way of listing things, so every entry comes back in the order the file wrote them.
fn stretches(record: &Record, budget: &mut Budget) -> Result<Vec<Stretch>> {
    let mut out = Vec::new();
    for value in record.values(number::STRETCHES) {
        let bytes = value.as_bytes().ok_or_else(|| Error::Invalid("stretch filed as something other than a record".into()))?;
        let nested = Record::read_all(bytes, budget)?;
        out.push(Stretch {
            first_frame_us: whole(&nested, 1),
            last_frame_us: whole(&nested, 2),
            started_at_ms: whole(&nested, 3).map(|stamp| stamp.cast_signed()),
            ended_at_ms: whole(&nested, 4).map(|stamp| stamp.cast_signed()),
            frames: whole(&nested, 5),
            time_scale: Setting::from_number(whole(&nested, 6)),
            sub_type: whole(&nested, 7).and_then(|kind| u32::try_from(kind).ok()),
        });
    }
    Ok(out)
}

/// The numbers a file carries that no reading here has settled, once each, in the order they appear.
fn unrecognised(record: &Record) -> Vec<(u32, Shape)> {
    let modelled = [
        number::SERIAL,
        number::MODEL,
        number::FIRMWARE,
        number::CALIBRATION,
        number::STARTED,
        number::MP4_LEN,
        number::SECONDS,
        number::LOCATION,
        number::CALIBRATION_WRITTEN,
        number::TRIGGER,
        number::GAMMA,
        number::DIMENSION,
        number::FRAMES_PER_SECOND,
        number::FIRST_FRAME,
        number::SHUTTER,
        number::GROUP,
        number::CROP,
        number::STAMP_RATE,
        number::STAMPS_KEPT,
        number::CHIP_CALIBRATION,
        number::WALL_START,
        number::FRAMES_SAID,
        number::STORED,
        number::FOV_TYPE,
        number::SUBJECT_DISTANCE,
        number::FIELD_OF_VIEW,
        number::CHIP,
        number::CALIBRATION_SECOND,
        number::CALIBRATION_THIRD,
        number::CALIBRATION_SECOND_WRITTEN,
        number::CALIBRATION_THIRD_WRITTEN,
        number::RAW,
        number::RANGES,
        number::TIME_SCALE,
        number::PREVIEW_KIND,
        number::PANO_STORED,
        number::PANO_ORDER,
        number::PREVIEW_STITCH,
        number::PREVIEW_CUT,
        number::SPLIT,
        number::MILLISECONDS,
        number::STRETCHES,
        number::CALIBRATION_SIXTH,
        number::CALIBRATION_SIXTH_WRITTEN,
        number::ZONE,
        number::CALIBRATION_EIGHTH,
    ];
    let mut seen: Vec<(u32, Shape)> = Vec::new();
    for (number, value) in record.entries() {
        let shape = match value {
            Value::Bytes(_) => Shape::Bytes,
            _ => Shape::Number,
        };
        if !modelled.contains(&number) && !seen.iter().any(|found| found.0 == number) {
            seen.push((number, shape));
        }
    }
    seen
}

/// The digits `YYYYMMDDHHMMSS` of a camera's clock as a date and time, or `None` when they name neither: a camera
/// whose clock was never set has been seen to write digits that are no month and no day.
fn clock_time(digits: u64) -> Option<NaiveDateTime> {
    let digits = digits.to_string();
    let part = |range: std::ops::Range<usize>| digits.get(range)?.parse::<i32>().ok();
    let date = NaiveDate::from_ymd_opt(part(0..4)?, part(4..6)? as u32, part(6..8)? as u32)?;
    let time = NaiveTime::from_hms_opt(part(8..10)? as u32, part(10..12)? as u32, part(12..14)? as u32)?;
    Some(date.and_time(time))
}

/// The moment milliseconds since the Unix epoch name. A file that says more than an `i64` of them can count says
/// a date that is not this one, and is left unsaid rather than invented.
fn date_at_ms(millis: i64) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(millis)
}
