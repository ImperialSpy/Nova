//! Change tracking for the one backing that needs it (`Backing::Tracked`): a stamp per page, the number of the
//! submission sweep that last found it written; a copy holds a page if its stamp is not newer than the copy's.

use std::collections::HashMap;

#[derive(Default)]
pub struct Stamps {
    sweep: u64,
    page: HashMap<u64, u64>,
}

impl Stamps {
    /// A new sweep begins (one per submission); returns its number.
    pub fn begin_sweep(&mut self) -> u64 {
        self.sweep += 1;
        self.sweep
    }
    /// The sweep found page `p` (a page number) written.
    pub fn written(&mut self, p: u64) {
        self.page.insert(p, self.sweep);
    }
    /// Whether a copy taken at sweep `taken` holds pages `[first, last)`.
    pub fn holds(&self, first: u64, last: u64, taken: u64) -> bool {
        (first..last).all(|p| self.page.get(&p).is_none_or(|&s| s <= taken))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_copy_holds_what_was_written_before_it() {
        let mut s = super::Stamps::default();
        let one = s.begin_sweep();
        s.written(10);
        assert!(s.holds(10, 11, one));
        let two = s.begin_sweep();
        s.written(11);
        assert!(!s.holds(10, 12, one));
        assert!(s.holds(10, 12, two));
    }
}
