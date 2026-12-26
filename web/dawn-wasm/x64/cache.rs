// Included in remu64::engine by prepare.py. This engine has one 64-bit
// address space and no executable page can ever be rewritten or unmapped.
// Each instance owns its cache, including when two files share an address.
#[derive(Clone, Default)]
pub struct DawnCache {
    slots: Vec<Option<(u64, Instruction)>>,
    pub hits: u32,
}

impl DawnCache {
    pub fn enable(&mut self) {
        self.slots.resize(4096, None);
    }

    fn get(&mut self, address: u64) -> Option<Instruction> {
        if self.slots.is_empty() {
            return None;
        }
        let (key, inst) = self.slots[address as usize & 4095]?;
        if address != key {
            return None;
        }
        self.hits = self.hits.saturating_add(1);
        Some(inst)
    }

    fn store(&mut self, address: u64, inst: Instruction) {
        if !self.slots.is_empty() {
            self.slots[address as usize & 4095] = Some((address, inst));
        }
    }
}
