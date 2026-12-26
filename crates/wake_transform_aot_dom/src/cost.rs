//! Deterministic selection inside an already proven equivalence class.
//! Counts come from the residual expressions, after specialization. The
//! caller supplies the *same* remaining budget for all competing rewrites.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Strategy {
    Shared,
    Inline,
    Specialized,
    Elided,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    Cold,
    Hot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub strategy: Strategy,
    /// Compact token bytes across all static sites including retained definitions.
    pub bytes: u32,
    /// Operations and allocations per execution, not per static site.
    pub work: u32,
    pub allocations: u32,
    /// Bytes and requests on the initial path. A lazy saving cannot pay for these.
    pub startup: u32,
    pub requests: u32,
}

impl Candidate {
    pub fn shared(definition: u32, call: u32, sites: u32) -> Option<Self> {
        Some(Self {
            strategy: Strategy::Shared,
            bytes: definition.checked_add(call.checked_mul(sites)?)?,
            work: 1,
            allocations: 1,
            startup: 0,
            requests: 0,
        })
    }

    pub fn inline(body: u32, sites: u32) -> Option<Self> {
        Some(Self {
            strategy: Strategy::Inline,
            bytes: body.checked_mul(sites)?,
            work: 0,
            allocations: 0,
            startup: 0,
            requests: 0,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Budget(u32);

impl Budget {
    pub const fn new(bytes: u32) -> Self {
        Self(bytes)
    }

    pub const fn remaining(self) -> u32 {
        self.0
    }
}

/// No speculative growth for unknown execution frequencies. A hot rewrite
/// must improve at least one dynamic metric by 25% without regressing the
/// other, and never grow a site group by over half of its original size.
/// The ceilings are independent; bytes saved elsewhere never refill them.
pub fn choose(
    region: Region,
    original: Candidate,
    alternatives: &[Candidate],
    budget: &mut Budget,
) -> Candidate {
    let score = |c: Candidate| {
        let local = match region {
            Region::Hot => (c.allocations, c.work, c.bytes),
            Region::Cold => (c.bytes, c.allocations, c.work),
        };
        (c.requests, c.startup, local)
    };
    let improved =
        |before: u32, after: u32| before > 0 && u64::from(after) * 4 <= u64::from(before) * 3;
    let mut best = original;
    for &c in alternatives {
        if c.requests > original.requests || c.startup > original.startup {
            continue;
        }
        let extra = c.bytes.saturating_sub(original.bytes);
        if extra > 0
            && (region != Region::Hot
                || extra > budget.0.min(original.bytes / 2)
                || c.work > original.work
                || c.allocations > original.allocations
                || !(improved(original.work, c.work)
                    || improved(original.allocations, c.allocations)))
        {
            continue;
        }
        if score(c) < score(best)
            || (best != original && score(c) == score(best) && c.strategy < best.strategy)
        {
            best = c;
        }
    }
    budget.0 -= best.bytes.saturating_sub(original.bytes);
    best
}
