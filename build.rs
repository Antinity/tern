//! Gives the exe its icon, and what Windows shows under Properties > Details. The setup does the same with this.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        carry_the_runtime();
        // The "N" editions of Windows come without these. Tern starts there too; `video::start` says what is missing.
        println!("cargo:rustc-link-arg=delayimp.lib");
        for library in ["mf", "mfplat", "mfreadwrite", "msdmo"] {
            println!("cargo:rustc-link-arg=/DELAYLOAD:{library}.dll");
        }
    }
    #[cfg(windows)]
    embed("assets/app/tern.ico", "tern.exe", "Tern", "");
}

/// `more` is what else goes into the exe, in the language of resource files.
#[cfg(windows)]
pub fn embed(icon: &str, exe: &str, what: &str, more: &str) {
    println!("cargo:rerun-if-changed={icon}");
    // Written from Cargo.toml, so that the version is kept in one place.
    let of = |name: &str| std::env::var(name).unwrap_or_default();
    let (version, maker) = (of("CARGO_PKG_VERSION"), of("CARGO_PKG_AUTHORS"));
    let numbers = format!("{},{},{},0", of("CARGO_PKG_VERSION_MAJOR"), of("CARGO_PKG_VERSION_MINOR"), of("CARGO_PKG_VERSION_PATCH"));
    let icon = format!("{}/{icon}", of("CARGO_MANIFEST_DIR")).replace('\\', "/");
    let details = [
        ("CompanyName", maker.as_str()),
        ("FileDescription", what),
        ("ProductName", "Tern"),
        ("FileVersion", &version),
        ("ProductVersion", &version),
        ("OriginalFilename", exe),
        ("LegalCopyright", "MIT licence"),
    ];
    let details: String = details.iter().map(|(name, value)| format!("VALUE \"{name}\", \"{value}\"\n")).collect();
    let text = format!(
        "1 ICON \"{icon}\"\n{more}\n1 VERSIONINFO\nFILEVERSION {numbers}\nPRODUCTVERSION {numbers}\nBEGIN\n\
         BLOCK \"StringFileInfo\"\nBEGIN\nBLOCK \"040904b0\"\nBEGIN\n{details}END\nEND\n\
         BLOCK \"VarFileInfo\"\nBEGIN\nVALUE \"Translation\", 0x409, 1200\nEND\nEND\n"
    );
    let file = std::path::Path::new(&of("OUT_DIR")).join("tern.rc");
    std::fs::write(&file, text).expect("writing the details of the exe");
    embed_resource::compile(&file, embed_resource::NONE).manifest_optional().expect("embedding the icon");
}

/// Links the runtime library of Visual C++ into the program, because a new computer does not have its DLL. What
/// it needs in turn, the Universal CRT, is a part of Windows 10 and stays outside.
fn carry_the_runtime() {
    // Rust asks for msvcrt.lib by name, which would bring the DLL back. It finds an object with nothing in it first.
    let out = std::env::var("OUT_DIR").expect("cargo sets it");
    let mut empty = [0u8; 20];
    empty[..2].copy_from_slice(&0x8664u16.to_le_bytes());
    std::fs::write(std::path::Path::new(&out).join("msvcrt.lib"), empty).expect("writing an empty library");
    println!("cargo:rustc-link-search=native={out}");
    for library in ["msvcrt", "vcruntime", "libucrt"] {
        println!("cargo:rustc-link-arg=/NODEFAULTLIB:{library}.lib");
    }
    for library in ["libcmt", "libvcruntime", "ucrt"] {
        println!("cargo:rustc-link-arg=/DEFAULTLIB:{library}.lib");
    }
}
