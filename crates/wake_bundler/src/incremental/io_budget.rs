//! Admission control for source reads. Sample on the build owner only,
//! never while holding the resolver lock or on the file-by-file path.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Pressure {
    Normal,
    Elevated,
    Critical,
}

impl Pressure {
    pub(super) fn lanes(self, workers: usize) -> usize {
        match self {
            Self::Normal => workers,
            Self::Elevated => workers.div_ceil(2),
            Self::Critical => 1,
        }
        .max(1)
    }

    pub(super) fn scratch_budget(self, configured: Option<usize>) -> Option<usize> {
        let limit = match self {
            Self::Normal => return configured,
            Self::Elevated => 8 * 1024 * 1024,
            Self::Critical => 2 * 1024 * 1024,
        };
        Some(configured.map_or(limit, |value| value.min(limit)))
    }

    pub(super) fn batches(self, workers: usize, items: usize, maximum: usize) -> usize {
        if items <= 1 {
            return 1;
        }
        // Keep narrow layers independent when there is headroom. Merging
        // them made unrelated paths wait for a slow resolver probe.
        let width = items;
        let cap = match self {
            Self::Normal => width,
            _ => width.min(self.lanes(workers)),
        };
        cap.min(maximum).max(1)
    }
}

#[cfg(any(target_os = "linux", test))]
fn level(available: u64, total: u64) -> Pressure {
    if total == 0 || available > total {
        Pressure::Normal
    } else if available <= total / 20 {
        Pressure::Critical
    } else if available <= total / 7 {
        Pressure::Elevated
    } else {
        Pressure::Normal
    }
}

#[cfg(any(target_os = "linux", test))]
fn field(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut words = line.split_ascii_whitespace();
        if words.next()? != key {
            return None;
        }
        words.next()?.parse().ok()
    })
}

#[cfg(any(target_os = "linux", test))]
fn sample(read: impl Fn(&str) -> Option<String>) -> Pressure {
    let host = read("/proc/meminfo")
        .and_then(|text| {
            Some(level(
                field(&text, "MemAvailable:")?,
                field(&text, "MemTotal:")?,
            ))
        })
        .unwrap_or(Pressure::Normal);
    if host == Pressure::Critical {
        return host;
    }
    let Some(group) = read("/proc/self/cgroup").and_then(|text| {
        text.lines()
            .find_map(|l| l.strip_prefix("0::/").map(str::to_owned))
    }) else {
        return host;
    };
    // Only a unified hierarchy mounted at the conventional location.
    if group.split('/').any(|part| part == "..") {
        return host;
    }
    // Each cgroup accounts for its descendants. Compare an ancestor's
    // limit to its own working set, which also includes sibling workloads.
    let mut pressure = host;
    let mut base = String::from("/sys/fs/cgroup");
    for component in std::iter::once("").chain(group.split('/').filter(|s| !s.is_empty())) {
        if !component.is_empty() {
            base.push('/');
            base.push_str(component);
        }
        pressure = pressure.max(group_pressure(|name| read(&format!("{base}/{name}"))));
        if pressure == Pressure::Critical {
            break;
        }
    }
    pressure
}

#[cfg(any(target_os = "linux", test))]
fn group_pressure(get: impl Fn(&str) -> Option<String>) -> Pressure {
    let limit = ["memory.high", "memory.max"]
        .iter()
        .filter_map(|k| get(k)?.trim().parse::<u64>().ok())
        .min();
    let Some(limit) = limit else {
        return Pressure::Normal;
    };
    let Some(used) = get("memory.current").and_then(|s| s.trim().parse::<u64>().ok()) else {
        return Pressure::Normal;
    };
    if level(limit.saturating_sub(used), limit) == Pressure::Normal {
        return Pressure::Normal;
    }
    // A warm file cache is reclaimable. Avoid throttling an otherwise idle container.
    let cache = get("memory.stat")
        .and_then(|s| field(&s, "inactive_file"))
        .unwrap_or(0);
    level(limit.saturating_sub(used.saturating_sub(cache)), limit)
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    static TEST_PRESSURE: std::cell::Cell<Option<Pressure>> = const {std::cell::Cell::new(None)};
}

#[cfg(target_os = "linux")]
pub(super) fn current() -> Pressure {
    #[cfg(test)]
    if let Some(value) = TEST_PRESSURE.get() {
        return value;
    }

    use std::time::{Duration, Instant};
    thread_local! {
        static LAST: std::cell::Cell<Option<(Instant, Pressure)>> = const {std::cell::Cell::new(None)};
    }
    LAST.with(|last| {
        if let Some((when, pressure)) = last.get()
            && when.elapsed() < Duration::from_millis(250)
        {
            return pressure;
        }
        let value = sample(|name| std::fs::read_to_string(name).ok());
        last.set(Some((Instant::now(), value)));
        value
    })
}

