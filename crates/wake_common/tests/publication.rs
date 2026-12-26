use std::hash::{Hash, Hasher};
use std::sync::Barrier;
use wake_common::index::{AppendIndex, Snapshot};

#[derive(Eq, PartialEq)]
struct Collision(usize);

impl Hash for Collision {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u8(0);
    }
}

#[test]
fn racing_publishers_keep_one_value_per_full_key() {
    let entries = AppendIndex::<Collision, usize, 1>::default();
    let start = Barrier::new(8);
    std::thread::scope(|scope| {
        for worker in 0..8 {
            let entries = &entries;
            let start = &start;
            scope.spawn(move || {
                start.wait();
                for i in 0..128 {
                    let key = (i + worker) % 128;
                    let (value, won) = entries.insert(Collision(key), worker);
                    assert_eq!(won, *value == worker);
                    assert!(std::ptr::eq(entries.get(&Collision(key)).unwrap(), value));
                }
            });
        }
    });
    assert_eq!(entries.iter().count(), 128);
}

#[test]
fn stale_publisher_cannot_overwrite_a_new_generation_with_equal_contents() {
    let version = Snapshot::<usize>::default();
    let stale = version.load();
    version.store(0);
    assert!(!version.publish(&stale, 1));
    assert!(version.publish(&version.load(), 2));
    assert_eq!(*version.load(), 2);
    assert_eq!(*stale, 0);
}
