// SPDX-License-Identifier: MIT
import { ansiDecode } from './runtime/memory.js';
import { checkBuffer } from './runtime/files.js';

export function installStringFormatting(api) {
  const format = (out, fmt, args, wide) => {
    if (!out || !fmt) return api.fail(87, 0xffffffff);
    const input = api.str(fmt, wide);
    let result = '',
      at = 0;
    const next = () => {
      const v = api.m.u32(args);
      args += 4;
      return v;
    };
    while (at < input.length && result.length < 1023) {
      if (input[at] !== '%') {
        result += input[at++];
        continue;
      }
      const spec = /^%([-#0]*)(\d*)(?:\.(\d+))?(I64|I32|l|h|w)?([%csCSdiuxXp])/.exec(
        input.slice(at)
      );
      if (!spec) throw Error('unsupported wsprintf conversion');
      at += spec[0].length;
      const [, flags, width, precision, modifier, type] = spec;
      if (type === '%') {
        result += '%';
        continue;
      }
      const arg = next();
      let value = '',
        prefix = '';
      if ('sScC'.includes(type)) {
        const unicode =
          modifier === 'l' || modifier === 'w'
            ? true
            : modifier === 'h'
              ? false
              : type === type.toUpperCase()
                ? !wide
                : wide;
        if (type.toLowerCase() === 's') value = arg ? api.str(arg, unicode) : '(null)';
        else
          value = unicode ? String.fromCharCode(arg & 65535) : ansiDecode(Uint8Array.of(arg & 255));
        if (precision !== undefined) value = value.slice(0, Number(precision));
      } else {
        const bits = modifier === 'I64' ? 64 : modifier === 'h' ? 16 : 32;
        let number = BigInt(arg);
        if (bits === 64) number |= BigInt(next()) << 32n;
        number = 'di'.includes(type) ? BigInt.asIntN(bits, number) : BigInt.asUintN(bits, number);
        if (number < 0n) {
          prefix = '-';
          number = -number;
        }
        const hex = 'xXp'.includes(type);
        value = number.toString(hex ? 16 : 10);
        if (type === 'X' || type === 'p') value = value.toUpperCase();
        if (hex && flags.includes('#') && number) prefix = type === 'X' ? '0X' : '0x';
        const min = type === 'p' ? 8 : Number(precision || 0);
        value = value.padStart(Math.min(1023, min), '0');
      }
      const n = Math.min(1023, Number(width) || 0);
      if (flags.includes('0') && !flags.includes('-'))
        value = prefix + value.padStart(Math.max(0, n - prefix.length), '0');
      else {
        value = prefix + value;
        value = flags.includes('-') ? value.padEnd(n) : value.padStart(n);
      }
      result += value;
    }
    result = result.slice(0, 1023);
    checkBuffer(api.m, out, (result.length + 1) * (wide ? 2 : 1));
    api.m.string(out, result, wide);
    return result.length;
  };
  for (const wide of [false, true]) {
    const s = wide ? 'W' : 'A';
    api.add(
      'user32.dll',
      'wsprintf' + s,
      2,
      (out, fmt) => format(out, fmt, api.p.apiStack + 12, wide),
      true
    );
    api.add('user32.dll', 'wvsprintf' + s, 3, (out, fmt, list) => format(out, fmt, list, wide));
  }
}
