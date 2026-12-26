#![allow(dead_code)]

use sha2::{Digest, Sha256};

pub const VISUAL_SCENE_GRAPH_SCHEMA_V1: &str = "kagiroi.displayos.visual_scene_graph.v1";
pub const VISUAL_SCENE_GRAPH_RECEIPT_SCHEMA_V1: &str =
    "kagiroi.displayos.visual_scene_graph_receipt.v1";
pub const DAWN2_SCENE_MODEL: &str = "dawn2-reactor-cockpit-v1";
pub const MAX_VISUAL_NODES: usize = 8;
pub const DIGEST_ZERO: [u8; 32] = [0; 32];
const DAMAGE_UNBOUND: u8 = u8::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisualNodeV1 {
    pub node_id: u16,
    pub parent_id: u16,
    pub role: &'static str,
    pub region: &'static str,
    pub x: i16,
    pub y: i16,
    pub w: u16,
    pub h: u16,
    pub z: i16,
    pub style_hash: u64,
    pub text_hash: u64,
    pub damage_rect_index: u8,
    pub visible: bool,
}

impl VisualNodeV1 {
    pub const fn empty() -> Self {
        Self {
            node_id: 0,
            parent_id: 0,
            role: "",
            region: "",
            x: 0,
            y: 0,
            w: 0,
            h: 0,
            z: 0,
            style_hash: 0,
            text_hash: 0,
            damage_rect_index: DAMAGE_UNBOUND,
            visible: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisualSceneGraphV1 {
    pub schema: &'static str,
    pub visual_model: &'static str,
    pub run_id: u64,
    pub node_count: usize,
    pub nodes: [VisualNodeV1; MAX_VISUAL_NODES],
    pub scene_digest: [u8; 32],
    pub required_nodes_present: bool,
    pub layout_stable: bool,
    pub hit_test_stable: bool,
    pub diff_to_damage_rects: bool,
    pub no_heap_path: bool,
}

impl VisualSceneGraphV1 {
    pub const fn empty() -> Self {
        Self {
            schema: VISUAL_SCENE_GRAPH_SCHEMA_V1,
            visual_model: DAWN2_SCENE_MODEL,
            run_id: 0,
            node_count: 0,
            nodes: [VisualNodeV1::empty(); MAX_VISUAL_NODES],
            scene_digest: DIGEST_ZERO,
            required_nodes_present: false,
            layout_stable: false,
            hit_test_stable: false,
            diff_to_damage_rects: false,
            no_heap_path: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisualSceneGraphReceiptInputV1<'a> {
    pub graph: &'a VisualSceneGraphV1,
    pub same_run_binding: bool,
    pub screenshot_only_claim: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisualSceneGraphReceiptV1 {
    pub schema: &'static str,
    pub visual_model: &'static str,
    pub node_count: usize,
    pub scene_digest: [u8; 32],
    pub scene_digest_bound: bool,
    pub required_nodes_present: bool,
    pub layout_stable: bool,
    pub hit_test_stable: bool,
    pub diff_to_damage_rects: bool,
    pub same_run_binding: bool,
    pub screenshot_is_proof: bool,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
    pub blocking_reason: &'static str,
}

pub fn dawn2_scene_graph(width_px: u16, height_px: u16) -> VisualSceneGraphV1 {
    let mut graph = VisualSceneGraphV1::empty();
    graph.run_id = 1;
    let outer_x = 10i16;
    let outer_y = 10i16;
    let outer_w = width_px.saturating_sub(20).max(96);
    let outer_h = height_px.saturating_sub(20).max(96);
    let body_y = outer_y + 50;
    let body_h = outer_h.saturating_sub(50 + 26 + 8 + 16).max(72);
    let left_w = ((outer_w as u32 * 24 / 100) as u16).clamp(132, 210);
    let right_w = ((outer_w as u32 * 30 / 100) as u16).clamp(168, 250);
    let gap = 10u16;
    let graph_w = outer_w
        .saturating_sub(left_w)
        .saturating_sub(right_w)
        .saturating_sub(gap * 2)
        .saturating_sub(28)
        .max(150);
    let left = node(
        1,
        0,
        "system_vitals",
        "system_vital_panel",
        outer_x + 14,
        body_y,
        left_w,
        body_h,
        1,
        0,
    );
    let reactor = node(
        2,
        0,
        "central_reactor",
        "reactor_core",
        left.x + left.w as i16 + gap as i16,
        body_y,
        graph_w,
        body_h,
        2,
        1,
    );
    let right_x = reactor.x + reactor.w as i16 + gap as i16;
    let proof_h = ((body_h as u32 * 54 / 100) as u16).max(48);
    let proof = node(
        3,
        0,
        "proof_boundary",
        "proof_boundary_panel",
        right_x,
        body_y,
        right_w,
        proof_h,
        3,
        2,
    );
    let blocker = node(
        4,
        0,
        "current_blocker",
        "current_blocker",
        right_x,
        body_y + proof_h as i16 + 8,
        right_w,
        body_h.saturating_sub(proof_h).saturating_sub(8),
        4,
        3,
    );
    let timeline = node(
        5,
        0,
        "timeline",
        "timeline",
        outer_x + 14,
        outer_y + outer_h as i16 - 40,
        outer_w.saturating_sub(28),
        26,
        5,
        4,
    );
    let capability = node(
        6,
        2,
        "capability_flow",
        "capability_flow",
        reactor.x + 10,
        reactor.y + reactor.h as i16 - 24,
        reactor.w.saturating_sub(20),
        14,
        6,
        5,
    );
    graph.nodes = [
        left,
        reactor,
        proof,
        blocker,
        timeline,
        capability,
        VisualNodeV1::empty(),
        VisualNodeV1::empty(),
    ];
    graph.node_count = 6;
    graph.required_nodes_present = required_nodes_present(&graph);
    graph.layout_stable = layout_stable(&graph);
    graph.hit_test_stable = graph.layout_stable;
    graph.diff_to_damage_rects = graph.nodes[..graph.node_count]
        .iter()
        .all(|node| node.damage_rect_index != DAMAGE_UNBOUND);
    graph.no_heap_path = true;
    graph.scene_digest = scene_digest(&graph);
    graph
}

pub fn dawn2_scene_graph_receipt_snapshot() -> VisualSceneGraphReceiptV1 {
    let graph = dawn2_scene_graph(1280, 720);
    visual_scene_graph_receipt(VisualSceneGraphReceiptInputV1 {
        graph: &graph,
        same_run_binding: graph.run_id != 0,
        screenshot_only_claim: false,
        release_proof: false,
    })
}

pub fn visual_scene_graph_receipt(
    input: VisualSceneGraphReceiptInputV1<'_>,
) -> VisualSceneGraphReceiptV1 {
    let digest_bound = input.graph.scene_digest != DIGEST_ZERO;
    let accepted = input.graph.node_count >= 6
        && input.graph.required_nodes_present
        && input.graph.layout_stable
        && input.graph.hit_test_stable
        && input.graph.diff_to_damage_rects
        && input.graph.no_heap_path
        && digest_bound
        && input.same_run_binding
        && !input.screenshot_only_claim
        && !input.release_proof;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if input.graph.node_count < 6 || !input.graph.required_nodes_present {
        "SCENE_GRAPH_REQUIRED_NODE_MISSING"
    } else if !input.graph.layout_stable || !input.graph.hit_test_stable {
        "SCENE_GRAPH_LAYOUT_UNSTABLE"
    } else if !input.graph.diff_to_damage_rects {
        "SCENE_GRAPH_DAMAGE_DIFF_MISSING"
    } else if !digest_bound {
        "SCENE_GRAPH_DIGEST_MISSING"
    } else if !input.same_run_binding {
        "SCENE_GRAPH_SAME_RUN_MISSING"
    } else if input.screenshot_only_claim {
        "SCENE_GRAPH_SCREENSHOT_ONLY"
    } else if input.release_proof {
        "SCENE_GRAPH_RELEASE_PROOF_OVERCLAIM"
    } else {
        "SCENE_GRAPH_RECEIPT_INVALID"
    };
    VisualSceneGraphReceiptV1 {
        schema: VISUAL_SCENE_GRAPH_RECEIPT_SCHEMA_V1,
        visual_model: DAWN2_SCENE_MODEL,
        node_count: input.graph.node_count,
        scene_digest: input.graph.scene_digest,
        scene_digest_bound: digest_bound,
        required_nodes_present: input.graph.required_nodes_present,
        layout_stable: input.graph.layout_stable,
        hit_test_stable: input.graph.hit_test_stable,
        diff_to_damage_rects: input.graph.diff_to_damage_rects,
        same_run_binding: input.same_run_binding,
        screenshot_is_proof: false,
        acceptance_eligible: accepted,
        release_proof: false,
        blocking_reason,
    }
}

pub fn digest_hex_prefix(digest: &[u8; 32]) -> u32 {
    u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]])
}

fn node(
    node_id: u16,
    parent_id: u16,
    role: &'static str,
    region: &'static str,
    x: i16,
    y: i16,
    w: u16,
    h: u16,
    z: i16,
    damage_rect_index: u8,
) -> VisualNodeV1 {
    VisualNodeV1 {
        node_id,
        parent_id,
        role,
        region,
        x,
        y,
        w,
        h,
        z,
        style_hash: stable_hash(role.as_bytes()),
        text_hash: stable_hash(region.as_bytes()),
        damage_rect_index,
        visible: w > 0 && h > 0,
    }
}

fn required_nodes_present(graph: &VisualSceneGraphV1) -> bool {
    [
        "central_reactor",
        "proof_boundary",
        "system_vitals",
        "timeline",
        "capability_flow",
        "current_blocker",
    ]
    .iter()
    .all(|role| {
        graph.nodes[..graph.node_count]
            .iter()
            .any(|node| node.role == *role)
    })
}

fn layout_stable(graph: &VisualSceneGraphV1) -> bool {
    graph.nodes[..graph.node_count]
        .iter()
        .all(|node| node.visible && node.w >= 10 && node.h >= 10)
}

fn scene_digest(graph: &VisualSceneGraphV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(VISUAL_SCENE_GRAPH_SCHEMA_V1.as_bytes());
    hasher.update([0]);
    hasher.update(graph.visual_model.as_bytes());
    hasher.update((graph.node_count as u64).to_le_bytes());
    for node in graph.nodes.iter().take(graph.node_count) {
        hasher.update(node.node_id.to_le_bytes());
        hasher.update(node.parent_id.to_le_bytes());
        hasher.update(node.role.as_bytes());
        hasher.update([0]);
        hasher.update(node.region.as_bytes());
        hasher.update([0]);
        hasher.update(node.x.to_le_bytes());
        hasher.update(node.y.to_le_bytes());
        hasher.update(node.w.to_le_bytes());
        hasher.update(node.h.to_le_bytes());
        hasher.update(node.z.to_le_bytes());
        hasher.update(node.style_hash.to_le_bytes());
        hasher.update(node.text_hash.to_le_bytes());
        hasher.update([node.damage_rect_index, node.visible as u8]);
    }
    let digest = hasher.finalize();
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&digest[..]);
    bytes
}

fn stable_hash(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash.max(1)
}
