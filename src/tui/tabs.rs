use std::io;
use std::path::PathBuf;

use super::state::State;

/// Several folders open at once, like browser tabs.
pub struct Tabs {
    list: Vec<State>,
    active: usize,
}

impl Tabs {
    pub fn new(first: State) -> Self {
        Self { list: vec![first], active: 0 }
    }

    pub fn current(&mut self) -> &mut State {
        &mut self.list[self.active]
    }

    pub fn active(&self) -> usize {
        self.active
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Open `dir` in a new tab right after this one, keeping the view settings.
    pub fn open(&mut self, dir: PathBuf) -> io::Result<()> {
        let from = &self.list[self.active];
        let mut tab = State::open(&dir, from.hidden)?;
        (tab.order, tab.pane) = (from.order, from.pane);
        tab.arrange();
        self.active += 1;
        self.list.insert(self.active, tab);
        Ok(())
    }

    /// Close tab `i`; false when it was the last one.
    pub fn close(&mut self, i: usize) -> bool {
        if self.list.len() == 1 {
            return false;
        }
        self.list.remove(i);
        if self.active > i || self.active == self.list.len() {
            self.active -= 1;
        }
        true
    }

    pub fn select(&mut self, i: usize) {
        if i < self.list.len() {
            self.active = i;
        }
    }

    pub fn cycle(&mut self, by: isize) {
        let n = self.list.len() as isize;
        self.active = (self.active as isize + by).rem_euclid(n) as usize;
    }

    /// Move the active tab `by` places, wrapping around.
    pub fn swap(&mut self, by: isize) {
        let n = self.list.len() as isize;
        let to = (self.active as isize + by).rem_euclid(n) as usize;
        self.list.swap(self.active, to);
        self.active = to;
    }

    /// Short names for the tab bar.
    pub fn labels(&self) -> Vec<String> {
        self.list
            .iter()
            .map(|s| match s.inside() {
                Some((archive, _)) => archive.file_name(),
                None => s.dir.file_name(),
            })
            .map(|n| n.map_or_else(|| "/".into(), |n| n.to_string_lossy().into_owned()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_and_closes_like_a_browser() {
        let tmp = std::env::temp_dir();
        let mut tabs = Tabs::new(State::open(&tmp, false).unwrap());
        tabs.open(tmp.clone()).unwrap();
        tabs.open(tmp.clone()).unwrap();
        assert_eq!((tabs.len(), tabs.active()), (3, 2));
        tabs.cycle(1);
        assert_eq!(tabs.active(), 0, "wraps around");
        tabs.select(2);
        assert!(tabs.close(2));
        assert_eq!(tabs.active(), 1, "closing the last tab focuses its neighbour");
        assert!(tabs.close(0));
        assert_eq!(tabs.active(), 0);
        assert!(!tabs.close(0), "the last tab stays");
        tabs.open(std::env::home_dir().unwrap()).unwrap();
        let before = tabs.labels();
        tabs.swap(1);
        assert_eq!(tabs.active(), 0, "wraps to the front");
        assert_eq!(tabs.labels(), [before[1].clone(), before[0].clone()]);
    }
}
