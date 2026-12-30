//! A lease on a frame stored in the renderer that imported it.
use std::rc::Rc;

#[derive(Clone)]
pub struct SnapshotHandle(Rc<Lease>);

struct Lease {
    id: u64,
    release: Box<dyn Fn(u64)>,
}

impl SnapshotHandle {
    pub fn new(id: u64, release: impl Fn(u64) + 'static) -> Self {
        Self(Rc::new(Lease {
            id,
            release: Box::new(release),
        }))
    }

    pub fn id(&self) -> u64 {
        self.0.id
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        (self.release)(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closing_a_window_keeps_its_snapshot_until_the_last_animation_ends() {
        let released = Rc::new(std::cell::Cell::new(None));
        let seen = released.clone();
        let live = SnapshotHandle::new(42, move |id| seen.set(Some(id)));
        let closing = live.clone();
        drop(live);
        assert_eq!(released.get(), None);
        drop(closing);
        assert_eq!(released.get(), Some(42));
    }
}
