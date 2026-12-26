//! Measure the usage pass separately from static lowering, I/O and DOM work.
use std::{hint::black_box, time::Instant};
use wake_browserslist::{BrowserTarget, TargetEnv};
use wake_transform_css_polyfill::CssPolyfills;

fn main() {
    let plan = |v| {
        CssPolyfills::new(
            &TargetEnv::new(vec![BrowserTarget::new("chrome", v)]).with_polyfills(true),
        )
    };
    for (name, style) in [
        ("plain", ".itemN{display:flex;padding:4px;color:red}"),
        ("selector", ".itemN:has(> .active){height:10dvh}"),
        (
            "query",
            "@container (max-width:500px){.itemN{width:min(30vw,50px)}}",
        ),
    ] {
        let input = (0..256)
            .map(|i| style.replace('N', &i.to_string()))
            .collect::<String>();
        for version in ["69", "130"] {
            let pass = plan(version);
            let mut samples = Vec::new();
            for round in 0..24 {
                let start = Instant::now();
                for _ in 0..10 {
                    black_box(pass.transform(black_box(input.clone())));
                }
                if round >= 3 {
                    samples.push(start.elapsed().as_nanos() / 10);
                }
            }
            println!("{name} chrome{version} ns {samples:?}");
        }
    }
}
