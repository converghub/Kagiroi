extern crate alloc;

#[path = "../src/runtime/tasks/wayland_runtime/subsurfaces.rs"]
mod subsurfaces;
use std::sync::Arc;
use subsurfaces::{Pixels, Tree, compose};

fn solid(color: u32, w: usize, h: usize) -> Pixels {
    Pixels::copy(w, h, w, &vec![color; w * h], false).unwrap()
}

#[test]
fn synchronized_children_wait_for_their_parent_then_preserve_order_and_offsets() {
    let mut tree = Tree::default();
    assert!(tree.add(10, 2, 1));
    assert!(!tree.add(11, 1, 2));
    assert!(tree.add(12, 3, 1));
    tree.position(2, -1, 0);
    tree.position(3, 1, 0);
    assert!(!tree.commit(2, Some(Some(Arc::new(solid(0xff001122, 3, 1))))));
    assert!(!tree.commit(3, Some(Some(Arc::new(solid(0x80800000, 1, 1))))));
    assert_eq!(tree.layers(1).len(), 1);
    tree.commit(1, None);
    let (image, left, top) =
        compose((3, 1), &tree.layers(1), || Some(solid(0xff0000ff, 3, 1))).unwrap();
    assert_eq!((left, top, image.width), (-1, 0, 4));
    assert_eq!(
        image.as_slice(),
        &[0xff001122, 0xff001122, 0xff800811, 0xff0000ff]
    );
    assert!(tree.place(2, 1, false));
    assert!(!tree.place(2, 2, false));
    assert!(tree.layers(1)[0].pixels.is_none());
    tree.commit(1, None);
    assert!(tree.layers(1)[0].pixels.is_some());
}

#[test]
fn desynchronized_browser_frames_reach_the_window_and_do_not_follow_a_reused_parent() {
    let mut tree = Tree::default();
    assert!(tree.add(4, 2, 1));
    tree.commit(1, None);
    tree.mode(2, false);
    let image = Arc::new(solid(0xff112233, 4, 4));
    tree.commit(2, Some(Some(image.clone())));
    let (shown, _, _) = compose((1, 1), &tree.layers(1), || Some(solid(0, 1, 1))).unwrap();
    assert!(Arc::ptr_eq(&shown, &image));
    tree.commit(2, Some(None));
    assert_eq!(tree.layers(1).len(), 1);
    tree.destroy_surface(1);
    assert_eq!(tree.root(2), 0);
    assert!(!tree.has_children(1));
    assert_eq!(tree.surface(4), Some(2));
    tree.detach(2);
    assert_eq!(tree.surface(4), None);
}

#[test]
fn effectively_synchronized_grandchild_waits_for_the_root_and_padding_is_ignored() {
    let mut tree = Tree::default();
    assert!(tree.add(4, 2, 1));
    assert!(tree.add(5, 3, 2));
    tree.mode(3, false);
    let image = Arc::new(Pixels::copy(1, 2, 2, &[0x112233, 0xdeaddead, 0x445566], true).unwrap());
    assert_eq!(image.as_slice(), &[0xff112233, 0xff445566]);
    tree.commit(2, Some(Some(image.clone())));
    assert!(!tree.commit(3, Some(Some(image))));
    assert_eq!(tree.layers(1).len(), 1);
    tree.commit(1, None);
    assert_eq!(tree.layers(1).len(), 3);
}

#[test]
fn an_ancestor_cannot_publish_a_grandchild_position_its_parent_has_not_committed() {
    let mut tree = Tree::default();
    assert!(tree.add(4, 2, 1));
    assert!(tree.add(5, 3, 2));
    let image = Arc::new(solid(0xff0000ff, 1, 1));
    tree.commit(3, Some(Some(image.clone())));
    tree.commit(2, Some(Some(image)));
    tree.position(3, 9, 2);
    tree.commit(1, None);
    let before = tree.layers(1);
    assert_eq!((before[2].x, before[2].y), (0, 0));
    tree.commit(2, None);
    tree.commit(1, None);
    let after = tree.layers(1);
    assert_eq!((after[2].x, after[2].y), (9, 2));
}

#[test]
fn only_an_opaque_layer_covering_the_canvas_can_skip_the_root_read() {
    use subsurfaces::Layer;
    let child = Arc::new(Pixels::copy(3, 1, 4, &[1, 2, 3, 0x80ffffff], true).unwrap());
    let root = || panic!("fully covered wl_shm parent was read");
    let layers = [
        Layer {
            x: 0,
            y: 0,
            pixels: None,
        },
        Layer {
            x: -1,
            y: 0,
            pixels: Some(child.clone()),
        },
    ];
    let (shown, left, top) = compose((2, 1), &layers, root).unwrap();
    assert!(Arc::ptr_eq(&shown, &child));
    assert_eq!((left, top), (-1, 0));
    assert_eq!(shown.as_slice(), &[0xff000001, 0xff000002, 0xff000003]);
    assert_eq!(shown.damage_since(&child), Some((0, 0, 0, 0)));
    let translucent = Arc::new(Pixels::copy(2, 1, 2, &[0xff112233, 0x80800000], false).unwrap());
    let layers = [
        Layer {
            x: 0,
            y: 0,
            pixels: None,
        },
        Layer {
            x: 0,
            y: 0,
            pixels: Some(translucent),
        },
    ];
    let mut reads = 0;
    let (shown, _, _) = compose((2, 1), &layers, || {
        reads += 1;
        Some(solid(0xff0000ff, 2, 1))
    })
    .unwrap();
    assert_eq!(reads, 1);
    assert_eq!(shown.as_slice(), &[0xff112233, 0xff80007f]);
}

#[test]
fn reported_damage_reconstructs_order_changes_moves_and_unmap() {
    let mut tree = Tree::default();
    assert!(tree.add(4, 2, 1));
    assert!(tree.add(5, 3, 1));
    tree.commit(1, None);
    tree.mode(2, false);
    tree.mode(3, false);
    let root = || Some(solid(0xff001122, 8, 4));
    let red = Arc::new(solid(0xffff0000, 2, 2));
    let blue = Arc::new(solid(0xff0000ff, 2, 2));
    tree.position(2, 2, 1);
    tree.position(3, 3, 1);
    tree.commit(1, None);
    let (mut previous, _, _) = compose((8, 4), &tree.layers(1), root).unwrap();
    let mut screen = previous.as_slice().to_vec();
    let mut check = |tree: &Tree, expected| {
        let (next, _, _) = compose((8, 4), &tree.layers(1), root).unwrap();
        let (x, y, w, h) = next.damage_since(&previous).unwrap();
        assert_eq!((x, y, w, h), expected);
        for row in y..y + h {
            let span = row * 8 + x..row * 8 + x + w;
            screen[span.clone()].copy_from_slice(&next.as_slice()[span]);
        }
        assert_eq!(&screen, next.as_slice());
        previous = next;
    };
    tree.commit(2, Some(Some(red)));
    check(&tree, (2, 1, 2, 2));
    tree.commit(3, Some(Some(blue)));
    check(&tree, (3, 1, 2, 2));
    assert!(tree.place(2, 3, true));
    tree.commit(1, None);
    check(&tree, (3, 1, 1, 2));
    tree.position(2, 0, 0);
    tree.commit(1, None);
    check(&tree, (0, 0, 4, 3));
    tree.commit(2, Some(None));
    check(&tree, (0, 0, 2, 2));
    check(&tree, (0, 0, 0, 0));
    assert!(solid(0xff221100, 5, 5).damage_since(&previous).is_none());
}
