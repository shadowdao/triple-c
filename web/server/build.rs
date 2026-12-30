use std::path::Path;

use base64::{engine::general_purpose::STANDARD, Engine};

/// Both parts of the program that puts a copied project into a system.
const PROGRAM: [&str; 2] = ["triple-c-move", "triple-c-files"];

fn main() {
    // `sqlx::migrate!` embeds these, and Cargo cannot see that by itself.
    println!("cargo:rerun-if-changed=migrations");
    // They go along with each call in this form: as they are, both together would be more than
    // a request to a system may take.
    let out = std::env::var_os("OUT_DIR").expect("Cargo says where to write");
    for name in PROGRAM {
        let path = Path::new("src/moves").join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        let text = std::fs::read(&path).expect("the program is there");
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&text, 9);
        let written = std::fs::write(Path::new(&out).join(name), STANDARD.encode(packed));
        written.expect("the packed program can be written");
    }
}
