//! Compiles `po/*.po` into `target/locale`, where the program finds them
//! when run from the source folder and the install script picks them up.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    println!("cargo:rerun-if-changed={}", root.join("po").display());
    for file in std::fs::read_dir(root.join("po")).expect("po/").flatten() {
        let file = file.path();
        if file.extension().is_none_or(|e| e != "po") {
            continue;
        }
        let target = root
            .join("target/locale")
            .join(file.file_stem().expect("a language"))
            .join("LC_MESSAGES");
        std::fs::create_dir_all(&target).expect("target/locale");
        let status = Command::new("msgfmt")
            .args(["--check-format", "-o"])
            .arg(target.join("klingeldraht.mo"))
            .arg(&file)
            .status()
            .expect("msgfmt from gettext");
        assert!(status.success(), "msgfmt: {}", file.display());
    }
}
