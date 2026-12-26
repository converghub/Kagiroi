//! Complete, caller-sized Linux startup stack. Mapping a small prefix does not
//! create a grow-down reservation; every page in this layout must be backed
//! before the initial image is published.

const PAGE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxStackLayout {
    top: usize,
    start: usize,
    end: usize,
}

impl LinuxStackLayout {
    /// Select the established Linux virtual-address placement and the caller's
    /// page budget. The page above the initial SP remains part of that budget.
    pub fn for_target(stack_top_hint: usize, pages: usize) -> Option<Self> {
        #[cfg(target_arch = "aarch64")]
        let top = {
            let _ = stack_top_hint;
            0x0000_0003_7FFF_EFF0usize
        };
        #[cfg(not(target_arch = "aarch64"))]
        let top = stack_top_hint;
        Self::from_top(top, pages)
    }

    fn from_top(top: usize, pages: usize) -> Option<Self> {
        let top = top & !15;
        let end = (top & !(PAGE - 1)).checked_add(2 * PAGE)?;
        let bytes = pages.checked_mul(PAGE)?;
        let start = end.checked_sub(bytes)?;
        if pages == 0 || start < PAGE || top < start || top >= end {
            return None;
        }
        Some(Self { top, start, end })
    }

    pub fn top(self) -> usize {
        self.top
    }
    pub fn start(self) -> usize {
        self.start
    }
    pub fn end(self) -> usize {
        self.end
    }

    pub fn contains_image(self, start: usize, bytes: usize) -> bool {
        bytes != 0
            && start >= self.start
            && start.checked_add(bytes).is_some_and(|end| end <= self.top)
    }

    pub fn map_with<E>(
        self,
        mut map: impl FnMut(usize) -> Result<(), E>,
    ) -> Result<(), (usize, E)> {
        for page in (self.start..self.end).step_by(PAGE) {
            map(page).map_err(|error| (page, error))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn declared_stack_covers_the_observed_gtk_fault_and_exactly_256_pages() {
        let stack = LinuxStackLayout::from_top(0x0000_0003_7FFF_EFF0, 256).unwrap();
        let fault = 0x0000_0003_7FFF_4150;
        let old_start = (stack.top() - 8 * PAGE) & !(PAGE - 1);
        assert!(fault < old_start);
        assert!(stack.contains_image(fault, 16));
        assert_eq!(stack.end(), 0x0000_0003_8000_0000);
        let mut pages = Vec::new();
        stack
            .map_with(|page| {
                pages.push(page);
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(pages.len(), 256);
        assert_eq!(pages[0], stack.start());
        assert_eq!(pages[255] + PAGE, stack.end());
        assert!(pages.windows(2).all(|w| w[1] - w[0] == PAGE));
    }

    #[test]
    fn initial_image_and_guard_boundaries_are_checked() {
        let stack = LinuxStackLayout::from_top(0x7FFF_EFF8, 256).unwrap();
        assert_eq!(stack.top() & 15, 0);
        assert!(stack.contains_image(stack.top() - 16 * 1024, 16 * 1024));
        assert!(!stack.contains_image(stack.start() - 1, 1));
        assert!(!stack.contains_image(stack.top(), 1));
        assert!(!stack.contains_image(usize::MAX, 2));
        assert!(!stack.contains_image(stack.start(), 0));
    }

    #[test]
    fn invalid_layout_is_rejected_before_any_mapping() {
        for (top, pages) in [
            (0, 256),
            (0x10000, 0),
            (0x10000, 1),
            (0x1000, 256),
            (usize::MAX, 256),
            (0x10000, usize::MAX),
        ] {
            assert!(LinuxStackLayout::from_top(top, pages).is_none());
        }
    }

    #[test]
    fn first_mapping_error_stops_the_extent_without_retry() {
        let stack = LinuxStackLayout::from_top(0x7FFF_EFF0, 256).unwrap();
        let mut visited = Vec::new();
        let result = stack.map_with(|page| {
            visited.push(page);
            if visited.len() == 3 { Err(17) } else { Ok(()) }
        });
        assert_eq!(result, Err((stack.start() + 2 * PAGE, 17)));
        assert_eq!(visited.len(), 3);
    }
}
