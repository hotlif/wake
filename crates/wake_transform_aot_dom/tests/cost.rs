use wake_transform_aot_dom::cost::{Budget, Candidate, Region, Strategy, choose};

fn variant(strategy: Strategy, bytes: u32, work: u32) -> Candidate {
    Candidate {
        strategy,
        bytes,
        work,
        allocations: 0,
        startup: 0,
        requests: 0,
    }
}

#[test]
fn bounded_hot_specialization_selects_b_and_charges_only_the_winner() {
    let baseline = variant(Strategy::Shared, 1024, 4000);
    let b = variant(Strategy::Inline, 1536, 1000);
    let c = variant(Strategy::Inline, 5120, 900);
    let mut budget = Budget::new(800);
    for candidates in [[c, b], [b, c]] {
        let mut isolated = budget;
        assert_eq!(choose(Region::Hot, baseline, &candidates, &mut isolated), b);
        assert_eq!(isolated.remaining(), 288);
    }
    assert_eq!(choose(Region::Hot, baseline, &[b, c], &mut budget), b);
    assert_eq!(choose(Region::Hot, baseline, &[b], &mut budget), baseline);
}

#[test]
fn no_cold_growth_no_hoisting_and_no_marginal_hot_bloat() {
    let a = variant(Strategy::Shared, 1000, 100);
    let mut budget = Budget::new(10_000);
    let b = variant(Strategy::Inline, 1100, 10);
    assert_eq!(choose(Region::Cold, a, &[b], &mut budget), a);
    assert_eq!(
        choose(Region::Hot, a, &[Candidate { work: 99, ..b }], &mut budget),
        a
    );
    for bad in [
        Candidate {
            startup: 1,
            bytes: 90,
            ..b
        },
        Candidate {
            requests: 1,
            bytes: 90,
            ..b
        },
    ] {
        assert_eq!(choose(Region::Hot, a, &[bad], &mut budget), a);
    }
    assert_eq!(budget.remaining(), 10000);
}

#[test]
fn cost_includes_definition_once_and_arithmetic_never_wraps() {
    assert_eq!(Candidate::shared(72, 12, 3).unwrap().bytes, 108);
    assert_eq!(Candidate::inline(48, 3).unwrap().bytes, 144);
    assert!(Candidate::shared(72, u32::MAX, 2).is_none());
    assert!(Candidate::inline(u32::MAX, 2).is_none());
}
