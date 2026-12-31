fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if let Err(e) = pkg_config::Config::new()
        .atleast_version("3.0")
        .probe("spandsp")
    {
        panic!("spandsp is needed for faxes: {e}");
    }
}
