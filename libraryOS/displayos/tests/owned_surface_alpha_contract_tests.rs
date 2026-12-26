#[path = "../src/ui/window/owned_alpha.rs"]
mod contract;
use abi::gsp::GspAlphaMode;
use contract::OwnedSurfaceAlpha as Alpha;

#[test]
fn shell_copy_requires_opaque_pixels_in_all_visible_rows() {
    let mut src = [0xff123456; 14];
    src[4] = 0;
    src[9] = 0;
    assert!(contract::opaque_rows(&src, 5, 4, 3));
    for i in [0, 7, 13] {
        src[i] &= 0xfeffffff;
        assert!(!contract::opaque_rows(&src, 5, 4, 3));
        src[i] |= 0xff000000;
    }
    assert!(!contract::opaque_rows(&src[..13], 5, 4, 3));
    assert!(!contract::opaque_rows(&src, 0, 1, 2));
    assert!(!contract::opaque_rows(&src, usize::MAX, 4, 3));
}

#[test]
fn argb_owned_backing_preserves_alpha_zero_half_full_and_premultiplied_composition() {
    let alpha = Alpha::from_shm(0).unwrap();
    assert_eq!(alpha.composition(), GspAlphaMode::Premult);
    for pixel in [0, 0x80402010, 0xffc08040] {
        assert_eq!(alpha.normalize(pixel), pixel);
    }
}
#[test]
fn xrgb_unused_alpha_is_normalized_once_and_internal_opaque_backing_keeps_fast_path() {
    let alpha = Alpha::from_shm(1).unwrap();
    assert_eq!(alpha.composition(), GspAlphaMode::None);
    for pixel in [0x00402010, 0x80402010, 0xff402010] {
        assert_eq!(alpha.normalize(pixel), 0xff402010);
    }
    assert!(Alpha::from_shm(2).is_none());
}

#[test]
fn a_client_buffer_keeps_its_clear_margin_and_only_xrgb_is_drawn_opaque() {
    // A toolkit that draws its own shadow leaves the pixels around its window
    // clear. They are laid over the desktop premultiplied, never as black.
    assert_eq!(
        Alpha::of_client_buffer(false).composition(),
        GspAlphaMode::Premult
    );
    assert_eq!(
        Alpha::of_client_buffer(true).composition(),
        GspAlphaMode::None
    );
}
