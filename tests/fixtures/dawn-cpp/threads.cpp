#include <pthread.h>
#include <sys/rseq.h>
#include <stdio.h>

static int ready, switched;
static rseq *area() {
  auto* tls = static_cast<char*>(__builtin_thread_pointer());
  return reinterpret_cast<rseq*>(tls + __rseq_offset);
}

extern "C" int run_section(rseq*, rseq_cs*, int*, int*);
asm(R"(
.text
.balign 4
.global run_section
run_section:
    adr x9, 1f
    adr x10, 2f
    sub x10, x10, x9
    adr x11, 3f
    stp x9, x10, [x1, #8]
    str x11, [x1, #24]
    str x1, [x0, #8]
1:  mov w9, #1
    stlr w9, [x2]
4:  ldar w10, [x3]
    cbz w10, 4b
2:  mov w0, #0
    ret
    .inst 0xd428bc00
3:  mov w0, #1
    ret
)");

static void* peer(void* parent) {
  while (!__atomic_load_n(&ready,__ATOMIC_ACQUIRE)) {}
  auto *local = area();
  const bool separate = local != parent && local->cpu_id == 0 && !local->rseq_cs;
  __atomic_store_n(&switched, separate ? 1 : 2, __ATOMIC_RELEASE);
  return nullptr;
}

int main() {
  if (!__rseq_size || area()->cpu_id != 0) return 1;
  pthread_t worker;
  if (pthread_create(&worker,nullptr,peer,area())) return 2;
  rseq_cs record{};
  int interrupted = run_section(area(),&record,&ready,&switched);
  if (pthread_join(worker,nullptr)) return 3;
  if (!interrupted || area()->rseq_cs || switched != 1) return 4;
  puts("preempted, resumed, independent TLS");
}
