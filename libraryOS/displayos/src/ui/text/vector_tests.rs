include!("vector.rs");

#[cfg(all(test, not(any(target_os = "none", target_arch = "wasm32"))))]
#[test]
fn concurrent_cache_fills_keep_the_metrics_and_pixels_of_each_face() {
    use std::sync::Barrier;
    let start = Barrier::new(4);
    std::thread::scope(|threads| {
        for worker in 0..4 {
            let start = &start;
            threads.spawn(move || {
                start.wait();
                for i in 0..24 {
                    let ch = ['a', '日', 'g', '1'][(i + worker) % 4];
                    let face = VectorFace::ALL[i % 3];
                    let px = 17 + (i % 2) as u16;
                    let expected = rasterize(font(face).unwrap(), ch, px);
                    for _ in 0..2 {
                        with_glyph(face, ch, px, |actual| {
                            assert_eq!(actual.advance_q6, expected.advance_q6);
                            assert_eq!(
                                (actual.left, actual.top, actual.w, actual.h),
                                (expected.left, expected.top, expected.w, expected.h)
                            );
                            assert_eq!(actual.coverage, expected.coverage);
                        })
                        .unwrap();
                    }
                }
            });
        }
    });
}

#[cfg(all(test, not(any(target_os = "none", target_arch = "wasm32"))))]
#[test]
fn a_smaller_drawing_keeps_the_weight_of_every_stroke() {
    japanese::check_stroke_weights();
}
