fn main() {
    let b = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    match std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&b)) {
        Ok(Ok(t)) => print!("{t}"),
        Ok(Err(e)) => { eprintln!("pdf: {e}"); std::process::exit(3) }
        Err(_) => std::process::exit(4),
    }
}
