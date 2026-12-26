pub fn halt_cpu() {
    x86_64::instructions::hlt();
}
