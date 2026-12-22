//! Prints what a URL gives: `fetch URL`. For trying the HTTP and TLS client.

fn main() {
    let url = std::env::args().nth(1).expect("fetch URL");
    match mucraft::util::net::get(&url) {
        Ok(body) => {
            use std::io::Write;
            std::io::stdout().write_all(&body).unwrap();
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
