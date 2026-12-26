//! Assign logical lanes once, independently of the runtime thread count.
//! Contiguous siblings keep most tree reductions local. A wide fan-out
//! is expanded by its receiving shards, not one message per leaf.
use super::Op;
use std::sync::Arc;

pub(crate) fn block(width: usize) -> usize {
    match width {
        0..=127 => 1,
        128..=4095 => 32,
        4096..=16383 => 64,
        _ => 128,
    }
}
#[derive(Clone)]
pub(crate) struct Placement {
    pub lanes: Arc<[u32]>,
    pub width: usize,
}
impl Placement {
    pub fn compile(code: &mut [Op]) -> Self {
        if !code
            .iter()
            .any(|op| matches!(op, Op::Fork(..)) || matches!(op,Op::Route(v,_) if v.len()>1))
        {
            return Self {
                lanes: Arc::default(),
                width: 1,
            };
        }
        let mut lanes = vec![0u32; code.len() + 1];
        // Both plan compilers emit forward edges. Later join operands are always
        // redirected to the first operand's owner, irrespective of arrival order.
        let mut joins = Vec::new();
        let mut next_branch = 0;
        for (pc, op) in code.iter_mut().enumerate() {
            let here = lanes[pc];
            match op {
                Op::Route(targets, _) => {
                    let step = block(targets.len());
                    // Rotate whole blocks within each eight-block group. Repeated
                    // expensive positions no longer alias the same scheduler.
                    // Only the broadcast destinations change order, not join ports.
                    if step > 1 {
                        for (group, tile) in targets.chunks_exact_mut(step * 8).enumerate() {
                            tile.rotate_left((group % 8) * step);
                        }
                    }
                    for (i, &target) in targets.iter().enumerate() {
                        lanes[target] = here.wrapping_add((i / step) as u32);
                    }
                }
                Op::Fork(_, right) => {
                    lanes[pc + 1] = here;
                    next_branch += 1;
                    lanes[*right] = next_branch;
                }
                // Workshop right branches are inline between Left and Right.
                // Their fallthrough must not overwrite the join's owner.
                Op::Left(join) => joins.push((*join, here)),
                Op::Right(_) => {
                    let (end, owner) = joins.pop().expect("balanced fork");
                    debug_assert_eq!(pc, end);
                    lanes[pc] = owner;
                    lanes[pc + 1] = owner;
                }
                Op::Exit(enter) => {
                    lanes[pc] = lanes[*enter];
                    lanes[pc + 1] = lanes[pc];
                }
                _ => lanes[pc + 1] = here,
            }
        }
        lanes[code.len()] = 0;
        let width = 1 + *lanes.iter().max().unwrap() as usize;
        Self {
            lanes: lanes.into(),
            width,
        }
    }
}
