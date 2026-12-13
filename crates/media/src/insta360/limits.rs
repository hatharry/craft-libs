/// What one file may ask a reader of it to hold.
///
/// Every count and size a trailer carries is treated as hostile: nothing is allocated before the bytes that back
/// it have been counted, and a file asking for more than a limit allows fails with
/// [`Error::TooLarge`](super::Error::TooLarge) rather than by exhausting memory. The defaults suit the footage
/// this reader was written against — trailer regions of five to eleven megabytes, unit heads declaring eight,
/// manifests of under two kilobytes, inertial streams of some sixty thousand samples, previews of under
/// 1.3 MB — each with at least an order of magnitude of room, so that a camera storing more of something is
/// refuse-broken rather than memory-broken.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limits {
    /// Largest trailer region: from where its footer says it starts to the end of the file, footer included.
    pub max_trailer_bytes: usize,
    /// Largest manifest accepted from one trailer.
    pub max_manifest_bytes: usize,
    /// Most entries accepted from one record list, and most boxes walked in one container.
    pub max_fields: usize,
    /// Deepest nesting of record lists accepted in one manifest.
    pub max_nesting: usize,
    /// Longest text run — a camera's own words, after its manifest — read from one trailer.
    pub max_text_bytes: usize,
    /// Most length-framed units accepted from one trailer.
    pub max_units: usize,
    /// Most calibration tables accepted from one trailer.
    pub max_tables: usize,
    /// Most bytes searched for one stream of inertial samples. Streams are looked for where the units of a
    /// trailer leave room for them, so this bounds a search that a whole trailer body would otherwise cost.
    pub max_sample_scan_bytes: usize,
    /// Most streams of inertial samples accepted from one trailer.
    pub max_sample_runs: usize,
    /// Most samples accepted from one stream.
    pub max_sample_records: usize,
    /// Largest box payload read from the MP4 part of a recording.
    pub max_box_bytes: usize,
    /// Largest preview image accepted from those boxes.
    pub max_thumbnail_bytes: usize,
}

const KB: usize = 1024;
const MB: usize = 1024 * KB;

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_trailer_bytes: 64 * MB,
            max_manifest_bytes: MB,
            max_fields: 4096,
            max_nesting: 8,
            max_text_bytes: 64 * KB,
            max_units: 64,
            max_tables: 64,
            max_sample_scan_bytes: 32 * MB,
            max_sample_runs: 16,
            max_sample_records: 4_000_000,
            max_box_bytes: 32 * KB,
            max_thumbnail_bytes: 4 * MB,
        }
    }
}
