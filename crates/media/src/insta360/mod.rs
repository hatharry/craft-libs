//! What an Insta360 file says about the recording it holds.
//!
//! An Insta360 camera writes an ordinary MP4 and then, after its last box, a trailer of its own: the sizes and
//! rate a take was shot at, which camera and firmware made it, its lens calibration, thousands of motion
//! samples, and a directory of what the recording spans. The MP4 part plays anywhere; the trailer is what a
//! stabiliser or a stitch needs, and is what this module reads. It reads the two file kinds a camera leaves
//! behind it — `.insv`, which holds a take's fisheye circles in separate tracks, and `.lrv`, the small
//! equirectangular proxy written beside it — and the same trailer shape in a photo's `.insp` file.
//!
//! ```text
//! ┌ mp4 ──────────────────────────────┬ trailer ──────────────────────────────────────────┐
//! │ ftyp │ mdat │ moov ────────┬ udta │ data … │ manifest │ calibration text │ 40 B footer│
//! │      │      │ └ AMBA, nail │      │        │          │                  │           │
//! └──────┴──────┴──────────────┴──────┴────────┴──────────┴──────────────────┴───────────┘
//! ```
//!
//! Where those pieces sit inside the trailer varies with what was recorded, and a reader cannot assume: a
//! video writes its samples first and its manifest last, a photo the other way round, and a manifest may be
//! followed by further samples of its own kind. So the manifest is found by what it starts with — its
//! records, headed by the camera's serial and model name — rather than by a fixed distance from either end,
//! and the samples by looking throughout a trailer for runs that step evenly through time. The motion stream
//! opens around a fifth of a second *before* the take's first frame, which is the camera's own stabilising
//! pre-buffer, so a caller comparing samples and frames should expect the sample times to be the wider set.
//!
//! # Reading one
//!
//! [`Trailer::find`] on a file gives the trailer; its [`manifest`](Trailer::manifest) says what the recording
//! was, its [`sample_runs`](Trailer::sample_runs) find the motion samples, and its
//! [`extras`](Trailer::extras) read the frame count and preview the camera wrote in the MP4's own user-data
//! boxes — where a caller looking up one quantity finds it seconded by a box and by the manifest, and can
//! check the two agree.
//!
//! ```
//! use craft_media::insta360::{Limits, Trailer};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut file = std::io::Cursor::new(Vec::new());
//! let trailer = Trailer::find(&mut file, &Limits::default()).ok();
//! if let Some(trailer) = trailer {
//!     let manifest = trailer.manifest(&Limits::default())?;
//!     let _ = (manifest.camera.model, manifest.take.frames_per_second);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # What is not read
//!
//! The camera's own SDK is not needed here, but neither is everything a file holds modelled, and nothing here
//! pretends otherwise:
//!
//! - **The container's frames.** The MP4 part is a demuxer's business, and this module only goes into the
//!   `udta` boxes a general MP4 reader has no names for.
//! - **The compressed `.ins` models.** A camera's stitch presets sit in AES-encrypted blocks with a key the
//!   camera derives from the file's own path. The key is a device detail this crate does not carry, so the
//!   models and their registry of names are left to a caller that has them.
//! - **A photo's picture.** `.insp` files keep the same trailer shape, so calibration and serial read out of
//!   them; the picture inside is a JPEG with the camera's own tags, and needs a JPEG reader to say anything.
//! - **What is between the frames.** The camera writes its samples beside its data, so a stream is identified
//!   by shape rather than by a directory entry, and an interrupted recording — where the trailer is short, or
//!   a manifest never got written — may simply say nothing. A file that says nothing is reported as such.
//!   ([`Trailer::manifest`] gives [`Error::NoTrailer`]; [`Trailer::sample_runs`] gives no runs.)
//!
//! # Provenance
//!
//! The format was read off the files of an Insta360 X4 — five takes, each with its `.insv` original and `.lrv`
//! proxy, and six `.insp` photos from the same session — firmware `v1.9.21_build5`, none of it written by the
//! vendor's SDK, all of it checked before being described. Where a claim rests on one camera's output rather
//! than on the format's own structure, the item that makes it says so; a number's meaning that a file does not
//! fix is left in [`Manifest::unrecognised`] with its field number, rather than guessed at. The reading was
//! done clean-room: no vendor source was read, and a behaviour this module describes came from a file, from a
//! trace of one being read, or from nothing.
//!

pub mod calibration;
pub mod error;
pub mod extras;
pub mod manifest;
pub mod sample;
pub mod trailer;

mod limits;
mod wire;

pub use calibration::{OffsetTable, SensorSize};
pub use error::Error;
pub use extras::{Extras, SPAN_BOX, Span, THUMBNAIL_BOX, Thumbnail, UNITS_PER_FRAME};
pub use limits::Limits;
pub use manifest::{
    Calibration, CalibrationEntry, Camera, Chip, Crop, Files, Form, Location, Manifest, Motion, Preview, PreviewFormat, Setting, Shape, Size,
    Stretch, Take,
};
pub use sample::{Run, Sample};
pub use trailer::{LAYOUT_SESSION, Session, Trailer, TrailerTail, Unit};
