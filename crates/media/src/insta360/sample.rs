//! The frozen motion samples a camera stores beside its frames.
//!
//! A recording carries what its accelerometer and gyroscope saw, as thousands of fixed-rate samples. Each
//! sample is [`RECORD_BYTES`] of file: a little-endian `u64` timestamp in microseconds of camera uptime, then
//! six little-endian `u16`s — the accelerometer's three axes first, then the gyroscope's three — stored with an
//! offset binary bias, so the count `0x8000` is what a sensor at rest says. Successive samples are one
//! millisecond apart, and a step outside [`MIN_SPACING_US`] and [`MAX_SPACING_US`] says whatever follows is not
//! a sample. Nothing announces where a stream starts, so one is recognised by that shape alone:
//! [`crate::insta360::trailer::Trailer::samples`] takes the stream of a whole take, and
//! [`crate::insta360::trailer::Trailer::sample_runs`] lists every stream a trailer holds.
//!
//! The counts are not yet physical units, and what turns them into units is not in these bytes: the full scales
//! belong to the chip, and the recording's manifest says which chip was fitted and what it was ranged to, at
//! [`crate::insta360::manifest::Motion::accelerometer_g`] and [`crate::insta360::manifest::Motion::gyroscope_dps`].
//! [`Sample::accel_g`] and [`Sample::gyro_dps`] do that arithmetic, and it is the file's own numbers that show
//! it is the right arithmetic: a camera lying still reports one of its accelerometer axes at `0x8000 − 1024`,
//! which is a gravity at rest read on a sensor ranged to 32 g, at 1024 counts a g. The two axes either side read
//! near zero, and the gyroscope's three read a few counts apiece. A caller that hands the samples to its own
//! stabiliser should hand over the counts and those two ranges together, since which way each axis points is the
//! chip's and is not claimed here.

use super::error::{Result, too_large};
use super::limits::Limits;
use super::trailer::{le16, le64};

/// Bytes in one sample.
pub const RECORD_BYTES: usize = 20;

/// The interval a camera's sampler leaves between samples, and how far a step may stray from a millisecond and
/// still be taken for one. The footage read here steps exactly 1000 µs from sample to sample; the bounds are a
/// little wider than that so a clock's jitter is not mistaken for the end of a stream.
pub const MIN_SPACING_US: u64 = 900;
pub const MAX_SPACING_US: u64 = 1100;

/// The shortest run this reader calls a stream of samples, rather than a coincidence of bytes shaped like one.
pub const MIN_SAMPLES: usize = 8;

/// One sample: when it was taken, and what the two sensors said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    /// When the sample was taken, in microseconds of camera uptime.
    pub timestamp_us: u64,
    /// The accelerometer's raw counts, on the axes in the order the file carries them, at rest `0x8000`.
    pub accel: [u16; 3],
    /// The gyroscope's raw counts, at rest `0x8000`.
    pub gyro: [u16; 3],
}

impl Sample {
    /// The sample at `at`, or `None` when the bytes there do not reach the length of one.
    pub fn at(bytes: &[u8], at: usize) -> Option<Sample> {
        let body = bytes.get(at..at.checked_add(RECORD_BYTES)?)?;
        let axes = |offset| Some([le16(body, offset)?, le16(body, offset + 2)?, le16(body, offset + 4)?]);
        Some(Sample { timestamp_us: le64(body, 0)?, accel: axes(8)?, gyro: axes(14)? })
    }

    /// Whether the sample at `next` belongs to the same stream as this one: one [`RECORD_BYTES`] along, and its
    /// timestamp a sample's interval later. A stream is only a stream while its samples step like this.
    pub fn follows_at(&self, bytes: &[u8], next: usize) -> Option<Sample> {
        let after = Sample::at(bytes, next)?;
        let spacing = after.timestamp_us.checked_sub(self.timestamp_us)?;
        (MIN_SPACING_US..=MAX_SPACING_US).contains(&spacing).then_some(after)
    }

    /// g the accelerometer felt on `axis`, given the full scale in the recording's manifest. The scale reaches
    /// 32,768 steps each way, so a whole g on a chip ranged to 32 g is 1024 counts. `axis` is 0, 1 or 2; wider
    /// is clamped, since a chip has three.
    pub fn accel_g(&self, axis: usize, full_scale_g: u16) -> f64 {
        counts(self.accel[axis.min(2)]) as f64 * f64::from(full_scale_g) / FULL_SCALE_COUNTS
    }

    /// Degrees a second the gyroscope was turning on `axis`, given the full scale in the recording's manifest.
    pub fn gyro_dps(&self, axis: usize, full_scale_dps: u16) -> f64 {
        counts(self.gyro[axis.min(2)]) as f64 * f64::from(full_scale_dps) / FULL_SCALE_COUNTS
    }
}

/// How many counts a chip's range reaches each way about its at-rest reading: a 16-bit value symmetric about
/// zero, whose ends are `i16::MIN` and `i16::MAX` one step apart. The scale itself comes from the manifest, so
/// one g on a chip ranged to 32 g is 32,768/32 counts.
const FULL_SCALE_COUNTS: f64 = 32_768.0;

