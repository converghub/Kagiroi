// SPDX-License-Identifier: Apache-2.0 OR GPL-2.0-or-later
// Freestanding bridge to kwemu's AArch64 EL0 core. Kagiroi supplies the
// executable, page mappings, register state and syscall responses.
#include "kw_emu.h"
#include <stddef.h>
#define PAGE 4096u
#define RAM (256u * 1024u * 1024u)
#define END_VA (UINT64_C(1) << 38)
static unsigned char cpu_bytes[KW_CPU_SIZE] __attribute__((aligned(16)));
// kwemu is freestanding. Its linear heap after the linked stack and data
// belongs to guest frames; expand it only when mapping actually needs pages.
extern unsigned char __heap_base;
#define ram ((unsigned char *)(((uintptr_t)&__heap_base + PAGE - 1) & ~(uintptr_t)(PAGE - 1)))
int reserve_ram(uint32_t bytes) {
  if (bytes > RAM) return 0;
  size_t needed = ((uintptr_t)ram + bytes + 65535) / 65536;
  size_t current = __builtin_wasm_memory_size(0);
  return needed <= current || __builtin_wasm_memory_grow(0, needed - current) != (size_t)-1;
}
static struct kw_regs regs;
static uint32_t next_page;
// Frame zero holds the free-list head. It is never guest mapped.
static uint32_t *free_head(void) { return (uint32_t *)ram; }
static uint32_t *free_count(void) { return ((uint32_t *)ram) + 1; }
static struct kw_cpu *cpu(void) { return (struct kw_cpu *)cpu_bytes; }
static uint32_t alloc_page(void) {
  if (*free_head()) {
    uint32_t page = *free_head();
    *free_head() = *(uint32_t *)(ram + page);
    --*free_count();
    __builtin_memset(ram + page, 0, PAGE);
    return page;
  }
  if (next_page >= RAM / PAGE)
    return 0;
  return next_page++ * PAGE;
}
static uint64_t *leaf(uint64_t va, int make) {
  if (va >= END_VA)
    return 0;
  uint32_t table = PAGE;
  for (int shift = 30; shift >= 21; shift -= 9) {
    uint64_t *e = ((uint64_t *)(ram + table)) + ((va >> shift) & 511);
    if (!*e && make) {
      uint32_t off = alloc_page();
      if (!off)
        return 0;
      *e = ((uint64_t)off >> 2) | 1;
    }
    if ((*e & 15) != 1)
      return 0;
    table = (uint32_t)((*e >> 10) << 12);
  }
  return ((uint64_t *)(ram + table)) + ((va >> 12) & 511);
}
void initialize(void) {
  if (!reserve_ram(2 * PAGE)) __builtin_trap();
  next_page = 2;
  kw_cpu_init(cpu());
  cpu()->phys_base = (uintptr_t)ram;
  kw_set_pgd(cpu(), PAGE);
}
// Existing physical backing is preserved for mprotect. Fresh anonymous maps
// and MAP_FIXED replacements are zero-filled by the caller before publication.
int map_page(uint64_t va, unsigned prot) {
  if ((va & (PAGE - 1)) || (prot & ~7u))
    return 0;
  uint64_t *e = leaf(va, 1);
  if (!e)
    return 0;
  uint32_t off = (uint32_t)((*e >> 10) << 12);
  if (!off) {
    off = alloc_page();
    if (!off)
      return 0;
  }
  unsigned rwx = (prot & 2) ? (prot | 1) : prot;
  *e = ((uint64_t)off >> 2) | 0xd1 | (rwx << 1);
  return 1;
}
// Count the intermediate tables and backing frames before a mapping can
// modify existing pages. A failed reservation leaves the old range intact.
int can_map(uint64_t va, uint32_t length, uint32_t byte_budget) {
  if (!length || va >= END_VA || length > END_VA - va || va % PAGE)
    return 0;
  uint32_t previous_root = UINT32_MAX, previous_middle = UINT32_MAX, needed = 0;
  for (uint64_t p = va; p < va + length; p += PAGE) {
    uint32_t root = (uint32_t)(p >> 30), middle = (uint32_t)(p >> 21);
    uint64_t top = ((uint64_t *)(ram + PAGE))[root & 511];
    uint64_t mid =
        top ? ((uint64_t *)(ram + ((top >> 10) << 12)))[middle & 511] : 0;
    if (!top && root != previous_root)
      ++needed;
    if (!mid && middle != previous_middle)
      ++needed;
    if (!mid || !((uint64_t *)(ram + ((mid >> 10) << 12)))[(p >> 12) & 511])
      ++needed;
    previous_root = root;
    previous_middle = middle;
  }
  uint32_t extra = needed > *free_count() ? needed - *free_count() : 0;
  if (extra > RAM / PAGE - next_page) return 0;
  uint32_t bytes = (next_page + extra) * PAGE;
  return bytes <= byte_budget && reserve_ram(bytes);
}
void unmap_page(uint64_t va) {
  uint64_t *e = leaf(va, 0);
  if (e && (*e & 1)) {
    uint32_t page = (uint32_t)((*e >> 10) << 12);
    *(uint32_t *)(ram + page) = *free_head();
    *free_head() = page;
    ++*free_count();
    *e = 0;
  }
}
void flush(uint64_t start, uint64_t end) {
  kw_flush_tlb_range(cpu(), start, end);
}
uint32_t host_pointer(uint64_t va, unsigned prot) {
  uint64_t *e = leaf(va, 0);
  if (!e || !(*e & 1) || (((*e >> 1) & prot) != prot))
    return 0;
  return (uint32_t)(uintptr_t)(ram + ((*e >> 10) << 12) + (va & (PAGE - 1)));
}
void start(uint64_t pc, uint64_t sp) {
  regs.pc = pc;
  regs.sp = sp;
}
uint64_t reg(unsigned n) { return n < 31 ? regs.x[n] : regs.pc; }
// Abort an interrupted guest rseq without rebuilding its stack or TLS.
void restart_sequence(uint64_t pc) { regs.pc = pc; }
// A context switch invalidates the local exclusive reservation, including when
// resuming a parent after its child has changed the same virtual address.
void switch_thread(void) { kw_clear_reservation(cpu()); }
void start_thread(uint64_t sp, uint64_t tls, unsigned set_tls) {
  regs.sp = sp;
  if (set_tls) regs.tpidr_el0 = tls;
  regs.x[0] = 0;
}
void result(uint64_t value) { regs.x[0] = value; }
unsigned run_slice(unsigned count) {
  cpu()->budget = count;
  return kw_run(cpu(), &regs);
}
uint64_t fault_address(void) { return cpu()->ev.addr; }
// A child inherits only the parent's mapped RAM and architectural registers.
// Its decoded code cache is fresh.
uint32_t ram_start(void) { return (uint32_t)(uintptr_t)ram; }
uint32_t ram_used(void) { return next_page * PAGE; }
uint32_t registers_start(void) { return (uint32_t)(uintptr_t)&regs; }
uint32_t registers_size(void) { return sizeof(regs); }
int inherited_ram(uint32_t bytes) {
  if (bytes < 2 * PAGE || bytes > RAM || bytes % PAGE)
    return 0;
  next_page = bytes / PAGE;
  kw_set_pgd(cpu(), PAGE);
  return 1;
}

uint64_t instruction_count(void) { return cpu()->icount; }
