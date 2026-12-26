use std::{hint::black_box, time::Instant};
use wake_transform_css_env::{BrowserTarget, CssEnv, TargetEnv};

fn main() {
    let env = |v| CssEnv::new(&TargetEnv::new(vec![BrowserTarget::new("chrome", v)]));
    for (label, body) in [
        ("plain", "display:flex;padding:4px;color:red"),
        ("modern", "inset:2px; &:hover {color:oklch(60% 0.1 20)}"),
    ] {
        let input = (0..512)
            .map(|i| format!(".item{i}{{{body}}}\n"))
            .collect::<String>();
        let cases = [None, Some(env("130")), Some(env("69"))];
        let run = |case: Option<CssEnv>| {
            let css = wake_css::analyze(black_box(&input)).rewrite_urls(|_| None);
            match case {
                None => css,
                Some(plan) => plan.transform(css),
            }
        };
        assert_eq!(run(cases[0]), input);
        assert_eq!(run(cases[1]), input);
        assert_eq!(run(cases[2]).contains("top:"), label == "modern");
        let mut samples = [vec![], vec![], vec![]];
        for i in 0..24 {
            for j in 0..3 {
                let k = (i + j) % 3;
                let start = Instant::now();
                for _ in 0..10 {
                    black_box(run(cases[k]));
                }
                if i >= 3 {
                    samples[k].push(start.elapsed().as_nanos() / 10);
                }
            }
        }
        for (case, mut values) in ["base", "chrome130", "chrome69"].into_iter().zip(samples) {
            println!("{label} {} bytes {case} ns {values:?}", input.len());
            values.sort_unstable();
            println!("{label} {case} median {} ns", values[10]);
        }
    }
}
