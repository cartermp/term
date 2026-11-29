use std::time::Instant;
use term::terminal::Terminal;

fn main() {
    let mut terminal = Terminal::new(120, 40);
    let line = "\x1b[32magent\x1b[0m: checking file → src/terminal.rs 中文\r\n";
    let chunk = line.repeat(256);
    let mut samples = Vec::new();
    let started = Instant::now();
    for _ in 0..1000 {
        let t = Instant::now();
        terminal.process(chunk.as_bytes());
        samples.push(t.elapsed().as_secs_f64() * 1000.);
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "{} bytes in {:?}; chunk p50 {:.2}ms p95 {:.2}ms; retained rows {}",
        chunk.len() * 1000,
        started.elapsed(),
        samples[500],
        samples[950],
        terminal.state.scrollback.len()
    );
    let t = Instant::now();
    terminal.resize(80, 30);
    terminal.resize(160, 50);
    println!("two full-history reflows: {:?}", t.elapsed());
    let t = Instant::now();
    let matches = term::search::find_all(&terminal.state, "terminal.rs");
    println!(
        "history search: {:?}, {} matches",
        t.elapsed(),
        matches.len()
    );
}
