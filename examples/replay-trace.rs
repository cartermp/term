fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: replay-trace <trace.jsonl>")?;
    let screens = term::trace::replay(std::io::BufReader::new(std::fs::File::open(path)?))?;
    println!("{}", serde_json::to_string(&screens)?);
    Ok(())
}
