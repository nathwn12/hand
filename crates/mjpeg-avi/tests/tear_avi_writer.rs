use mjpeg_avi::{avi_mjpeg, find, le32_at};
use tear_pbt::prelude::*;

// Frames are repeated fill bytes (never '0', so "00dc" can only be a real
// chunk marker) with small lengths, so odd lengths and pads occur often.
#[tear_pbt::test]
fn avi_writer_contract() {
    let frames = gens::vec(
        gens::tuple((
            gens::usize_range(0..=12),
            gens::u8_range(0..=255).filter(|b| *b != b'0'),
        ))
        .map(|(len, fill)| vec![fill; len]),
        0..=4,
    );
    let fps = gens::u32_range(0..=70);
    property((frames, fps), |cx, (frames, fps)| {
        cx.collect(if frames.iter().any(|f| f.len() % 2 == 1) {
            "odd-frame"
        } else {
            "even-only"
        });
        let avi = avi_mjpeg(&frames, fps);
        let clamped = fps.clamp(1, 60);

        prop_assert_eq!(&avi[0..4], b"RIFF", "riff-magic");
        prop_assert_eq!(&avi[8..12], b"AVI ", "avi-form-type");
        prop_assert_eq!(
            le32_at(&avi, 4) as usize,
            avi.len() - 8,
            "riff-size-equals-file-minus-8"
        );

        let avih = find(&avi, b"avih").expect("avih chunk");
        prop_assert_eq!(
            le32_at(&avi, avih + 8),
            1_000_000 / clamped,
            "avih-microseconds-per-frame-uses-clamped-fps"
        );
        prop_assert_eq!(
            le32_at(&avi, avih + 8 + 16),
            frames.len() as u32,
            "avih-total-frames-counts-input"
        );

        let movi = find(&avi, b"movi").expect("movi list");
        let idx = find(&avi, b"idx1").expect("idx1 index");
        prop_assert!(movi < idx, "movi-precedes-idx1");

        let chunks: Vec<usize> = avi[movi..idx]
            .windows(4)
            .enumerate()
            .filter_map(|(at, w)| (w == b"00dc").then_some(movi + at))
            .collect();
        prop_assert_eq!(chunks.len(), frames.len(), "one-00dc-chunk-per-frame");
        for (at, frame) in chunks.iter().zip(&frames) {
            let len = le32_at(&avi, at + 4) as usize;
            prop_assert_eq!(len, frame.len(), "chunk-length-excludes-pad");
            prop_assert_eq!(
                &avi[at + 8..at + 8 + len],
                frame.as_slice(),
                "chunk-payload-equals-frame"
            );
            if len % 2 == 1 {
                prop_assert_eq!(avi[at + 8 + len], 0, "odd-frame-zero-padded");
            }
        }

        let entries = le32_at(&avi, idx + 4) as usize / 16;
        prop_assert_eq!(entries, chunks.len(), "idx1-count-equals-chunk-count");
        for (k, &chunk_at) in chunks.iter().enumerate() {
            let entry = idx + 8 + k * 16;
            prop_assert_eq!(&avi[entry..entry + 4], b"00dc", "idx1-entry-tag");
            let offset = le32_at(&avi, entry + 8) as usize;
            prop_assert_eq!(movi + offset, chunk_at, "idx1-offset-points-at-its-chunk");
            prop_assert_eq!(
                le32_at(&avi, entry + 12) as usize,
                le32_at(&avi, chunk_at + 4) as usize,
                "idx1-length-matches-chunk-length"
            );
        }
    })
    .check();
}
