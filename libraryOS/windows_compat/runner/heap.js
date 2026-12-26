// SPDX-License-Identifier: MIT
import { Heap } from './runtime/memory.js';

// Allocation picks the lowest fitting address. Keep the same order when a
// block returns to a fragmented heap; only its two neighbours can coalesce.
export function installHeapFree() {
  Heap.prototype.free = function (address) {
    if (!address) return true;
    const size = this.blocks.get(address);
    if (!size) return false;
    this.blocks.delete(address);
    const spans = this.freeBlocks;
    let left = 0,
      right = spans.length;
    while (left < right) {
      const middle = left + Math.floor((right - left) / 2);
      if (spans[middle].address < address) left = middle + 1;
      else right = middle;
    }
    const before = spans[left - 1],
      after = spans[left];
    if (before && before.address + before.size === address) {
      before.size += size;
      if (after && address + size === after.address) {
        before.size += after.size;
        spans.splice(left, 1);
      }
    } else if (after && address + size === after.address) {
      after.address = address;
      after.size += size;
    } else spans.splice(left, 0, { address, size });
    return true;
  };
}