/// A count without the offset binary bias the file writes it with: `0x8000` is at rest, so taking it off leaves
/// a range symmetric about zero whose ends are `i16::MIN` and `i16::MAX`.
fn counts(count: u16) -> i32 {
    i32::from(count) - 32_768
}

/// The stream of samples beginning at `at`, where it ends, and how many samples validated from there before it
/// broke off — which is what lets a search skip past a stretch it has already measured.
///
/// `None` when the stream is shorter than [`MIN_SAMPLES`], which is too short to trust as one rather than a
/// shape that bytes happen to have. `Err` when a caller's limit is reached, so a file that claims a great many
/// samples costs a check, not memory.
pub fn run_at(bytes: &[u8], at: usize, limits: &Limits) -> Result<(Option<Run>, usize)> {
    let Some(first) = Sample::at(bytes, at) else {
        return Ok((None, 0));
    };
    let mut samples = 1;
    let mut previous = first;
    while let Some(next) = previous.follows_at(bytes, at + samples * RECORD_BYTES) {
        if samples >= limits.max_sample_records {
            return too_large("inertial samples in a run");
        }
        samples += 1;
        previous = next;
    }
    Ok(((samples >= MIN_SAMPLES).then_some(Run { start: at, end: at + samples * RECORD_BYTES, samples }), samples))
}

/// Where the streams of samples are in a trailer region, in the order they start and without overlaps.
///
/// Streams are looked for a byte at a time, because a stream has no marker and need not start on a multiple of
/// [`RECORD_BYTES`]: what precedes it is whatever the camera aligned there. Once a stream is accepted the search
/// resumes at its end, so a caller reading the same bytes twice gets the same answer. The bytes searched are a
/// trailer region, whose size [`Limits::max_trailer_bytes`] bounds, up to
/// [`Limits::max_sample_scan_bytes`] of it. A caller that knows a stream sits inside one chunk can hand that
/// chunk's bytes here and spend far less.
pub fn find(bytes: &[u8], limits: &Limits) -> Result<Vec<Run>> {
    let bytes = &bytes[..bytes.len().min(limits.max_sample_scan_bytes)];
    let mut runs = Vec::new();
    let mut at = 0;
    while at + MIN_SAMPLES * RECORD_BYTES <= bytes.len() {
        let (run, seen) = run_at(bytes, at, limits)?;
        match run {
            Some(run) if runs.len() < limits.max_sample_runs => {
                at = run.end;
                runs.push(run);
            }
            Some(_) => return too_large("inertial runs in a trailer"),
            // Where a run broke off after a stretch of samples that kept step, the bytes in front of the break
            // belong to that stretch, so the search resumes a record before its end: a stream has to be longer
            // than [`MIN_SAMPLES`] to count, and everything but the last few of what just validated cannot start
            // one. Bytes that never looked like samples at all move the search a single byte on.
            None if seen > MIN_SAMPLES + 1 => at += (seen - MIN_SAMPLES - 1) * RECORD_BYTES,
            None => at += 1,
        }
    }
    Ok(runs)
}

/// One stream of samples, and where it sits in the bytes it was found in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    /// Offset of the run's first sample.
    pub start: usize,
    /// Offset just past the run's last sample.
    pub end: usize,
    /// How many samples the run holds.
    pub samples: usize,
}

impl Run {
    /// The run's samples, in the order the file wrote them.
    ///
    /// Fails when the run reaches outside `bytes`, which is what a caller that matched a run from one file with
    /// the bytes of another gets.
    pub fn read(&self, bytes: &[u8]) -> Result<Vec<Sample>> {
        let body =
            bytes.get(self.start..self.end).ok_or(super::error::Error::Truncated("inertial run reaching outside the bytes it was found in"))?;
        Ok((0..self.samples).map(|at| at * RECORD_BYTES).filter_map(|at| Sample::at(body, at)).collect())
    }

    /// How long the stream spans, from its first timestamp to its last. `None` when `samples` are not this run's
    /// samples, or when a timestamp in them runs backwards.
    pub fn span_us(&self, samples: &[Sample]) -> Option<u64> {
        match (samples.first(), samples.last()) {
            (Some(first), Some(last)) if samples.len() == self.samples => last.timestamp_us.checked_sub(first.timestamp_us),
            _ => None,
        }
    }
}

/// The mean of a stream's accelerometer readings, as a direction: which way the camera's
/// own down was, in the sensor's axes.
///
/// A camera held in one attitude feels exactly one gravity along whichever way is down, so
/// its samples average to a vector of that size pointing there; `Sample::accel_g`'s
/// arithmetic is not needed, because a direction is the same whatever range the chip was
/// fitted to. `None` when the stream read nothing at all, which is an answer rather than an
/// error. Which camera axis each sensor axis is stays a device detail, as the module header
/// says: this states the reading, not the mounting.
#[must_use]
pub fn mean_accel(samples: &[Sample]) -> Option<[f64; 3]> {
    let mut sum = [0.0f64; 3];
    for sample in samples {
        for (axis, total) in sum.iter_mut().enumerate() {
            *total += f64::from(counts(sample.accel[axis]));
        }
    }
    let long = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt();
    (long > 0.0).then(|| sum.map(|v| v / long))
}