#[cfg(not(target_os = "linux"))]
pub(super) fn current() -> Pressure {
    Pressure::Normal
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn audit_ancestor_pressure_includes_sibling_workloads() {
        let pressure = sample(|name| {
            Some(
                match name {
                    "/proc/self/cgroup" => "0::/team/jobs/builder",
                    "/sys/fs/cgroup/team/jobs/builder/memory.max" => "max",
                    "/sys/fs/cgroup/team/jobs/memory.high" => "2000",
                    "/sys/fs/cgroup/team/jobs/memory.current" => "200",
                    "/sys/fs/cgroup/team/memory.max" => "9000",
                    "/sys/fs/cgroup/team/memory.current" => "8999",
                    _ => return None,
                }
                .to_owned(),
            )
        });
        assert_eq!(pressure, Pressure::Critical);
    }
    #[test]
    fn lower_limit_counts_working_set_and_recovers() {
        let state = |used: &str, cache: &str| {
            sample(|name| {
                Some(
                    match name {
                        "/proc/self/cgroup" => "0::/team",
                        "/sys/fs/cgroup/team/memory.max" => "2000",
                        "/sys/fs/cgroup/team/memory.high" => "1000",
                        "/sys/fs/cgroup/team/memory.current" => used,
                        "/sys/fs/cgroup/team/memory.stat" => cache,
                        _ => return None,
                    }
                    .to_owned(),
                )
            })
        };
        assert_eq!(state("960", "inactive_file 0"), Pressure::Critical);
        assert_eq!(state("960", "inactive_file 60"), Pressure::Elevated);
        assert_eq!(state("960", "inactive_file 700"), Pressure::Normal);
        assert_eq!(state("max", ""), Pressure::Normal);
        assert_eq!(sample(|_| None), Pressure::Normal);
        assert_eq!(
            sample(
                |p| (p == "/proc/meminfo").then(|| "MemTotal: 1000 kB\nMemAvailable: 31 kB".into())
            ),
            Pressure::Critical
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn constrained_build_preserves_output_and_maps() {
        use crate::incremental::IncrementalBundler;
        use std::{path::Path, sync::Arc};
        use wake_common::MemoryFileSystem;

        let fs = Arc::new(MemoryFileSystem::default());
        let entry = Path::new("index.js");
        let mut imports = String::new();
        for i in 0..1050 {
            imports.push_str(&format!("import './leaf-{i}.js';"));
            fs.insert(format!("leaf-{i}.js"), format!("console.log({i});"));
        }
        fs.insert(entry, imports);
        let build = |pressure| {
            TEST_PRESSURE.set(Some(pressure));
            let mut driver = IncrementalBundler::new(fs.clone());
            driver.set_test_thread_count(4).enable_sourcemap();
            driver.enable_load_cache();
            let out = driver.build(entry);
            TEST_PRESSURE.set(None);
            assert!(!out.has_errors(), "{:?}", out.diagnostics);
            out
        };
        let normal = build(Pressure::Normal);
        for mode in [Pressure::Elevated, Pressure::Critical] {
            let reduced = build(mode);
            assert_eq!(normal.bundle, reduced.bundle);
            assert_eq!(normal.entry().source_map, reduced.entry().source_map);
        }
    }

    #[test]
    fn admission_keeps_progress_at_both_extremes() {
        assert_eq!(Pressure::Normal.batches(8, 4, 32), 4);
        for workers in [1, 2, 4, 32, 128] {
            for items in [0, 1, 8, 32, 4096] {
                let cap = |mode: Pressure| mode.batches(workers, items, workers * 4);
                assert!(cap(Pressure::Normal) >= cap(Pressure::Elevated));
                assert!(cap(Pressure::Elevated) >= cap(Pressure::Critical));
            }
        }
        assert_eq!(Pressure::Normal.batches(8, 256, 32), 32);
        assert_eq!(Pressure::Elevated.batches(8, 256, 32), 4);
        assert_eq!(Pressure::Critical.batches(8, 256, 32), 1);
        assert_eq!(Pressure::Critical.lanes(1), 1);
        assert_eq!(Pressure::Normal.scratch_budget(None), None);
        assert_eq!(Pressure::Critical.scratch_budget(Some(1024)), Some(1024));
        assert_eq!(
            Pressure::Critical.scratch_budget(None),
            Some(2 * 1024 * 1024)
        );
    }
}
