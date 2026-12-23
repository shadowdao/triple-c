fn main() {
    // `sqlx::migrate!` embeds these, and Cargo cannot see that by itself.
    println!("cargo:rerun-if-changed=migrations");
}
