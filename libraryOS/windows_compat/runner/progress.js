// SPDX-License-Identifier: MIT
// With --progress an interleaved diagnostic stream gets two more chances to
// observe an unchanged state. Leaving the state cancels its pending reports.
export class ProgressNotice {
  constructor(enabled) {
    this.enabled = enabled;
    this.clear();
  }
  clear() {
    this.value = null;
    this.remaining = 0;
    this.next = Infinity;
  }
  due(value, now) {
    return value !== null && (value !== this.value || (this.remaining > 0 && now >= this.next));
  }
  sent(value, now) {
    this.remaining = value !== this.value ? (this.enabled ? 2 : 0) : this.remaining - 1;
    this.value = value;
    this.next = now + 2000;
  }
}
