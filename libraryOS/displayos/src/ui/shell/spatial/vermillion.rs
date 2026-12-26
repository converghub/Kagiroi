//! View-space paper pose. World axes only affect the fragment lighting.
//! Input angles are radians. The first three rows occupy VS CONST[5..7].
//! The last two values are the port and starboard hinge angles in CONST[8].xy.

pub(super) fn pose(time: f32, guide: [f32; 7], lens: [f32; 4]) -> [f32; 14] {
    let [x, y, depth, span, turn, bank, elevation] = guide;
    let dx = (x - lens[0]) * lens[2];
    let dy = (y - lens[1]) * lens[3];
    let h = libm::sqrtf(1.0 + dx * dx);
    let d = libm::sqrtf(1.0 + dx * dx + dy * dy);
    let unit = depth * lens[2] * span / 5.15;

    // A local orthonormal frame along the off-axis guide ray prevents
    // a spurious bank as the camera travels between the two towers.
    let right = [1.0 / h, 0.0, -dx / h];
    let up = [-dx * dy / (h * d), h / d, -dy / (h * d)];
    let away = [dx / d, dy / d, 1.0 / d];
    let center = [dx * depth, dy * depth, depth];

    let phase = 3.303 * time + 0.412 * libm::sinf(1.24 * time);
    let stroke = 0.5 - 0.5 * libm::cosf(1.177 * time);
    let drive = stroke * stroke;
    let lift = 0.016 * libm::sinf(0.794 * time) - 0.079 * drive * libm::sinf(phase + 0.33);
    let (s, c) = libm::sincosf(phase);
    let beat = 0.007
        + 0.036 * libm::sinf(0.82 * time)
        + drive * (0.282 * s - 0.051 * libm::sinf(2.0 * phase));
    let counter = -0.052 * bank * libm::sinf(0.79 * time);
    let (sp, cp) = libm::sincosf(0.161 + elevation + 0.038 * drive * c);
    let (sb, cb) = libm::sincosf(bank);
    let (st, ct) = libm::sincosf(turn);

    // The asset faces -Z and projection uses positive camera depth.
    // Fold first in the shader, then bank, pitch and turn the entire sheet.
    let mut rows = [0.0; 14];
    for i in 0..3 {
        let lateral = right[i] * ct + away[i] * st;
        let rear = right[i] * st - away[i] * ct;
        let vertical = up[i] * cp + rear * sp;
        rows[4 * i] = unit * (lateral * cb + vertical * sb);
        rows[4 * i + 1] = unit * (vertical * cb - lateral * sb);
        rows[4 * i + 2] = unit * (rear * cp - up[i] * sp);
        rows[4 * i + 3] = center[i] + unit * lift * up[i];
    }
    rows[12] = counter - beat;
    rows[13] = counter + beat;
    rows
}
