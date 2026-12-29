fn main() {
    println!("cargo:rerun-if-changed=avcap");
    cc::Build::new().files(["avcap/avcap.c", "avcap/audio.c"]).compile("avcap");
}
