/// What a file's trailer froze its sensors to: the chip named on the camera, the ranges the
/// manifest declares, and what the samples' own mean acceleration comes to under them.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "insta360")]
    {
        use craft_media::insta360::sample::{self, Sample};
        use craft_media::insta360::{Limits, Trailer};
        for path in std::env::args().skip(1) {
            let file = std::fs::File::open(&path)?;
            let mut reader = std::io::BufReader::new(file);
            let trailer = Trailer::find(&mut reader, &Limits::default())?;
            let m = trailer.manifest(&Limits::default())?;
            let counts = trailer.samples(&Limits::default())?;
            let full_scale = m.motion.accelerometer_g.unwrap_or(32);
            let last_g: [f64; 3] = counts.last().map(|s: &Sample| [0, 1, 2].map(|axis| s.accel_g(axis, full_scale))).unwrap_or([0.0; 3]);
            println!(
                "{path}: chip {:?} ranges {:?},{:?} mean {} g-last {:?} samples {}",
                m.camera.chip,
                m.motion.accelerometer_g,
                m.motion.gyroscope_dps,
                sample::mean_accel(&counts).map(|d| format!("{d:?}")).unwrap_or_else(|| "nothing".to_string()),
                last_g,
                counts.len(),
            );
        }
    }
    Ok(())
}