/// How much of a stream's acceleration survived averaging: the mean's length over the mean
/// of the samples' lengths, so 1.0 is a camera that kept one direction — held still, or
/// turning about a vertical axis — while a carry that added to one axis and then another
/// lands nearer nothing.
///
/// A levelling caller needs this with [`mean_accel`], because a tipped camera and a waved
/// one otherwise look alike. `None` when the stream read nothing.
#[must_use]
pub fn steadiness(samples: &[Sample]) -> Option<f64> {
    let mut mean_length = 0.0;
    let mut sum = [0.0f64; 3];
    for sample in samples {
        let mut square = 0.0;
        for (axis, total) in sum.iter_mut().enumerate() {
            let v = f64::from(counts(sample.accel[axis]));
            *total += v;
            square += v * v;
        }
        mean_length += square.sqrt();
    }
    if samples.is_empty() || mean_length == 0.0 {
        return None;
    }
    let count = samples.len() as f64;
    let of_the_mean = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt() / count;
    Some(of_the_mean / (mean_length / count))
}

/// The samples at or before `until_us`, the most recent `max` of them: what a camera froze
/// for one frame or one shutter.
///
/// A camera's buffer rolls, so for a still the readings that matter are the ones just
/// before the shutter and everything older belongs to whatever the head was doing then; a
/// stabiliser asking about one frame asks the same question at that frame's own timestamp.
/// `samples` must be in the order the file wrote them, which is what [`Run::read`] and
/// [`crate::insta360::trailer::Trailer::samples`] return.
#[must_use]
pub fn until(samples: &[Sample], until_us: u64, max: usize) -> &[Sample] {
    let reach = samples.partition_point(|sample| sample.timestamp_us <= until_us);
    &samples[reach.saturating_sub(max)..reach]
}

/// How near a record's own direction has to be to count as agreeing with another: six degrees,
/// inside the wobble a camera shows a sensor while it is standing still, outside the tilt a
/// mount or a guard adds.
pub const DOMINANT_WITHIN_RAD: f64 = 6.0_f64.to_radians();

/// The direction a set of records mostly points, and the share of them that say so.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dominant {
    /// Unit length, in the sensor's own axes; which camera axis that is, no file states.
    pub direction: [f64; 3],
    /// The share of the records within [`DOMINANT_WITHIN_RAD`] of `direction`, from 0.0 to 1.0.
    pub agreement: f64,
}

/// The direction most of `samples` agree on, and how many of them do.
///
/// A median per axis counts a record once instead of weighing it by how hard it was shoved, so
/// it names the pose a camera was *held* at on a stream that spans two of them — set down and
/// picked up, levelled then tipped — where [`mean_accel`] splits the difference into a direction
/// the camera never pointed at all. `agreement` is the share of records within
/// [`DOMINANT_WITHIN_RAD`] of it: 1.0 is a camera that kept one pose, while a head that was
/// walked, or a buffer that spans two setups, says a fraction. A caller wanting an attitude
/// rather than a guess has to know which of the two it was handed, which is why the two numbers
/// travel together. `None` when the records point no way at all.
#[must_use]
pub fn dominant(samples: &[Sample]) -> Option<Dominant> {
    if samples.is_empty() {
        return None;
    }
    let mut direction = [0.0; 3];
    for (axis, out) in direction.iter_mut().enumerate() {
        let mut reads: Vec<f64> = samples.iter().map(|sample| f64::from(counts(sample.accel[axis]))).collect();
        reads.sort_unstable_by(|a, b| a.total_cmp(b));
        let mid = reads.len() / 2;
        *out = if reads.len() % 2 == 1 { reads[mid] } else { (reads[mid - 1] + reads[mid]) / 2.0 };
    }
    let long = (direction[0] * direction[0] + direction[1] * direction[1] + direction[2] * direction[2]).sqrt();
    if long == 0.0 {
        return None;
    }
    let direction = direction.map(|v| v / long);
    let mut within = 0usize;
    for sample in samples {
        let mut axes = [0.0; 3];
        let mut square = 0.0;
        for (axis, value) in axes.iter_mut().enumerate() {
            let v = f64::from(counts(sample.accel[axis]));
            *value = v;
            square += v * v;
        }
        let this = square.sqrt().max(f64::EPSILON);
        if axes.iter().zip(direction).map(|(a, d)| a / this * d).sum::<f64>() >= DOMINANT_WITHIN_RAD.cos() {
            within += 1;
        }
    }
    Some(Dominant { direction, agreement: within as f64 / samples.len() as f64 })
}
