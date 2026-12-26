import {Buffer} from 'node:buffer';

// Two FLOAT4 attributes per corner. Shade and paper UVs stay unquantized;
// face metadata and local corner number are exact integers below 384.
export function foldPaper(cityPaper) {
  const {points, faces, axis, shoulder} = cityPaper;
  const valid = (v, n) => Array.isArray(v) && v.length === n &&
    v.every(x => Number.isFinite(x) && Number.isFinite(Math.fround(x)));
  if (!Array.isArray(points) || !Array.isArray(faces) || faces.length !== 114 ||
      Math.fround(axis) !== Math.fround(.12) || Math.fround(shoulder) !== Math.fround(.45)) {
    throw new RangeError('Vermillion requires the 114-face twin-hinge mesh');
  }
  const bytes = Buffer.alloc(faces.length * 3 * 32);
  let offset = 0;
  for (const [a, b, c, tint, u, v, w] of faces) {
    if (!valid(tint, 3)) throw new TypeError('Invalid paper attributes');
    const [shade, stock, mask] = tint;
    if (!Number.isInteger(stock) || stock < 0 || stock > 5 ||
        !Number.isInteger(mask) || mask < 0 || mask >= 16 || new Set([a, b, c]).size !== 3) {
      throw new RangeError('Invalid paper facet');
    }
    for (const [corner, index] of [a, b, c].entries()) {
      const p = points[index], uv = [u, v, w][corner];
      if (!Number.isInteger(index) || !valid(p, 4) || ![-1, 0, 1].includes(p[3]) || !valid(uv, 2)) {
        throw new TypeError('Invalid paper corner');
      }
      const code = 64 * stock + 4 * mask + corner;
      for (const x of [...p, ...uv, shade, code]) offset = bytes.writeFloatLE(x, offset);
    }
  }
  return bytes;
}
