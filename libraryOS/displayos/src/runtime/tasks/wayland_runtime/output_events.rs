// Both presentation devices advertise their actual logical pixel surface.
fn output_events(
    pixels: [i32; 2],
    mm: [i32; 2],
    refresh_mhz: i32,
    version: u32,
    scale: i32,
) -> Vec<(u16, Vec<u8>)> {
    fn string(dst: &mut Vec<u8>, text: &str) {
        let len = text.len() + 1;
        dst.extend((len as u32).to_le_bytes());
        dst.extend(text.as_bytes());
        dst.resize(dst.len() + align4(len) - text.len(), 0);
    }
    let mut geometry = Vec::new();
    for value in [0, 0, mm[0], mm[1], 0] {
        geometry.extend(value.to_le_bytes());
    }
    string(&mut geometry, "Kagiroi");
    string(&mut geometry, "Virtual");
    geometry.extend(0i32.to_le_bytes());
    let mut mode = Vec::new();
    for value in [3, pixels[0], pixels[1], refresh_mhz] {
        mode.extend(value.to_le_bytes());
    }
    let mut events = Vec::new();
    events.push((0, geometry));
    events.push((1, mode));
    if version >= 2 {
        events.push((3, scale.to_le_bytes().to_vec()));
        events.push((2, Vec::new()));
    }
    events
}
