//! `joc_dump FILE OUT CONFIG`: all of a file's decoded sound (f32) to OUT.pcm and its object
//! positions (f64) to OUT.pos, for `tests/joc-native.mjs`. CONFIG: seven numbers, as in `Config`.
use mac_core::joc::{decode_all, Config};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let c: Vec<u32> = a[2].split(',').map(|v| v.parse().unwrap()).collect();
    let config = Config { dialnorm: c[0], layout: c[1], drc: c[2], boost: c[3], cut: c[4], validation: c[5], trim: c[6] };
    let bytes = std::fs::read(&a[0]).unwrap();
    let begun = std::time::Instant::now();
    let (pcm, records) = decode_all(std::sync::Arc::new(bytes), &config).unwrap_or_else(|e| panic!("{e}"));
    println!("{:.1}", begun.elapsed().as_secs_f64() * 1e3);
    std::fs::write(format!("{}.pcm", a[1]), pcm.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()).unwrap();
    std::fs::write(format!("{}.pos", a[1]), records.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()).unwrap();
}
