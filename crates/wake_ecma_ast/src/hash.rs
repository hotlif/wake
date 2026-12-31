//! In-memory fingerprints for the runtime syntax tree.

use crate::Program;
use crate::schema::{FieldVisitor, visit_fields};
use wake_common::Hash64;

/// Ignores spans and addresses. Atom identities are local to one interner.
/// Check structural equality separately when a collision would affect correctness.
pub fn structure_hash(program: &Program<'_>) -> Hash64 {
    let mut fold = HashFold(0xcbf2_9ce4_8422_2325);
    visit_fields(program, &mut fold);
    fold.0
}

struct HashFold(u64);

impl FieldVisitor for HashFold {
    #[inline]
    fn word(&mut self, value: u64) {
        self.0 = (self.0 ^ value).wrapping_mul(0x0000_0100_0000_01b3);
        self.0 ^= self.0 >> 29;
    }
}
