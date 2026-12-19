fn main() {
    let notices = "THIRD-PARTY-NOTICES.txt";
    println!("cargo:rerun-if-changed={notices}");
    println!("cargo:rustc-check-cfg=cfg(has_notices)");
    if std::path::Path::new(notices).is_file() {
        println!("cargo:rustc-cfg=has_notices");
    } else if std::env::var("PROFILE").as_deref() == Ok("release") {
        panic!("Run python3 scripts/release/notices.py before building a release");
    }
}
