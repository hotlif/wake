//! An idle receiver advertises one nonblocking transfer slot. Only its
//! claimant may enqueue a transfer until the receiver consumes the offer.
use super::*;
use Ordering::Relaxed;
const BUSY: u8 = 0;
const IDLE: u8 = 1;
const RESERVED: u8 = 2;
const MAX_TRANSFER: usize = 16;

pub(super) fn advertise(local: &Address) {
    let _ = local
        .availability
        .compare_exchange(BUSY, IDLE, Relaxed, Relaxed);
}
pub(super) fn withdraw(local: &Address) {
    let _ = local
        .availability
        .compare_exchange(IDLE, BUSY, Relaxed, Relaxed);
}

impl Driver {
    pub(super) fn offer_work(&mut self, address: &Address) {
        let queue = &mut self.pending[0];
        let Some(&(_, id, _)) = queue.first() else {
            return;
        };
        let run = self.runs.get_mut(&id).expect("live ticket");
        let Some(route) = &run.route else { return };
        // Small residual queues drain faster locally. Scale the watermark
        // with the plan but bound it for sparse bursts in very large DAGs.
        if queue.len() < (run.code.len() / 768).clamp(32, 2048)
            || !run.scopes.is_empty()
            || (self.capacity > 0 && !run.replay)
            || run.lease.cancelled.load(Relaxed)
        {
            return;
        }
        let eligible = |pc: &usize| {
            !run.queued[pc].moved
                && matches!(&run.code[*pc],Op::Execute(_,crate::Resource::Compute,f) if matches!(f.compute,Compute::Sync(_)))
        };
        if !eligible(&queue.first().unwrap().2) {
            return;
        }
        let Some(peer) = (0..route.width)
            .map(|i| &route.peers[route.shard(i)])
            .find(|p| {
                p.index != address.index
                    && p.availability.load(Relaxed) == IDLE
                    && p.availability
                        .compare_exchange(IDLE, RESERVED, Relaxed, Relaxed)
                        .is_ok()
            })
        else {
            return;
        };
        // Reserve the oldest prefix from one run. No outstanding owner ticket
        // remains. Join state, deadlines and memo tables never move.
        let count = queue
            .iter()
            .take(MAX_TRANSFER)
            .take_while(|(_, job, pc)| *job == id && eligible(pc))
            .count();
        let batch = (0..count)
            .map(|_| {
                let (_, _, pc) = queue.pop_first().unwrap();
                (pc, run.queued.remove(&pc).unwrap())
            })
            .collect();
        peer.post(Command::Transfer(id, batch));
    }

    pub(super) fn accept_transfer(
        &mut self,
        id: Id,
        jobs: Vec<(usize, Queued)>,
        address: &Address,
    ) {
        address.availability.store(BUSY, Relaxed);
        self.queue_imports(id, jobs);
    }
    pub(super) fn queue_imports(
        &mut self,
        id: Id,
        jobs: impl IntoIterator<Item = (usize, Queued)>,
    ) {
        let Some(run) = self.runs.get_mut(&id) else {
            return;
        };
        if run.lease.cancelled.load(Relaxed) {
            return;
        }
        for (pc, mut work) in jobs {
            self.ticket += 1;
            work.ticket = self.ticket;
            work.moved = true;
            self.pending[0].insert((work.ticket, id, pc));
            let previous = run.queued.insert(pc, work);
            debug_assert!(previous.is_none());
        }
    }
}
