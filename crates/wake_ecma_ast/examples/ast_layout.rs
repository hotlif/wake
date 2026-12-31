//! Synthetic storage comparison, not a parser throughput benchmark.
//! cargo run --release -p wake_ecma_ast --example ast_layout -- 262144 15
//! Each logical node stores a header, a span, and one compact payload.
//! Measure the same tag-only and full linear passes, rotating run order.

use bumpalo::Bump;
use std::hint::black_box;
use std::mem::size_of;
use std::time::Instant;
use wake_ecma_ast::AVec;

#[derive(Clone, Copy)]
#[repr(C)]
struct Row {
    header: u32,
    span: [u32; 2],
    payload: u32,
}

const LANES: usize = 32;
#[derive(Default)]
#[repr(C)]
struct Tile {
    headers: [u32; LANES],
    spans: [[u32; 2]; LANES],
    payloads: [u32; LANES],
}

trait Storage<'a> {
    fn new(arena: &'a Bump) -> Self;
    fn append(&mut self, row: Row);
    fn capacity_bytes(&self) -> usize;
    fn header(&self, i: usize) -> u32;
    fn row(&self, i: usize) -> Row;
}

struct Aos<'a>(AVec<'a, Row>);
impl<'a> Storage<'a> for Aos<'a> {
    fn new(arena: &'a Bump) -> Self {
        Self(AVec::new_in(arena))
    }
    fn append(&mut self, row: Row) {
        self.0.push(row);
    }
    fn capacity_bytes(&self) -> usize {
        self.0.capacity() * size_of::<Row>()
    }
    fn header(&self, i: usize) -> u32 {
        self.0[i].header
    }
    fn row(&self, i: usize) -> Row {
        self.0[i]
    }
}

struct Hybrid<'a> {
    headers: AVec<'a, u32>,
    spans: AVec<'a, [u32; 2]>,
    payloads: AVec<'a, u32>,
}
impl<'a> Storage<'a> for Hybrid<'a> {
    fn new(arena: &'a Bump) -> Self {
        Self {
            headers: AVec::new_in(arena),
            spans: AVec::new_in(arena),
            payloads: AVec::new_in(arena),
        }
    }
    fn append(&mut self, row: Row) {
        self.headers.push(row.header);
        self.spans.push(row.span);
        self.payloads.push(row.payload);
    }
    fn capacity_bytes(&self) -> usize {
        (self.headers.capacity() + self.payloads.capacity()) * size_of::<u32>()
            + self.spans.capacity() * size_of::<[u32; 2]>()
    }
    fn header(&self, i: usize) -> u32 {
        self.headers[i]
    }
    fn row(&self, i: usize) -> Row {
        Row {
            header: self.headers[i],
            span: self.spans[i],
            payload: self.payloads[i],
        }
    }
}

struct Aosoa<'a> {
    tiles: AVec<'a, Tile>,
    count: usize,
}
impl<'a> Storage<'a> for Aosoa<'a> {
    fn new(arena: &'a Bump) -> Self {
        Self {
            tiles: AVec::new_in(arena),
            count: 0,
        }
    }
    fn append(&mut self, row: Row) {
        let lane = self.count % LANES;
        if lane == 0 {
            self.tiles.push(Tile::default());
        }
        let tile = self.tiles.last_mut().unwrap();
        tile.headers[lane] = row.header;
        tile.spans[lane] = row.span;
        tile.payloads[lane] = row.payload;
        self.count += 1;
    }
    fn capacity_bytes(&self) -> usize {
        self.tiles.capacity() * size_of::<Tile>()
    }
    fn header(&self, i: usize) -> u32 {
        self.tiles[i / LANES].headers[i % LANES]
    }
    fn row(&self, i: usize) -> Row {
        let tile = &self.tiles[i / LANES];
        let lane = i % LANES;
        Row {
            header: tile.headers[lane],
            span: tile.spans[lane],
            payload: tile.payloads[lane],
        }
    }
}

#[derive(Default)]
struct Sample {
    build_ns: u128,
    tags_ns: u128,
    full_ns: u128,
    checksums: (u64, u64),
    capacity: usize,
    allocated: usize,
}

fn run<'a, S: Storage<'a>>(arena: &'a Bump, count: usize) -> Sample {
    let start = Instant::now();
    let mut nodes = S::new(arena);
    for i in 0..count as u32 {
        nodes.append(Row {
            header: i.wrapping_mul(17) & 255,
            span: [i, i + 1],
            payload: i.rotate_left(5),
        });
    }
    let nodes = black_box(nodes);
    let build_ns = start.elapsed().as_nanos();

    let start = Instant::now();
    let mut tags = 0_u64;
    for i in 0..count {
        tags += nodes.header(i) as u64;
    }
    let tags = black_box(tags);
    let tags_ns = start.elapsed().as_nanos();

    let start = Instant::now();
    let mut full = 0_u64;
    for i in 0..count {
        let r = nodes.row(i);
        full += (r.header ^ r.span[0] ^ r.span[1] ^ r.payload) as u64;
    }
    let full = black_box(full);
    Sample {
        build_ns,
        tags_ns,
        full_ns: start.elapsed().as_nanos(),
        checksums: (tags, full),
        capacity: nodes.capacity_bytes(),
        allocated: arena.allocated_bytes_including_metadata(),
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let count = args.next().map_or(262144, |s| s.parse().unwrap());
    let rounds = args.next().map_or(15, |s| s.parse().unwrap());
    assert!(count > 0 && count <= u32::MAX as usize && rounds > 0);
    let mut samples = [Vec::new(), Vec::new(), Vec::new()];
    let mut expected = None;
    for round in 0..=rounds {
        for phase in 0..3 {
            let index = (phase + round) % 3;
            let arena = Bump::new();
            let value = match index {
                0 => run::<Aos>(&arena, count),
                1 => run::<Hybrid>(&arena, count),
                _ => run::<Aosoa>(&arena, count),
            };
            assert_eq!(*expected.get_or_insert(value.checksums), value.checksums);
            if round > 0 {
                samples[index].push(value);
            }
        }
    }
    let live = count * size_of::<Row>();
    println!(
        "nodes={count} rounds={rounds} live_bytes={live} checksum={:?}",
        expected.unwrap()
    );
    println!(
        "layout,build_ns,tags_ns,full_ns,capacity_bytes,slack_bytes,arena_bytes,arena_overhead_bytes"
    );
    for (label, mut data) in ["AoS", "Hybrid", "AoSoA"].into_iter().zip(samples) {
        let mut median = |f: fn(&Sample) -> u128| {
            data.sort_unstable_by_key(f);
            f(&data[rounds / 2])
        };
        let build = median(|s| s.build_ns);
        let tags = median(|s| s.tags_ns);
        let full = median(|s| s.full_ns);
        let cap = data[0].capacity;
        let allocated = data[0].allocated;
        println!(
            "{label},{build},{tags},{full},{cap},{},{allocated},{}",
            cap - live,
            allocated - cap
        );
    }
}
