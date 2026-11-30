fn main() {
    println!("cargo:rerun-if-changed=src/audio/alsa_log.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        cc::Build::new()
            .file("src/audio/alsa_log.c")
            .compile("termune_alsa_log");
    }
}
