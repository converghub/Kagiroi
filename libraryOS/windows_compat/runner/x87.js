// SPDX-License-Identifier: MIT
import { CPU } from './runtime/cpu.js';
import { checkBuffer } from './runtime/files.js';

export function installX87() {
  const x87 = CPU.prototype.x87;
  CPU.prototype.x87 = function (opcode) {
    const modrm = this.m.page(this.eip, 'x').bytes[this.eip & 4095];
    const sub = (modrm >>> 3) & 7;
    if (opcode === 0xd9 && modrm < 0xc0 && (sub === 4 || sub === 6)) {
      const address = this.operand(32).a,
        step = this.op16 ? 2 : 4,
        top = (8 - this.fpu.length) & 7;
      const fields = 7;
      checkBuffer(this.m, address, step * fields, sub === 6 ? 'w' : 'r');
      let tag = 0xffff;
      for (let i = 0; i < this.fpu.length; i++) {
        const v = this.fpu[i],
          t = v === 0 ? 1 : Number.isFinite(v) ? 0 : 2,
          pos = ((top + i) & 7) * 2;
        tag = (tag & ~(3 << pos)) | (t << pos);
      }
      if (sub === 6) {
        const last = this.lastX87 || { ip: 0, data: 0, op: 0 };
        this.m.fill(address, step * fields);
        this.m.w16(address, this.fpuControl);
        this.m.w16(address + step, (this.fpuStatus & ~0x3800) | (top << 11));
        this.m.w16(address + 2 * step, tag);
        if (this.op16) {
          this.m.w16(address + 6, last.ip);
          this.m.w16(address + 10, last.data);
        } else {
          this.m.w32(address + 12, last.ip);
          this.m.w16(address + 18, last.op);
          this.m.w32(address + 20, last.data);
        }
        this.fpuControl |= 63;
      } else {
        const status = this.m.u16(address + step);
        if (((status >>> 11) & 7) !== top || this.m.u16(address + step * 2) !== tag)
          throw Error('restoring a different physical x87 register stack is unsupported');
        this.fpuControl = this.m.u16(address);
        this.fpuStatus = status & ~0x3800;
        this.lastX87 = this.op16
          ? { ip: this.m.u16(address + 6), data: this.m.u16(address + 10), op: 0 }
          : {
              ip: this.m.u32(address + 12),
              data: this.m.u32(address + 20),
              op: this.m.u16(address + 18) & 2047
            };
      }
      return;
    }
    if (
      !(opcode === 0xd9 && modrm < 0xc0 && (sub === 5 || sub === 7)) &&
      !(opcode === 0xdf && modrm === 0xe0)
    ) {
      let data = this.lastX87?.data || 0;
      if (modrm < 0xc0) {
        const ip = this.eip;
        data = this.operand(32).a;
        this.eip = ip;
      }
      this.lastX87 = { ip: this.start, data, op: ((opcode & 7) << 8) | modrm };
    }
    if (opcode === 0xd9 && (modrm === 0xf1 || modrm === 0xf9)) {
      this.next8();
      const y = this.fget(1),
        x = this.fpop();
      this.fpu[0] = y * (modrm === 0xf1 ? Math.log2(x) : Math.log1p(x) / Math.LN2);
      return;
    }
    if (opcode === 0xd9 && modrm === 0xf0) {
      this.next8();
      this.fpu[0] = Math.expm1(this.fget() * Math.LN2);
      return;
    }
    if (opcode === 0xd9 && modrm === 0xf3) {
      this.next8();
      const y = this.fget(1),
        x = this.fpop();
      this.fpu[0] = Math.atan2(y, x);
      return;
    }
    if (opcode !== 0xd9 || modrm !== 0xe5) return x87.call(this, opcode);
    this.next8(); // FXAM examines ST(0) without popping or raising a stack exception.
    const value = this.fpu[0];
    const bits = new DataView(new ArrayBuffer(8));
    bits.setFloat64(0, value, false);
    const sign = this.fpu.length && bits.getUint32(0, false) >>> 31 ? 0x0200 : 0;
    const classification =
      this.fpu.length === 0
        ? 0x4100
        : Number.isNaN(value)
          ? 0x0100
          : !Number.isFinite(value)
            ? 0x0500
            : value === 0
              ? 0x4000
              : 0x0400;
    this.fpuStatus = (this.fpuStatus & ~0x4700) | sign | classification;
  };
}
