//! `cargo run --release --example spawn -- <scene> ...`: where characters can stand.

use scene::placement::{Capsule, Collider, SpawnOptions};
use std::time::Instant;

fn main() {
    for p in std::env::args().skip(1) {
        let t = Instant::now();
        let s = match scene::load_file(std::path::Path::new(&p)) {
            Ok(s) => s,
            Err(e) => {
                println!("{p}: {e}");
                continue;
            }
        };
        let load_ms = t.elapsed().as_secs_f64() * 1000.0;
        let c = Collider::build(&s);
        let cap = Capsule::default();
        let t = Instant::now();
        let one = c.find_spawn(cap, &SpawnOptions::default());
        let one_ms = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let three = c.find_spawns(cap, &SpawnOptions::default(), 3, 1.0);
        let three_ms = t.elapsed().as_secs_f64() * 1000.0;
        println!("== {p}");
        println!("  load {load_ms:.0} ms; collider {:?}", c.stats);
        println!("  spawn ({one_ms:.2} ms): {:?} at {:?} normal {:?} tested {}", one.kind, one.position.to_array(), one.normal.to_array(), one.tested);
        for (i, s) in three.iter().enumerate() {
            println!("  row {i} ({three_ms:.2} ms total): {:?} at {:?}", s.kind, s.position.to_array());
        }
    }
}
