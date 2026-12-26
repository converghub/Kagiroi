#![allow(dead_code)]

use crate::Result;

pub trait SyscallHandler {
    fn handle_syscall(&self, syscall_num: usize, args: &[usize]) -> Result<usize>;
}

#[derive(Debug)]
pub struct SyscallContext {
    pub syscall_num: usize,
    pub args: [usize; 6],
}
