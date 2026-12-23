//! Gives the exe its icon, and what Windows shows under Properties > Details.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/app/tern.ico");
    #[cfg(windows)]
    {
        // Written from Cargo.toml, so that the version is kept in one place.
        let of = |name: &str| std::env::var(name).unwrap_or_default();
        let (version, maker) = (of("CARGO_PKG_VERSION"), of("CARGO_PKG_AUTHORS"));
        let numbers = format!("{},{},{},0", of("CARGO_PKG_VERSION_MAJOR"), of("CARGO_PKG_VERSION_MINOR"), of("CARGO_PKG_VERSION_PATCH"));
        let icon = format!("{}/assets/app/tern.ico", of("CARGO_MANIFEST_DIR")).replace('\\', "/");
        let details = [
            ("CompanyName", maker.as_str()),
            ("FileDescription", "Tern"),
            ("ProductName", "Tern"),
            ("FileVersion", &version),
            ("ProductVersion", &version),
            ("OriginalFilename", "tern.exe"),
            ("LegalCopyright", "MIT licence"),
        ];
        let details: String = details.iter().map(|(name, value)| format!("VALUE \"{name}\", \"{value}\"\n")).collect();
        let text = format!(
            "1 ICON \"{icon}\"\n1 VERSIONINFO\nFILEVERSION {numbers}\nPRODUCTVERSION {numbers}\nBEGIN\n\
             BLOCK \"StringFileInfo\"\nBEGIN\nBLOCK \"040904b0\"\nBEGIN\n{details}END\nEND\n\
             BLOCK \"VarFileInfo\"\nBEGIN\nVALUE \"Translation\", 0x409, 1200\nEND\nEND\n"
        );
        let file = std::path::Path::new(&of("OUT_DIR")).join("tern.rc");
        std::fs::write(&file, text).expect("writing the details of the exe");
        embed_resource::compile(&file, embed_resource::NONE).manifest_optional().expect("embedding the icon");
    }
}
